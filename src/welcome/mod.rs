//! First run: a short presentation and the license, which must be accepted to use Cetro.
//!
//! What is remembered is a digest of the accepted text, so a changed license is asked again.

pub mod ui;

use gtk::glib;
use std::path::{Path, PathBuf};

/// Built into the binary: there is only one copy of the text. It is not translated, which would
/// make a second legal text.
const LICENSE: &str = include_str!("../../LICENSE.md");

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pending {
    /// Nothing was ever accepted.
    Presentation,
    /// Another text was accepted: only the license is shown again.
    License,
}

fn digest(text: &str) -> String {
    glib::compute_checksum_for_string(glib::ChecksumType::Sha256, text).map(Into::into).unwrap_or_default()
}

fn file(data_dir: &Path) -> PathBuf {
    data_dir.join("license-accepted")
}

fn pending_for(data_dir: &Path, license: &str) -> Option<Pending> {
    match std::fs::read_to_string(file(data_dir)) {
        Ok(accepted) if accepted.trim() == digest(license) => None,
        Ok(_) => Some(Pending::License),
        Err(_) => Some(Pending::Presentation),
    }
}

/// What has to be shown before the browser, if anything.
pub fn pending(data_dir: &Path) -> Option<Pending> {
    pending_for(data_dir, LICENSE)
}

fn record(data_dir: &Path, license: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    std::fs::write(file(data_dir), digest(license))
}

/// Remembers the acceptance. If it cannot be written, it is asked again next time.
pub fn accept(data_dir: &Path) {
    if let Err(e) = record(data_dir, LICENSE) {
        eprintln!("[welcome] cannot save the acceptance: {e}");
    }
}

/// `**bold**` and `***bold italic***` of an escaped line. An unpaired mark stays as written.
fn emphasis(line: &str) -> String {
    let mut out = line.to_string();
    for (mark, open, close) in [("***", "<b><i>", "</i></b>"), ("**", "<b>", "</b>")] {
        let parts: Vec<&str> = out.split(mark).collect();
        if parts.len() % 2 == 0 {
            continue;
        }
        out = parts
            .iter()
            .enumerate()
            .map(|(i, part)| if i % 2 == 1 { format!("{open}{part}{close}") } else { part.to_string() })
            .collect();
    }
    out
}

/// The Markdown a license uses (headings, lists, rules and emphasis) as Pango markup.
fn markup(markdown: &str) -> String {
    let lines: Vec<String> = markdown
        .lines()
        .map(|line| {
            let line = glib::markup_escape_text(line.trim_end());
            let level = line.chars().take_while(|c| *c == '#').count();
            if level > 0 {
                let size = match level {
                    1 => "x-large",
                    2 => "large",
                    _ => "medium",
                };
                return format!("<span size=\"{size}\" weight=\"bold\">{}</span>", emphasis(line[level..].trim()));
            }
            if line == "---" {
                return "────────".to_string();
            }
            match line.strip_prefix("- ") {
                Some(item) => format!("• {}", emphasis(item)),
                None => emphasis(&line),
            }
        })
        .collect();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_license_is_asked_again() {
        let dir = std::env::temp_dir().join(format!("cetro-welcome-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(pending_for(&dir, "one"), Some(Pending::Presentation));
        record(&dir, "one").unwrap();
        assert_eq!(pending_for(&dir, "one"), None);
        assert_eq!(pending_for(&dir, "two"), Some(Pending::License));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn markdown_becomes_valid_markup() {
        assert_eq!(markup("## A <b>"), "<span size=\"large\" weight=\"bold\">A &lt;b&gt;</span>");
        assert_eq!(markup("- **x** & y"), "• <b>x</b> &amp; y");
        assert_eq!(markup("***no*** a ** b"), "<b><i>no</i></b> a ** b");
        // The whole license parses.
        gtk::pango::parse_markup(&markup(LICENSE), '\0').unwrap();
    }
}
