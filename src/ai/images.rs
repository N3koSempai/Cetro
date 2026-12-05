//! Imagen para la respuesta, igual para cualquier tema y sitio:
//! 1. la que cada página fuente declara como principal (`og:image` / `twitter:image`);
//! 2. si ninguna sirve, la búsqueda de imágenes de la instancia que respondió.
//!
//! Solo se acepta si el título de su página coincide con la búsqueda: es preferible no poner
//! imagen a poner una equivocada. El modelo no interviene.

use crate::search::web::{self, fold, Found, Hit};
use gtk::glib;
use soup::prelude::*;

/// Páginas fuente que se consultan como máximo.
const MAX_PAGES: usize = 4;
/// La cabecera del documento, donde van las etiquetas, cabe de sobra aquí.
const MAX_HEAD_BYTES: usize = 512 * 1024;
const TIMEOUT_SECS: u32 = 8;
const MIN_SIDE: u32 = 200;

#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub image: String,
    /// Página de la que sale; se enlaza bajo la imagen.
    pub page: String,
    pub title: String,
}

fn host(url: &str) -> Option<String> {
    let uri = glib::Uri::parse(url, glib::UriFlags::NONE).ok()?;
    uri.host().map(|h| h.to_lowercase())
}

/// Descarta direcciones del propio equipo o de la red local (por nombre o IP literal).
pub(super) fn is_public(url: &str) -> bool {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return false;
    }
    let Some(host) = host(url) else { return false };
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => {
            !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_unspecified())
        }
        Ok(std::net::IpAddr::V6(ip)) => {
            // Solo direcciones globales unicast (2000::/3).
            ip.segments()[0] & 0xe000 == 0x2000
        }
        Err(_) => host.contains('.') && !host.ends_with(".local") && !host.ends_with(".localhost"),
    }
}

/// Parte de los términos de `query` que aparecen en `title` (0 a 1); 0 si no llega a la mitad.
fn score(title: &str, query: &str) -> f32 {
    let title = fold(title);
    let query = fold(query);
    let terms: Vec<&str> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.chars().count() > 2)
        .collect();
    let found = terms.iter().filter(|t| title.contains(**t)).count();
    if terms.is_empty() || found * 2 < terms.len() {
        0.0
    } else {
        found as f32 / terms.len() as f32
    }
}

