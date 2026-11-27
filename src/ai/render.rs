//! Página de la respuesta. La salida del modelo y los datos de la web no son de confianza:
//! todo se escapa y solo se genera el marcado de estas plantillas.

use super::{Action, HetairosError, Picture};
use crate::search::web::Hit;
use gtk::glib;
use std::fmt::Write;

const STYLE: &str = "\
body{font-family:sans-serif;line-height:1.6;margin:0;padding:2rem 1rem}\
main{max-width:760px;margin:0 auto}\
.q{margin-left:auto;width:fit-content;max-width:80%;padding:.6rem 1rem;border-radius:1.2rem;background:#8882}\
.status,.meta{opacity:.7}.meta{font-size:.85rem}\
.busy::before{content:'';display:inline-block;width:.8em;height:.8em;margin-right:.6em;\
border:2px solid;border-right-color:transparent;border-radius:50%;animation:spin .8s linear infinite}\
@keyframes spin{to{transform:rotate(360deg)}}\
.cite{font-size:.75em;vertical-align:super;text-decoration:none;margin-left:1px}\
.answer{display:flex;flex-wrap:wrap;gap:1.5rem;align-items:flex-start;margin:1rem 0}\
.answer figure{flex:1 1 220px;max-width:300px;margin:0}\
.answer figure img{width:100%;max-height:420px;object-fit:contain;border-radius:.5rem}\
.answer figcaption{font-size:.75rem;opacity:.6}\
.answer>div{flex:2 1 320px;min-width:0}.answer>div>:first-child{margin-top:0}\
.card{max-width:30rem;margin:3rem auto;padding:2rem 1.5rem;text-align:center;border-radius:1rem;background:#8881}\
.card svg{width:3rem;height:3rem;opacity:.7}.card h2{margin:.75rem 0 .25rem;font-size:1.25rem}\
.card .note{font-size:.85rem;color:#c0392b}\
.actions{display:flex;flex-wrap:wrap;justify-content:center;gap:.75rem;margin-top:1.5rem}\
.button{padding:.55rem 1.4rem;border-radius:2rem;background:#8883;color:inherit;text-decoration:none;font-weight:600}\
.button.main{background:#3584e4;color:#fff}.button:hover{filter:brightness(1.1)}\
.sources li{margin-bottom:.4rem}.sources small{display:block;opacity:.6}";

fn escape(s: &str) -> String {
    glib::markup_escape_text(s).to_string()
}

fn host(url: &str) -> String {
    glib::Uri::parse(url, glib::UriFlags::NONE)
        .ok()
        .and_then(|u| u.host())
        .map(Into::into)
        .unwrap_or_default()
}

/// Dos columnas sin bordes: imagen a la izquierda y `text` (HTML propio) a la derecha.
/// Sin imagen, el texto ocupa todo el ancho.
pub fn with_picture(text: &str, picture: Option<&Picture>) -> String {
    match picture {
        None => text.to_string(),
        Some(p) => format!(
            "<div class=answer><figure><img src=\"{}\" alt=\"{}\">\
             <figcaption><a href=\"{}\">{}</a></figcaption></figure><div>{text}</div></div>",
            escape(&p.image),
            escape(&p.title),
            escape(&p.page),
            escape(&host(&p.page)),
        ),
    }
}

/// Convierte `**texto**` (sobre texto ya escapado). Un `**` sin pareja se deja tal cual.
fn bold(s: &str) -> String {
    let parts: Vec<&str> = s.split("**").collect();
    let mut out = String::new();
    for (i, part) in parts.iter().enumerate() {
        if i % 2 == 0 {
            out.push_str(part);
        } else if i + 1 < parts.len() {
            let _ = write!(out, "<b>{part}</b>");
        } else {
            let _ = write!(out, "**{part}");
        }
    }
    out
}

