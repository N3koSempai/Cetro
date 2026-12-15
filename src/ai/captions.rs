//! Captions of a video, as the page's own player downloads them. The player asks for them with
//! whatever proof the site requires, so the browser only watches those requests and reads what
//! came back. The text is untrusted: it only goes to the model, as data.

/// Isolated world where the player is asked for its captions.
pub const WORLD: &str = "cetro-captions";
/// Turns the captions of the player on; answers `{"video":bool,"changed":n}`.
pub const ENABLE_SCRIPT: &str = include_str!("captions.js");
/// Leaves the player as `ENABLE_SCRIPT` found it.
pub const RESTORE_SCRIPT: &str = "for (const undo of globalThis.cetroUndo || []) undo(); globalThis.cetroUndo = [];";

/// Most that is read of one caption file.
pub const MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Cue {
    /// Seconds from the start of the video.
    pub start: f64,
    pub text: String,
}

/// Whether a request may be a caption file. Cheap, so it can run on every request of a page; the
/// body decides in `parse`.
pub fn is_candidate(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or_default().to_ascii_lowercase();
    url.contains("timedtext") || [".vtt", ".srt", ".ttml", ".dfxp"].iter().any(|ext| path.ends_with(ext))
}

/// Downloads a caption file the page asked for, when the browser could not hand over its body.
/// Only public addresses, and without cookies: the page's own request already carried what was needed.
pub async fn download(url: &str) -> Option<Vec<u8>> {
    use gtk::glib;
    use soup::prelude::*;
    if !super::images::is_public(url) {
        return None;
    }
    let session = soup::Session::new();
    session.set_timeout(8);
    session.set_user_agent(concat!("CetroBrowser/", env!("CARGO_PKG_VERSION")));
    let message = soup::Message::new("GET", url).ok()?;
    let stream = session.send_future(&message, glib::Priority::DEFAULT).await.ok()?;
    if message.status() != soup::Status::Ok || !super::images::is_public(&message.uri()?.to_str()) {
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
    Some(body)
}

/// The cues of a caption file in any of the formats players use. Empty if it is none of them.
pub fn parse(body: &[u8]) -> Vec<Cue> {
    if body.len() > MAX_BYTES {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(body);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    let cues = if text.starts_with('{') {
        json3(text)
    } else if text.starts_with("WEBVTT") {
        vtt(text)
    } else if text.starts_with('<') {
        xml(text)
    } else {
        Vec::new()
    };
    let mut cues: Vec<Cue> = cues.into_iter().filter(|c| !c.text.is_empty()).collect();
    cues.sort_by(|a, b| a.start.total_cmp(&b.start));
    // Rolling captions repeat the line that stays on screen.
    cues.dedup_by(|b, a| a.text == b.text);
    cues
}

fn clean(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `{"events":[{"tStartMs":0,"segs":[{"utf8":"text"}]}]}`
fn json3(text: &str) -> Vec<Cue> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else { return Vec::new() };
    let Some(events) = value["events"].as_array() else { return Vec::new() };
    events
        .iter()
        .filter_map(|event| {
            let start = event["tStartMs"].as_f64()? / 1000.0;
            let words: String = event["segs"].as_array()?.iter().filter_map(|s| s["utf8"].as_str()).collect();
            Some(Cue { start, text: clean(&words) })
        })
        .collect()
}

/// `00:01.500`, `01:02:03.250` or `1,500` (SubRip) to seconds.
fn clock(s: &str) -> Option<f64> {
    let mut seconds = 0.0;
    for part in s.trim().replace(',', ".").split(':') {
        seconds = seconds * 60.0 + part.parse::<f64>().ok()?;
    }
    Some(seconds)
}

fn entities(s: &str) -> String {
    s.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}

/// Text without the `<c>`, `<i>` or `<00:01.000>` tags of the cue.
fn untagged(s: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in s.chars() {
        match c {
            '<' => inside = true,
            '>' if inside => inside = false,
            _ if !inside => out.push(c),
            _ => {}
        }
    }
    clean(&entities(&out))
}

/// WebVTT, and SubRip, which only differs in its numbering and its comma.
fn vtt(text: &str) -> Vec<Cue> {
    let mut cues = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let Some((from, _)) = line.split_once("-->") else { continue };
        let Some(start) = clock(from) else { continue };
        let mut words = Vec::new();
        for line in lines.by_ref() {
            if line.trim().is_empty() {
                break;
            }
            words.push(untagged(line));
        }
        cues.push(Cue { start, text: clean(&words.join(" ")) });
    }
    cues
}

/// The value of attribute `name` in the tag `tag` (the text between `<` and `>`).
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let at = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    let rest = &tag[at..];
    Some(&rest[..rest.find('"')?])
}