/// Descarta por la dirección lo que no suele ser una foto del tema.
fn usable_image(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or_default().to_lowercase();
    is_public(url)
        && !path.ends_with(".svg")
        && !path.ends_with(".gif")
        && !["logo", "favicon", "placeholder", "sprite", "default"]
            .iter()
            .any(|word| path.contains(word))
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Atributos de una etiqueta (el texto entre `<meta` y `>`), con nombres en minúsculas.
fn attributes(tag: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = tag;
    while let Some(eq) = rest.find('=') {
        let name = rest[..eq].split_whitespace().last().unwrap_or_default().to_ascii_lowercase();
        let value = rest[eq + 1..].trim_start();
        let (value, after) = match value.chars().next() {
            Some(quote @ ('"' | '\'')) => match value[1..].split_once(quote) {
                Some(pair) => pair,
                None => break,
            },
            _ => value.split_once(char::is_whitespace).unwrap_or((value, "")),
        };
        out.push((name, unescape(value)));
        rest = after;
    }
    out
}

/// Imagen principal que declara el HTML, resuelta contra `base`. Descarta las pequeñas o muy alargadas.
fn declared_image(html: &str, base: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut image = None;
    let (mut width, mut height) = (None, None);
    for (start, _) in lower.match_indices("<meta") {
        let tag = &html[start + 5..];
        let tag = &tag[..tag.find('>').unwrap_or(0)];
        let attrs = attributes(tag);
        let get = |key: &str| attrs.iter().find(|a| a.0 == key).map(|a| a.1.as_str());
        let (Some(name), Some(content)) = (get("property").or_else(|| get("name")), get("content")) else {
            continue;
        };
        match name.to_ascii_lowercase().as_str() {
            "og:image" | "og:image:url" | "og:image:secure_url" | "twitter:image" if image.is_none() => {
                image = Some(content.to_string())
            }
            "og:image:width" if width.is_none() => width = content.parse::<u32>().ok(),
            "og:image:height" if height.is_none() => height = content.parse::<u32>().ok(),
            _ => {}
        }
    }
    if let (Some(w), Some(h)) = (width, height) {
        let ratio = w as f32 / h.max(1) as f32;
        if w < MIN_SIDE || h < MIN_SIDE || !(0.4..=2.5).contains(&ratio) {
            return None;
        }
    }
    let url = glib::Uri::resolve_relative(Some(base), image?.trim(), glib::UriFlags::NONE).ok()?;
    usable_image(&url).then(|| url.to_string())
}

/// Descarga el principio de una página, sin cookies.
async fn head(session: &soup::Session, url: &str) -> Option<(String, String)> {
    let message = soup::Message::new("GET", url).ok()?;
    let stream = session.send_future(&message, glib::Priority::DEFAULT).await.ok()?;
    // Tras las redirecciones la dirección final también tiene que ser pública.
    let final_url = message.uri()?.to_str().to_string();
    if message.status() != soup::Status::Ok || !is_public(&final_url) {
        return None;
    }
    let mut body = Vec::new();
    while body.len() < MAX_HEAD_BYTES {
        let chunk = stream
            .read_bytes_future(32 * 1024, glib::Priority::DEFAULT)
            .await
            .ok()?;
        if chunk.is_empty() {
            break;
        }
        body.extend_from_slice(&chunk);
        if body.windows(7).any(|w| w.eq_ignore_ascii_case(b"</head>")) {
            break;
        }
    }
    let _ = stream.close_future(glib::Priority::DEFAULT).await;
    Some((String::from_utf8_lossy(&body).into_owned(), final_url))
}

async fn from_sources(query: &str, sources: &[Hit]) -> Option<Picture> {
    let mut candidates: Vec<(f32, &Hit)> = sources
        .iter()
        .map(|hit| (score(&hit.title, query), hit))
        .filter(|(score, hit)| *score > 0.0 && is_public(&hit.url))
        .collect();
    // Orden estable: a igual puntuación manda la posición en los resultados.
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0));

    let session = soup::Session::new();
    session.set_timeout(TIMEOUT_SECS);
    session.set_user_agent(concat!("CetroBrowser/", env!("CARGO_PKG_VERSION")));
    // En paralelo, pero se elige por orden de preferencia.
    let pending: Vec<_> = candidates
        .into_iter()
        .take(MAX_PAGES)
        .map(|(_, hit)| {
            let (session, hit) = (session.clone(), hit.clone());
            glib::spawn_future_local(async move {
                let (html, url) = head(&session, &hit.url).await?;
                Some(Picture {
                    image: declared_image(&html, &url)?,
                    page: hit.url,
                    title: hit.title,
                })
            })
        })
        .collect();
    for task in pending {
        if let Ok(Some(picture)) = task.await {
            return Some(picture);
        }
    }
    None
}

/// La mejor imagen para `query`, o `None` si no hay ninguna fiable.
pub async fn find(query: String, found: Found, parent: Option<gtk::Window>) -> Option<Picture> {
    if let Some(picture) = from_sources(&query, &found.hits).await {
        return Some(picture);
    }
    let mut candidates: Vec<(f32, Picture)> = web::images(&found.instance, &query, parent)
        .await
        .into_iter()
        .map(|picture| (score(&picture.title, &query), picture))
        .filter(|(score, picture)| *score > 0.0 && usable_image(&picture.image) && is_public(&picture.page))
        .collect();
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
    candidates.into_iter().next().map(|(_, picture)| picture)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lee_la_imagen_declarada() {
        let html = r#"<head><META content='/a/foto.jpg?x=1&amp;y=2' property="og:image">
            <meta property="og:image:width" content="800"><meta property="og:image:height" content="600">"#;
        assert_eq!(
            declared_image(html, "https://sitio.example/pagina").as_deref(),
            Some("https://sitio.example/a/foto.jpg?x=1&y=2")
        );
    }

    #[test]
    fn descarta_logotipos_pequenas_y_direcciones_locales() {
        let base = "https://sitio.example/";
        let meta = |url: &str| format!("<meta name=twitter:image content=\"{url}\">");
        assert_eq!(declared_image(&meta("/img/site-logo.png"), base), None);
        assert_eq!(declared_image(&meta("http://192.168.1.1/a.jpg"), base), None);
        assert_eq!(declared_image(&meta("http://localhost/a.jpg"), base), None);
        assert_eq!(declared_image(&meta("http://[::1]/a.jpg"), base), None);
        let small = meta("/a.jpg") + "<meta property=og:image:width content=100><meta property=og:image:height content=100>";
        assert_eq!(declared_image(&small, base), None);
        assert_eq!(declared_image("<meta charset=utf-8>", base), None);
    }

    #[test]
    fn la_imagen_debe_tratar_de_lo_buscado() {
        assert_eq!(score("Árbol de Júpiter – cuidados", "árbol jupiter"), 1.0);
        assert!(score("Júpiter", "árbol jupiter") > 0.0);
        assert_eq!(score("Portada del periódico", "árbol jupiter"), 0.0);
    }
}