/// Enlaza `[n]` y `[n, m]` con su fuente. Las citas a fuentes inexistentes se eliminan.
fn citations(s: &str, sources: &[Hit]) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let tail = &rest[open + 1..];
        let numbers = tail.find(']').and_then(|close| {
            tail[..close]
                .split(',')
                .map(|n| n.trim().parse::<usize>().ok())
                .collect::<Option<Vec<_>>>()
                .map(|n| (n, close))
        });
        match numbers {
            Some((numbers, close)) => {
                for n in numbers {
                    if let Some(hit) = n.checked_sub(1).and_then(|i| sources.get(i)) {
                        let _ = write!(
                            out,
                            "<a class=cite href=\"{}\" title=\"{}\">[{n}]</a>",
                            escape(&hit.url),
                            escape(&hit.title)
                        );
                    }
                }
                rest = &tail[close + 1..];
            }
            None => {
                out.push('[');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

fn inline(s: &str, sources: &[Hit]) -> String {
    citations(&bold(&escape(s)), sources)
}

/// Marcado ligero por líneas: títulos, listas y párrafos. Lo demás queda como texto.
pub fn markdown(text: &str, sources: &[Hit]) -> String {
    let mut out = String::new();
    let mut list: Option<&str> = None;
    for line in text.lines().map(str::trim) {
        let bullet = line.strip_prefix("- ").or_else(|| line.strip_prefix("* "));
        let numbered = line
            .split_once(". ")
            .filter(|(n, _)| !n.is_empty() && n.len() <= 2 && n.bytes().all(|b| b.is_ascii_digit()))
            .map(|(_, rest)| rest);
        let (kind, content) = match (bullet, numbered) {
            (Some(c), _) => (Some("ul"), c),
            (None, Some(c)) => (Some("ol"), c),
            (None, None) => (None, line),
        };
        // Una línea en blanco no parte una lista.
        if line.is_empty() {
            continue;
        }
        if list != kind {
            if let Some(open) = list {
                let _ = write!(out, "</{open}>");
            }
            if let Some(open) = kind {
                let _ = write!(out, "<{open}>");
            }
            list = kind;
        }
        if kind.is_some() {
            let _ = write!(out, "<li>{}</li>", inline(content, sources));
        } else if content.starts_with('#') {
            let title = content.trim_start_matches('#').trim();
            let _ = write!(out, "<h3>{}</h3>", inline(title, sources));
        } else {
            let _ = write!(out, "<p>{}</p>", inline(content, sources));
        }
    }
    if let Some(open) = list {
        let _ = write!(out, "</{open}>");
    }
    out
}

/// Documento completo: pregunta, cuerpo (ya en HTML propio) y fuentes.
pub fn page(question: &str, body: &str, sources: &[Hit]) -> String {
    let mut out = format!(
        "<!doctype html><meta charset=utf-8><title>{q}</title>\
         <meta http-equiv=Content-Security-Policy content=\"default-src 'none'; style-src 'unsafe-inline'; img-src https:\">\
         <meta name=referrer content=no-referrer><meta name=color-scheme content='light dark'>\
         <style>{STYLE}</style><main><p class=q>{q}</p>{body}",
        q = escape(question)
    );
    if !sources.is_empty() {
        out.push_str("<h3>Fuentes</h3><ol class=sources>");
        for hit in sources {
            let _ = write!(
                out,
                "<li><a href=\"{}\">{}</a><small>{}</small></li>",
                escape(&hit.url),
                escape(&hit.title),
                escape(&host(&hit.url))
            );
        }
        out.push_str("</ol>");
    }
    out.push_str("</main>");
    out
}

const INSTALL_URL: &str = "https://flathub.org/es/apps/io.github.N3kosempai.hetairos-ai";

const ICON: &str = "<svg viewBox='0 0 24 24' fill=none stroke=currentColor stroke-width=1.8 \
stroke-linecap=round aria-hidden=true><circle cx=12 cy=12 r=9.5 /><path d='M12 7.5v5.5M12 16.5v.01'/></svg>";

fn button(href: &str, label: &str, main: bool) -> String {
    let class = if main { "button main" } else { "button" };
    format!("<a class=\"{class}\" href=\"{}\">{}</a>", escape(href), escape(label))
}

/// Tarjeta para cuando no se puede usar Hetairos. `note` avisa de que una acción falló.
pub fn problem(error: &HetairosError, note: Option<&str>) -> String {
    let retry = |main| button(Action::Retry.uri(), "Reintentar", main);
    let (title, text, actions) = match error {
        HetairosError::NotFound => (
            "No se encontró Hetairos AI",
            "La búsqueda con IA lo necesita. Instálalo o, si ya lo tienes, ábrelo y vuelve a intentarlo.",
            button(INSTALL_URL, "Instalar", true) + &retry(false),
        ),
        HetairosError::NoLicense => (
            "Hetairos AI necesita una licencia",
            "No tiene una licencia activa. Ábrelo para activarla y vuelve a intentarlo.",
            button(Action::OpenHetairos.uri(), "Abrir Hetairos", true) + &retry(false),
        ),
        HetairosError::Other(message) => ("No se pudo usar Hetairos AI", message.as_str(), retry(true)),
    };
    let note = note.map_or(String::new(), |n| format!("<p class=note>{}</p>", escape(n)));
    format!(
        "<section class=card role=alert>{ICON}<h2>{}</h2><p>{}</p>{note}<div class=actions>{actions}</div></section>",
        escape(title),
        escape(text)
    )
}

pub fn status(message: &str) -> String {
    format!("<p class=status>{}</p>", escape(message))
}

/// Estado en curso, con indicador de actividad.
pub fn progress(message: &str) -> String {
    format!("<p class=\"status busy\">{}</p>", escape(message))
}

pub fn meta(message: &str) -> String {
    format!("<p class=meta>{}</p>", escape(message))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sources() -> Vec<Hit> {
        vec![Hit {
            title: "Uno".into(),
            url: "https://example.com/?a=1&b=\"2\"".into(),
            snippet: String::new(),
        }]
    }

    #[test]
    fn model_output_is_escaped() {
        let html = markdown("<script>alert(1)</script> [x](javascript:1)", &sources());
        assert!(!html.contains("<script"));
        assert!(!html.contains("href"));
    }

    #[test]
    fn only_existing_sources_are_linked() {
        let html = markdown("Dato [1, 7] y otro [0][9].", &sources());
        assert_eq!(html.matches("class=cite").count(), 1);
        assert!(!html.contains("[7]") && !html.contains("[9]") && !html.contains("[0]"));
        assert!(html.contains("&amp;b=&quot;2&quot;"));
    }

    #[test]
    fn each_problem_offers_its_actions() {
        let missing = problem(&HetairosError::NotFound, None);
        assert!(missing.contains(INSTALL_URL) && missing.contains(Action::Retry.uri()));
        let unpaid = problem(&HetairosError::NoLicense, Some("<b>"));
        assert!(unpaid.contains(Action::OpenHetairos.uri()) && !unpaid.contains(INSTALL_URL));
        assert!(unpaid.contains("&lt;b&gt;"));
        let other = problem(&HetairosError::Other("<i>x</i>".into()), None);
        assert!(!other.contains("<i>") && other.contains(Action::Retry.uri()));
    }

    #[test]
    fn lists_and_bold() {
        let html = markdown("Intro\n\n- **A**: x\n\n- B\n1. C\nfin ** suelto", &[]);
        assert_eq!(
            html,
            "<p>Intro</p><ul><li><b>A</b>: x</li><li>B</li></ul><ol><li>C</li></ol><p>fin ** suelto</p>"
        );
    }
}
