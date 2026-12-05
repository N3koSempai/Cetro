//! Reads the source pages and keeps the paragraphs that serve the question, for any site.
//! The text is untrusted: it only goes to the model, as data.

use super::images::is_public;
use crate::search::web::{fold, Hit};
use gtk::glib;
use soup::prelude::*;
use std::time::Duration;

/// Sources whose page is read; the rest only contribute their search snippet.
const MAX_PAGES: usize = 4;
const MAX_BYTES: usize = 2 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(8);
/// Per page. Four pages plus the snippets stay around 5 000 tokens of input.
const MAX_PAGE_CHARS: usize = 3500;
/// Shorter blocks are mostly menus, buttons and captions.
const MIN_PARAGRAPH_CHARS: usize = 80;
/// Opening paragraphs, kept even without matching words: they usually define the subject, and the
/// words of the question may be in another language.
const LEAD: usize = 2;

/// Elements whose content is not part of the text.
const SKIPPED: [&str; 11] = [
    "script", "style", "noscript", "template", "svg", "nav", "header", "footer", "aside", "form", "button",
];
/// Elements that end a paragraph.
const BLOCKS: [&str; 22] = [
    "p", "div", "li", "ul", "ol", "br", "h1", "h2", "h3", "h4", "h5", "h6", "tr", "table", "section",
    "article", "main", "body", "blockquote", "pre", "dd", "dt",
];

fn entity(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return char::from_u32(code);
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "ndash" => '–',
        "mdash" => '—',
        "laquo" => '«',
        "raquo" => '»',
        "aacute" => 'á',
        "eacute" => 'é',
        "iacute" => 'í',
        "oacute" => 'ó',
        "uacute" => 'ú',
        "ntilde" => 'ñ',
        "uuml" => 'ü',
        "iquest" => '¿',
        "iexcl" => '¡',
        _ => return None,
    })
}

fn decode(text: &str) -> String {
    let mut parts = text.split('&');
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        match part.split_once(';').and_then(|(name, rest)| Some((entity(name)?, rest))) {
            Some((c, rest)) => {
                out.push(c);
                out.push_str(rest);
            }
            None => {
                out.push('&');
                out.push_str(part);
            }
        }
    }
    out
}

/// Position after the `>` that closes the tag starting at the beginning of `s`, skipping quoted values.
fn tag_end(s: &str) -> usize {
    let mut quote = None;
    let mut previous = ' ';
    for (i, c) in s.char_indices() {
        match quote {
            Some(open) if c == open => quote = None,
            Some(_) => {}
            None if c == '>' => return i + 1,
            None if (c == '"' || c == '\'') && previous == '=' => quote = Some(c),
            None => {}
        }
        if !c.is_whitespace() {
            previous = c;
        }
    }
    s.len()
}

/// The paragraphs of an HTML document, without markup, menus or other chrome.
fn paragraphs(html: &str) -> Vec<String> {
    fn flush(current: &mut String, out: &mut Vec<String>) {
        let text = decode(current).split_whitespace().collect::<Vec<_>>().join(" ");
        if text.chars().count() >= MIN_PARAGRAPH_CHARS && !out.contains(&text) {
            out.push(text);
        }
        current.clear();
    }
    // Same byte positions as `html`.
    let lower = html.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut current = String::new();
    let mut at = 0;
    while let Some(open) = html[at..].find('<').map(|i| at + i) {
        current.push_str(&html[at..open]);
        let tag = &lower[open..];
        if tag.starts_with("<!--") {
            at = tag.find("-->").map_or(html.len(), |i| open + i + 3);
            continue;
        }
        let closing = tag.starts_with("</");
        let name: String = tag[if closing { 2 } else { 1 }..]
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect();
        // A lone '<' is text.
        if name.is_empty() && !closing && !tag.starts_with("<!") {
            current.push('<');
            at = open + 1;
            continue;
        }
        at = open + tag_end(tag);
        if BLOCKS.contains(&name.as_str()) {
            flush(&mut current, &mut out);
        } else {
            current.push(' ');
        }
        if !closing && SKIPPED.contains(&name.as_str()) && !html[open..at].ends_with("/>") {
            let end = format!("</{name}");
            at = lower[at..].find(&end).map_or(html.len(), |i| at + i);
        }
    }
    current.push_str(&html[at..]);
    flush(&mut current, &mut out);
    out
}

