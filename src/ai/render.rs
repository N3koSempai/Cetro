//! Página de la respuesta. La salida del modelo y los datos de la web no son de confianza:
//! todo se escapa y solo se genera el marcado de estas plantillas.

use crate::i18n::tr;
use super::{Action, HetairosError, Picture};
use crate::search::web::Hit;
use gtk::glib;
use std::fmt::Write;

/// On top of `theme::PAGE_CSS`.
const STYLE: &str = "\
body{padding:40px 24px}\
main{max-width:720px;margin:0 auto}\
.q{font-size:32px;margin:0 0 24px}\
.status{color:var(--muted)}\
.meta{font:12px/1.6 var(--mono);color:var(--accent)}\
.busy::before{content:'';display:inline-block;width:.8em;height:.8em;margin-right:.6em;\
border:2px solid var(--accent);border-right-color:transparent;border-radius:50%;animation:spin .8s linear infinite}\
@keyframes spin{to{transform:rotate(360deg)}}\
.cite{font:500 12px var(--mono);vertical-align:super;text-decoration:none;margin-left:2px}\
.answer{display:flex;flex-wrap:wrap;gap:24px;align-items:flex-start;margin:16px 0}\
.answer figure{flex:1 1 220px;max-width:300px;margin:0}\
.answer figure img{width:100%;max-height:420px;object-fit:contain;border-radius:10px}\
.answer figcaption{font:12px var(--mono);color:var(--muted)}\
.answer>div{flex:2 1 320px;min-width:0}.answer>div>:first-child{margin-top:0}\
.card{max-width:480px;margin:48px auto;padding:32px 24px;text-align:center;border:1px solid var(--line);\
border-radius:18px;background:var(--raised)}\
.card svg{width:48px;height:48px;color:var(--muted)}.card h2{margin:12px 0 4px;font-size:20px}\
.card .note{font-size:14px;color:var(--danger)}\
.actions{display:flex;flex-wrap:wrap;justify-content:center;gap:16px;margin-top:24px}\
.button{min-height:40px;box-sizing:border-box;padding:8px 24px;border:1px solid var(--line);border-radius:10px;\
color:var(--strong);text-decoration:none;font-weight:600}\
.button.main{border-color:var(--accent);background:var(--accent);color:var(--on-accent)}\
.button:hover{filter:brightness(1.1)}\
.sources{list-style:none;padding:0;display:grid;grid-template-columns:repeat(auto-fill,minmax(200px,1fr));gap:16px;\
counter-reset:source}\
.sources li{counter-increment:source;padding:16px;border:1px solid var(--line);border-radius:14px;\
background:var(--raised);font-size:14px;overflow-wrap:anywhere}\
.sources li::before{content:'[' counter(source) ']';display:block;font:500 12px var(--mono);color:var(--accent)}\
.sources a{color:var(--text);font-weight:600;text-decoration:none}\
.sources small{display:block;font:12px var(--mono);color:var(--muted)}\
.timeline{list-style:none;padding:0;margin:16px 0}\
.timeline li{display:flex;gap:12px;align-items:baseline;margin:10px 0}\
.when{flex:none;min-width:3.4em;box-sizing:border-box;padding:2px 8px;border:1px solid var(--line);border-radius:8px;\
background:var(--raised);font:600 13px var(--mono);color:var(--accent);text-align:center;text-decoration:none}\
.when:hover{border-color:var(--accent)}p .when{margin-left:4px}";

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
         <meta name=referrer content=no-referrer><meta name=color-scheme content=dark>\
         <style>{base}{STYLE}</style><main><h1 class=q>{q}</h1>{body}",
        q = escape(question),
        base = crate::theme::PAGE_CSS,
    );
    if !sources.is_empty() {
        let _ = write!(out, "<h3>{}</h3><ol class=sources>", escape(&tr("Sources")));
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

/// The page of the side panel: narrow, with a smaller title.
pub fn panel(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><meta charset=utf-8><title>{q}</title>\
         <meta http-equiv=Content-Security-Policy content=\"default-src 'none'; style-src 'unsafe-inline'\">\
         <meta name=referrer content=no-referrer><meta name=color-scheme content=dark>\
         <style>{base}{STYLE}body{{padding:16px}}.q{{font-size:20px;line-height:1.3;margin:0 0 16px}}\
         .card{{margin:24px 0}}</style><main><h1 class=q>{q}</h1>{body}</main>",
        q = escape(title),
        base = crate::theme::PAGE_CSS,
    )
}

pub const INSTALL_URL: &str = "https://flathub.org/apps/io.github.N3kosempai.hetairos-ai";

const ICON: &str = "<svg viewBox='0 0 24 24' fill=none stroke=currentColor stroke-width=1.8 \
stroke-linecap=round aria-hidden=true><circle cx=12 cy=12 r=9.5 /><path d='M12 7.5v5.5M12 16.5v.01'/></svg>";

fn button(href: &str, label: &str, main: bool) -> String {
    let class = if main { "button main" } else { "button" };
    format!("<a class=\"{class}\" href=\"{}\">{}</a>", escape(href), escape(label))
}

/// Tarjeta para cuando no se puede usar Hetairos. `note` avisa de que una acción falló.
pub fn problem(error: &HetairosError, note: Option<&str>) -> String {
    let retry = |main| button(Action::Retry.uri(), &tr("Try again"), main);
    let (title, text, actions) = match error {
        HetairosError::NotFound => (
            tr("Hetairos AI was not found"),
            tr("AI search needs it. Install it or, if you already have it, open it and try again."),
            button(INSTALL_URL, &tr("Install"), true) + &retry(false),
        ),
        HetairosError::NoLicense => (
            tr("Hetairos AI needs a license"),
            tr("It has no active license. Open it to activate one and try again."),
            button(Action::OpenHetairos.uri(), &tr("Open Hetairos"), true) + &retry(false),
        ),
        HetairosError::Other(message) => (tr("Could not use Hetairos AI"), message.clone(), retry(true)),
    };
    let note = note.map_or(String::new(), |n| format!("<p class=note>{}</p>", escape(n)));
    format!(
        "<section class=card role=alert>{ICON}<h2>{}</h2><p>{}</p>{note}<div class=actions>{actions}</div></section>",
        escape(&title),
        escape(&text)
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
