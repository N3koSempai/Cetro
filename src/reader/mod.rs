//! Modo lectura: solo texto. Ver docs/modo-lectura.md.
//!
//! `Readability.js` (Mozilla, Apache-2.0) extrae el artículo del DOM ya renderizado y `reader.js` lo
//! reconstruye desde una lista blanca de etiquetas, sin imágenes ni scripts. Aquí solo se valida la
//! respuesta y se pinta con una plantilla propia bajo una CSP que prohíbe todo salvo el estilo.

use crate::i18n::{tr, trf};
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

/// On top of `theme::PAGE_CSS`.
const STYLE: &str = "\
body{font-size:18px;line-height:1.7}\
main{max-width:40rem;margin:0 auto;padding:40px 24px 80px}\
header{margin-bottom:32px;padding-bottom:16px;border-bottom:1px solid var(--line)}\
h1{font-size:32px;margin:0 0 8px}\
.meta{font:12px/1.6 var(--mono);color:var(--muted)}\
.meta a{color:var(--accent)}\
article h1,article h2,article h3,article h4{margin:32px 0 12px}\
article p,article ul,article ol,article pre,article table,article blockquote{margin:0 0 16px}\
blockquote{margin-left:0;padding-left:16px;border-left:3px solid var(--accent);color:var(--muted)}\
pre{overflow-x:auto;padding:16px;border:1px solid var(--line);border-radius:10px;background:var(--sunken);font-size:14px}\
code{font-size:.9em}\
table{border-collapse:collapse;display:block;overflow-x:auto}\
td,th{border:1px solid var(--line);padding:4px 8px}";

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
    meta.push(esc(&trf("{n} min read", &[("n", &minutes.to_string())])).to_string());
    let lang = if a.lang.is_empty() { String::new() } else { format!(" lang=\"{}\"", esc(&a.lang)) };
    format!(
        "<!doctype html><html{lang} dir=\"{dir}\"><meta charset=utf-8>\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\
         <meta name=referrer content=no-referrer><meta name=viewport content=\"width=device-width,initial-scale=1\">\
         <title>{title_esc}</title><style>{base}{STYLE}</style>\
         <main><header><h1>{title_esc}</h1><div class=meta>{meta}</div></header><article>{content}</article></main>",
        dir = if a.rtl { "rtl" } else { "ltr" },
        title_esc = esc(&title),
        meta = meta.join(" · "),
        content = a.content,
        base = crate::theme::PAGE_CSS,
    )
}

/// Página cuando la extracción no encuentra un artículo.
pub fn render_failure(url: &str) -> String {
    format!(
        "<!doctype html><meta charset=utf-8>\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\
         <title>{title}</title><style>{base}{STYLE}</style>\
         <main><header><h1>{heading}</h1></header><p>{text}</p></main>",
        title = esc(&tr("Reader mode")),
        heading = esc(&tr("This page has no article to read")),
        text = esc(&trf(
            "Reader mode works with text pages (news, blogs, documentation). Go back to keep browsing {site}.",
            &[("site", &host(url))],
        )),
        base = crate::theme::PAGE_CSS,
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
        assert!(html.contains("3 min read"));
        assert!(html.contains("<article><p>texto</p></article>"));
        assert!(html.contains("default-src 'none'"));
    }
}