/// Words (of more than 3 letters) to look for in the pages.
pub fn terms(texts: &[&str]) -> Vec<String> {
    let mut terms: Vec<String> = texts
        .iter()
        .flat_map(|text| {
            fold(text)
                .split(|c: char| !c.is_alphanumeric())
                .filter(|t| t.chars().count() > 3)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect();
    terms.sort();
    terms.dedup();
    terms
}

/// How much less the end of a page counts than its start: references and related links go there.
const TAIL_PENALTY: f32 = 0.7;

/// The opening paragraphs and those with most of the `terms`, in their order in the page.
fn select(paragraphs: &[String], terms: &[String], budget: usize) -> String {
    let folded: Vec<String> = paragraphs.iter().map(|p| fold(p)).collect();
    // A term found everywhere says less than a rare one.
    let weights: Vec<f32> = terms
        .iter()
        .map(|t| {
            let found = folded.iter().filter(|p| p.contains(t.as_str())).count();
            (1.0 + folded.len() as f32 / (1.0 + found as f32)).ln()
        })
        .collect();
    let score = |i: usize| -> f32 {
        if i < LEAD {
            return f32::MAX;
        }
        let matched: f32 =
            terms.iter().zip(&weights).filter(|(t, _)| folded[i].contains(t.as_str())).map(|(_, w)| w).sum();
        matched * (1.0 - TAIL_PENALTY * i as f32 / paragraphs.len() as f32)
    };
    let mut ranked: Vec<(f32, usize)> = (0..paragraphs.len()).map(|i| (score(i), i)).collect();
    ranked.retain(|(score, _)| *score > 0.0);
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));

    let mut chosen = Vec::new();
    let mut left = budget;
    for (_, i) in ranked {
        if left < MIN_PARAGRAPH_CHARS {
            break;
        }
        let text: String = paragraphs[i].chars().take(left).collect();
        left -= text.chars().count();
        chosen.push((i, text));
    }
    chosen.sort_by_key(|(i, _)| *i);
    chosen.into_iter().map(|(_, text)| text).collect::<Vec<_>>().join("\n")
}

/// Downloads an HTML page without cookies. `None` for anything else or a non public address.
async fn download(session: soup::Session, url: String) -> Option<String> {
    let message = soup::Message::new("GET", &url).ok()?;
    let stream = session.send_future(&message, glib::Priority::DEFAULT).await.ok()?;
    // After redirects the final address must be public too.
    if message.status() != soup::Status::Ok || !is_public(&message.uri()?.to_str()) {
        return None;
    }
    let (kind, _) = message.response_headers()?.content_type()?;
    if kind != "text/html" && kind != "application/xhtml+xml" {
        return None;
    }
    let mut body = Vec::new();
    while body.len() < MAX_BYTES {
        let chunk = stream.read_bytes_future(64 * 1024, glib::Priority::DEFAULT).await.ok()?;
        if chunk.is_empty() {
            break;
        }
        body.extend_from_slice(&chunk);
    }
    let _ = stream.close_future(glib::Priority::DEFAULT).await;
    Some(match String::from_utf8(body) {
        Ok(html) => html,
        // Old pages not in UTF-8 are almost always in this superset of Latin-1.
        Err(e) => match glib::convert(e.as_bytes(), "UTF-8", "WINDOWS-1252") {
            Ok((text, _)) => String::from_utf8_lossy(&text).into_owned(),
            Err(_) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
        },
    })
}

/// For each source, the useful text of its page, or `None` if it was not read.
pub async fn read(sources: &[Hit], terms: &[String]) -> Vec<Option<String>> {
    let session = soup::Session::new();
    session.set_timeout(TIMEOUT.as_secs() as u32);
    session.set_user_agent(concat!("CetroBrowser/", env!("CARGO_PKG_VERSION")));
    let pending: Vec<_> = sources
        .iter()
        .enumerate()
        .map(|(i, hit)| {
            (i < MAX_PAGES && is_public(&hit.url)).then(|| {
                // A limit for the whole page: the session one only covers each wait.
                glib::spawn_future_local(glib::future_with_timeout(TIMEOUT, download(session.clone(), hit.url.clone())))
            })
        })
        .collect();
    let mut texts = Vec::new();
    for task in pending {
        let html = match task {
            Some(task) => task.await.ok().and_then(Result::ok).flatten(),
            None => None,
        };
        texts.push(html.map(|html| select(&paragraphs(&html), terms, MAX_PAGE_CHARS)).filter(|t| !t.is_empty()));
    }
    texts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn long(word: &str) -> String {
        format!("{word} {}", "relleno ".repeat(12)).trim().to_string()
    }

    #[test]
    fn keeps_paragraphs_and_drops_chrome() {
        let html = format!(
            "<head><style>p{{}}</style></head><nav><p>{menu}</p></nav><!-- <p>{menu}</p> -->\
             <script>if (a < b) document.write('<p>{menu}</p>')</script>\
             <p data-x=\"a>b\">{first} &amp; <a href=/x>enlace</a></p><p>corto</p><div>{second}</div>",
            menu = long("menu"),
            first = long("uno"),
            second = long("dos"),
        );
        assert_eq!(paragraphs(&html), [format!("{} & enlace", long("uno")), long("dos")]);
    }

    #[test]
    fn selects_the_opening_and_the_matching_paragraphs_in_order() {
        let all: Vec<String> = ["intro", "contexto", "cookies", "Einstein ganó el Nobel"].map(long).to_vec();
        let found = select(&all, &terms(&["premio nobel de einstein"]), 1000);
        assert_eq!(found, [&all[0], &all[1], &all[3]].map(String::as_str).join("\n"));
        assert!(select(&all, &[], 100).chars().count() <= 100);
    }
}
