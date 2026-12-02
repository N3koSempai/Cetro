//! Modo lectura: solo texto. Ver docs/modo-lectura.md.
//!
//! `Readability.js` (Mozilla, Apache-2.0) extrae el artículo del DOM ya renderizado y `reader.js` lo
//! reconstruye desde una lista blanca de etiquetas, sin imágenes ni scripts. Aquí solo se valida la
//! respuesta y se pinta con una plantilla propia bajo una CSP que prohíbe todo salvo el estilo.

use gtk::glib::{self, markup_escape_text as esc};
use serde_json::Value;

/// Página interna del modo lectura (base de `load_html`; no es restaurable ni la carga una web).
pub const PAGE: &str = "cetro://reader/";
/// Mundo JavaScript aislado donde corre la extracción.
pub const WORLD: &str = "cetro-reader";
/// Readability + saneador, en un solo script.
pub const SCRIPT: &str = concat!(include_str!("Readability.js"), "\n", include_str!("reader.js"));

/// Tope del HTML aceptado de la extracción (el saneador ya limita los nodos).
const MAX_CONTENT: usize = 2 * 1024 * 1024;
/// Palabras por minuto para el tiempo de lectura.
const WPM: usize = 200;

pub struct Article {
    pub url: String,
    pub title: String,
    pub byline: String,
    pub site: String,
    pub lang: String,
    pub rtl: bool,
    pub words: usize,
    /// HTML ya reconstruido desde la lista blanca por `reader.js`.
    pub content: String,
}

/// Interpreta la salida de `SCRIPT`. `None` si no hay un artículo utilizable.
pub fn parse(json: &str) -> Option<Article> {
    let v: Value = serde_json::from_str(json).ok()?;
    if v["ok"].as_bool() != Some(true) {
        return None;
    }
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    let content = s("content");
    if content.is_empty() || content.len() > MAX_CONTENT {
        return None;
    }
    Some(Article {
        url: s("url"),
        title: s("title"),
        byline: s("byline"),
        site: s("site"),
        lang: s("lang"),
        rtl: v["dir"].as_str() == Some("rtl"),
        words: v["words"].as_u64().unwrap_or(0) as usize,
        content,
    })
}

const STYLE: &str = "\
:root{color-scheme:light dark}\
body{margin:0;background:Canvas;color:CanvasText;font:1.125rem/1.7 Georgia,'Noto Serif',serif}\
main{max-width:40rem;margin:0 auto;padding:2.5rem 1.25rem 5rem}\
header{margin-bottom:2rem;padding-bottom:1rem;border-bottom:1px solid color-mix(in srgb,CanvasText 20%,transparent)}\
h1{font-size:2rem;line-height:1.25;margin:0 0 .5rem}\
.meta{font:.85rem/1.4 system-ui,sans-serif;opacity:.7}\
.meta a{color:inherit}\
article h1,article h2,article h3,article h4{line-height:1.3;margin:2rem 0 .75rem}\
article p,article ul,article ol,article pre,article table,article blockquote{margin:0 0 1.1rem}\
article a{color:LinkText}\
blockquote{margin-left:0;padding-left:1rem;border-left:3px solid color-mix(in srgb,CanvasText 30%,transparent);opacity:.85}\
pre{overflow-x:auto;padding:.75rem;background:color-mix(in srgb,CanvasText 8%,transparent);font-size:.9rem}\
code{font-size:.9em}\
table{border-collapse:collapse;display:block;overflow-x:auto}\
td,th{border:1px solid color-mix(in srgb,CanvasText 25%,transparent);padding:.3rem .6rem}";

/// Un host legible de la URL original para la cabecera ("ejemplo.com").
fn host(url: &str) -> String {
    glib::Uri::parse(url, glib::UriFlags::NONE)
        .ok()
        .and_then(|u| u.host())
        .map(|h| h.trim_start_matches("www.").to_string())
        .unwrap_or_default()
}

/// Página completa del artículo. Título y metadatos se escapan; `content` ya viene reconstruido.
pub fn render(a: &Article) -> String {
    let title = if a.title.is_empty() { host(&a.url) } else { a.title.clone() };
    let minutes = a.words.div_ceil(WPM).max(1);
    let mut meta: Vec<String> = Vec::new();
    if !a.byline.is_empty() {
        meta.push(esc(&a.byline).to_string());
    }
    let origin = if a.site.is_empty() { host(&a.url) } else { a.site.clone() };
    if !origin.is_empty() {
        meta.push(format!("<a href=\"{}\" rel=\"noopener noreferrer\">{}</a>", esc(&a.url), esc(&origin)));
    }
    meta.push(format!("{minutes} min de lectura"));
    let lang = if a.lang.is_empty() { String::new() } else { format!(" lang=\"{}\"", esc(&a.lang)) };
    format!(
        "<!doctype html><html{lang} dir=\"{dir}\"><meta charset=utf-8>\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\
         <meta name=referrer content=no-referrer><meta name=viewport content=\"width=device-width,initial-scale=1\">\
         <title>{title_esc}</title><style>{STYLE}</style>\
         <main><header><h1>{title_esc}</h1><div class=meta>{meta}</div></header><article>{content}</article></main>",
        dir = if a.rtl { "rtl" } else { "ltr" },
        title_esc = esc(&title),
        meta = meta.join(" · "),
        content = a.content,
    )
}

/// Página cuando la extracción no encuentra un artículo.
pub fn render_failure(url: &str) -> String {
    format!(
        "<!doctype html><meta charset=utf-8>\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\
         <title>Modo lectura</title><style>{STYLE}</style>\
         <main><header><h1>Esta página no tiene un artículo que leer</h1></header>\
         <p>El modo lectura funciona con páginas de texto (noticias, blogs, documentación). \
         Vuelve atrás para seguir en {}.</p></main>",
        esc(&host(url)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(content: &str) -> String {
        serde_json::json!({
            "ok": true, "url": "https://ejemplo.com/a", "title": "<b>Hola</b> & adiós", "byline": "Ana",
            "site": "", "lang": "es", "dir": "ltr", "words": 450, "content": content,
        })
        .to_string()
    }

    #[test]
    fn rechaza_sin_articulo() {
        assert!(parse("{\"ok\":false}").is_none());
        assert!(parse("no es json").is_none());
        assert!(parse(&json("")).is_none());
    }

    #[test]
    fn escapa_los_metadatos_y_calcula_la_lectura() {
        let html = render(&parse(&json("<p>texto</p>")).unwrap());
        assert!(html.contains("&lt;b&gt;Hola&lt;/b&gt; &amp; adiós"));
        assert!(!html.contains("<b>Hola"));
        assert!(html.contains("3 min de lectura"));
        assert!(html.contains("<article><p>texto</p></article>"));
        assert!(html.contains("default-src 'none'"));
    }
}