/// `<p t="1500">` (milliseconds), `<text start="1.5">` and `<p begin="00:01.500">` (TTML).
fn xml(text: &str) -> Vec<Cue> {
    let mut cues = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        let Some(close) = rest.find('>') else { break };
        let tag = &rest[..close];
        let name = tag.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or_default();
        let start = match name {
            "p" => attribute(tag, "t")
                .and_then(|t| t.parse::<f64>().ok())
                .map(|ms| ms / 1000.0)
                .or_else(|| attribute(tag, "begin").and_then(clock)),
            "text" => attribute(tag, "start").and_then(|s| s.parse().ok()),
            _ => None,
        };
        rest = &rest[close + 1..];
        let Some(start) = start else { continue };
        let end = rest.find("</p>").into_iter().chain(rest.find("</text>")).min().unwrap_or(rest.len());
        cues.push(Cue { start, text: untagged(&rest[..end]) });
        rest = &rest[end..];
    }
    cues
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json3_joins_the_pieces_of_each_event() {
        let body = br#"{"events":[{"tStartMs":0},{"tStartMs":1500,"segs":[{"utf8":"Hello "},{"utf8":"world\n"}]},
            {"tStartMs":4000,"segs":[{"utf8":"\n"}]},{"tStartMs":5000,"segs":[{"utf8":"Bye"}]}]}"#;
        let cues = parse(body);
        assert_eq!(cues, [Cue { start: 1.5, text: "Hello world".into() }, Cue { start: 5.0, text: "Bye".into() }]);
    }

    #[test]
    fn webvtt_loses_its_tags_and_repeated_lines() {
        let body = "WEBVTT\nKind: captions\n\n1\n00:00:01.000 --> 00:00:03.000 align:start\nHi <c.x>there</c> &amp; you\n\n\
                    00:03.000 --> 00:04.000\nHi there &amp; you\n\n01:00:00.500 --> 01:00:02.000\nLate\n";
        let cues = parse(body.as_bytes());
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0], Cue { start: 1.0, text: "Hi there & you".into() });
        assert_eq!(cues[1].start, 3600.5);
    }

    #[test]
    fn xml_formats() {
        let srv3 = r#"<?xml version="1.0"?><timedtext><body><p t="2500" d="1000">One <s>two</s></p><p t="4000">Three</p></body></timedtext>"#;
        let cues = parse(srv3.as_bytes());
        assert_eq!(cues, [Cue { start: 2.5, text: "One two".into() }, Cue { start: 4.0, text: "Three".into() }]);
        let srv1 = r#"<transcript><text start="1.5" dur="2">A &amp;amp; B</text></transcript>"#;
        assert_eq!(parse(srv1.as_bytes()), [Cue { start: 1.5, text: "A &amp; B".into() }]);
    }

    #[test]
    fn anything_else_is_not_captions() {
        assert!(parse(b"").is_empty());
        assert!(parse(b"<html><body>no</body></html>").is_empty());
        assert!(parse(b"{\"a\":1}").is_empty());
        assert!(is_candidate("https://example.com/api/timedtext?v=x&fmt=json3"));
        assert!(is_candidate("https://example.com/en.vtt?token=1"));
        assert!(!is_candidate("https://example.com/video.mp4"));
    }
}
