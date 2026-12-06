//! Download rules: file names, risk, confirmation and formatting. Pure logic, no GTK, tested.
//! Everything coming from a server (names, types, URLs) is untrusted.

use crate::i18n::{tr, trf};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Longest file name we create, in bytes. Leaves room for a " (n)" suffix and WebKit's temporary one.
const MAX_NAME_BYTES: usize = 200;
const FALLBACK_NAME: &str = "descarga";

/// More downloads than this from one origin inside the window need confirmation.
const BURST_LIMIT: usize = 3;
const BURST_WINDOW_MS: u64 = 10_000;

/// Extensions that can run code or install software when opened.
const EXECUTABLE_EXTENSIONS: &[&str] = &[
    "apk", "appimage", "bash", "bat", "bin", "cmd", "com", "deb", "desktop", "dmg", "elf", "exe",
    "flatpak", "flatpakref", "flatpakrepo", "jar", "js", "mjs", "msi", "out", "pkg", "pl", "ps1",
    "py", "rb", "rpm", "run", "scr", "sh", "snap", "vbs", "zsh",
];

const EXECUTABLE_TYPES: &[&str] = &[
    "application/java-archive",
    "application/vnd.appimage",
    "application/vnd.debian.binary-package",
    "application/vnd.flatpak",
    "application/vnd.flatpak.ref",
    "application/vnd.flatpak.repo",
    "application/x-desktop",
    "application/x-executable",
    "application/x-iso9660-appimage",
    "application/x-ms-dos-executable",
    "application/x-msdownload",
    "application/x-pie-executable",
    "application/x-rpm",
    "application/x-sharedlib",
    "application/x-shellscript",
    "text/x-python",
    "text/x-shellscript",
];

/// Characters that are invisible or reorder text, usable to disguise an extension.
fn is_deceptive(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
}

/// Splits `name` into stem and extension (with its dot), keeping `.tar.xx` together.
fn split_extension(name: &str) -> (&str, &str) {
    let Some(dot) = name.rfind('.').filter(|&i| i > 0) else {
        return (name, "");
    };
    let start = match name[..dot].strip_suffix(".tar") {
        Some(stem) if !stem.is_empty() => stem.len(),
        _ => dot,
    };
    name.split_at(start)
}

fn truncate_bytes(s: &str, max: usize) -> &str {
    let mut end = max.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Turns the name suggested by a server into a safe, visible file name without directories.
pub fn safe_file_name(suggested: &str) -> String {
    let last = suggested.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last.chars().filter(|&c| !is_deceptive(c)).collect();
    // No hidden files, and no trailing dots or spaces.
    let clean = clean.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if clean.is_empty() {
        return FALLBACK_NAME.into();
    }
    if clean.len() <= MAX_NAME_BYTES {
        return clean.into();
    }
    let (stem, ext) = split_extension(clean);
    if ext.len() >= MAX_NAME_BYTES / 2 {
        return truncate_bytes(clean, MAX_NAME_BYTES).into();
    }
    format!("{}{ext}", truncate_bytes(stem, MAX_NAME_BYTES - ext.len()))
}

/// First path in `dir` for `name` that is not taken: `name`, `name (1)`, `name (2)`…
pub fn unique_path(dir: &Path, name: &str, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let (stem, ext) = split_extension(name);
    std::iter::once(dir.join(name))
        .chain((1u32..).map(|n| dir.join(format!("{stem} ({n}){ext}"))))
        .find(|p| !taken(p))
        .expect("unbounded sequence of candidates")
}

pub fn is_executable_name(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| EXECUTABLE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

pub fn is_executable_type(mime: &str) -> bool {
    let essence = mime.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    EXECUTABLE_TYPES.contains(&essence.as_str())
}

/// The content is a program although the name does not say so.
pub fn is_disguised(name: &str, sniffed_mime: &str) -> bool {
    is_executable_type(sniffed_mime) && !is_executable_name(name)
}

/// Host of an `http(s)` URL (also inside `blob:`), lower-cased and without port or credentials.
pub fn host(uri: &str) -> Option<String> {
    let uri = uri.strip_prefix("blob:").unwrap_or(uri);
    let (scheme, rest) = uri.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next()?,
        None => authority.split(':').next()?,
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// Sent in clear text over the network (loopback does not leave the machine).
pub fn is_insecure(uri: &str) -> bool {
    let plain = uri.strip_prefix("blob:").unwrap_or(uri);
    if !plain.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("http://")) {
        return false;
    }
    !host(uri).is_some_and(|h| {
        h == "localhost" || h == "::1" || h.parse::<std::net::Ipv4Addr>().is_ok_and(|a| a.is_loopback())
    })
}

pub fn origin_label(uri: &str) -> String {
    host(uri).unwrap_or_else(|| tr("content generated by the page"))
}

/// Should this response be saved instead of shown?
pub fn wants_download(status: u32, mime_supported: bool, content_disposition: Option<&str>) -> bool {
    if status >= 400 {
        return false;
    }
    let attachment = content_disposition
        .and_then(|v| v.split(';').next())
        .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("attachment"));
    attachment || !mime_supported
}

/// WebKit reports success even if the connection closed early. `total` is 0 when unknown, and it
/// does not compare with the saved size when the body was compressed in transit.
pub fn is_truncated(received: u64, total: u64, content_encoding: Option<&str>) -> bool {
    let encoded = content_encoding.is_some_and(|e| !e.trim().eq_ignore_ascii_case("identity"));
    !encoded && total > 0 && received < total
}

/// Below this size, restarting costs less than a second request.
const MIN_RESUMABLE_BYTES: u64 = 1 << 20;

/// What the response of a download says about resuming it.
#[derive(Clone, Copy)]
pub struct ResponseFacts<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub status: u32,
    pub total: u64,
    pub accept_ranges: Option<&'a str>,
    pub etag: Option<&'a str>,
    pub content_encoding: Option<&'a str>,
}

/// The validator to resume with, if this download can be handed to the resumable engine.
/// Only a `GET` can be asked again.
pub fn resumable_etag<'a>(r: &ResponseFacts<'a>) -> Option<&'a str> {
    let plain = r.content_encoding.is_none_or(|e| e.trim().eq_ignore_ascii_case("identity"));
    let ranges = r.accept_ranges.is_some_and(|v| v.trim().eq_ignore_ascii_case("bytes"));
    let web = r.url.starts_with("http://") || r.url.starts_with("https://");
    (r.method == "GET" && web && r.status == 200 && r.total >= MIN_RESUMABLE_BYTES && plain && ranges)
        .then_some(r.etag?)
        .and_then(super::http::strong_etag)
}

/// Detects a page firing many downloads in a row.
#[derive(Default)]
pub struct Burst(HashMap<String, Vec<u64>>);

impl Burst {
    /// Records a download and says whether it exceeds the limit.
    pub fn register(&mut self, origin: &str, now_ms: u64) -> bool {
        let times = self.0.entry(origin.to_string()).or_default();
        times.retain(|t| now_ms.saturating_sub(*t) < BURST_WINDOW_MS);
        times.push(now_ms);
        times.len() > BURST_LIMIT
    }
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["kB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 999.95 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

fn format_duration(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs} s"),
        60..=3599 => format!("{} min", secs.div_ceil(60)),
        _ => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
    }
}

/// "3.0 MB of 10.0 MB · 1.0 MB/s · 7 s left". `total` is 0 when the server does not say;
/// `base` bytes were there before the `elapsed_secs` being measured.
pub fn progress_text(received: u64, total: u64, base: u64, elapsed_secs: f64) -> String {
    let mut out = format_size(received);
    if total > 0 {
        out = trf("{received} of {total}", &[("received", &out), ("total", &format_size(total))]);
    }
    let transferred = received.saturating_sub(base);
    if elapsed_secs >= 1.0 && transferred > 0 {
        let speed = (transferred as f64 / elapsed_secs) as u64;
        out.push_str(&format!(" · {}/s", format_size(speed)));
        if total > received && speed > 0 {
            let left = format_duration((total - received) / speed);
            out.push_str(" · ");
            out.push_str(&trf("{time} left", &[("time", &left)]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_lose_directories_hidden_prefix_and_deceptive_characters() {
        assert_eq!(safe_file_name("../../.bashrc"), "bashrc");
        assert_eq!(safe_file_name("C:\\tmp\\a.txt"), "a.txt");
        assert_eq!(safe_file_name("foto\u{202E}gpj.exe"), "fotogpj.exe");
        assert_eq!(safe_file_name("a\nb\0.pdf. "), "ab.pdf");
        assert_eq!(safe_file_name(" .. "), FALLBACK_NAME);
        assert_eq!(safe_file_name("dir/"), FALLBACK_NAME);
    }

    #[test]
    fn long_names_keep_the_extension() {
        let name = safe_file_name(&format!("{}.tar.gz", "ñ".repeat(300)));
        assert!(name.len() <= MAX_NAME_BYTES);
        assert!(name.ends_with(".tar.gz"));
    }

    #[test]
    fn taken_names_are_numbered() {
        let used = [PathBuf::from("/d/a.tar.gz"), PathBuf::from("/d/a (1).tar.gz")];
        let free = unique_path(Path::new("/d"), "a.tar.gz", |p| used.iter().any(|u| u == p));
        assert_eq!(free, PathBuf::from("/d/a (2).tar.gz"));
        assert_eq!(unique_path(Path::new("/d"), "b", |_| false), PathBuf::from("/d/b"));
    }

    #[test]
    fn executables_are_detected_by_name_and_content() {
        assert!(is_executable_name("setup.AppImage"));
        assert!(is_executable_name("foto.jpg.exe"));
        assert!(!is_executable_name("report.pdf"));
        assert!(is_executable_type("application/x-shellscript; charset=utf-8"));
        assert!(is_disguised("report.pdf", "application/x-executable"));
        assert!(!is_disguised("run.sh", "application/x-shellscript"));
    }

    #[test]
    fn insecure_means_plain_http_outside_this_machine() {
        assert!(is_insecure("http://example.org/a"));
        assert!(is_insecure("blob:http://example.org/uuid"));
        assert!(is_insecure("http://127.example.org/a"));
        assert!(!is_insecure("https://example.org/a"));
        assert!(!is_insecure("http://localhost:8000/a"));
        assert!(!is_insecure("http://127.0.0.1/a"));
        assert!(!is_insecure("data:text/plain,x"));
    }

    #[test]
    fn host_ignores_credentials_and_port() {
        assert_eq!(host("https://good.com@Evil.org:8/x").as_deref(), Some("evil.org"));
        assert_eq!(host("http://[::1]:80/").as_deref(), Some("::1"));
        assert_eq!(host("data:,a"), None);
    }

    #[test]
    fn attachments_and_unknown_types_are_downloaded() {
        assert!(wants_download(200, true, Some("Attachment; filename=a.txt")));
        assert!(wants_download(200, false, None));
        assert!(!wants_download(200, true, Some("inline")));
        assert!(!wants_download(404, false, Some("attachment")));
    }

    #[test]
    fn short_bodies_are_truncated_unless_compressed() {
        assert!(is_truncated(1000, 50_000, None));
        assert!(is_truncated(1000, 50_000, Some("identity")));
        assert!(!is_truncated(50_000, 50_000, None));
        assert!(!is_truncated(1000, 0, None));
        assert!(!is_truncated(900, 1000, Some("gzip")));
    }

    #[test]
    fn only_repeatable_downloads_with_a_strong_validator_are_resumable() {
        let ok = ResponseFacts {
            method: "GET",
            url: "https://a.org/f",
            status: 200,
            total: 5 << 20,
            accept_ranges: Some("bytes"),
            etag: Some("\"v1\""),
            content_encoding: None,
        };
        assert_eq!(resumable_etag(&ok), Some("\"v1\""));
        assert_eq!(resumable_etag(&ResponseFacts { method: "POST", ..ok }), None);
        assert_eq!(resumable_etag(&ResponseFacts { etag: Some("W/\"v1\""), ..ok }), None);
        assert_eq!(resumable_etag(&ResponseFacts { accept_ranges: None, ..ok }), None);
        assert_eq!(resumable_etag(&ResponseFacts { total: 10, ..ok }), None);
        assert_eq!(resumable_etag(&ResponseFacts { content_encoding: Some("gzip"), ..ok }), None);
    }

    #[test]
    fn bursts_need_confirmation_and_expire() {
        let mut burst = Burst::default();
        for t in 0..3 {
            assert!(!burst.register("a", t));
        }
        assert!(burst.register("a", 3));
        assert!(!burst.register("b", 3));
        assert!(!burst.register("a", 60_000));
    }

    #[test]
    fn progress_is_readable() {
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(1_500_000), "1.5 MB");
        assert_eq!(progress_text(3_000_000, 10_000_000, 0, 3.0), "3.0 MB of 10.0 MB · 1.0 MB/s · 7 s left");
        assert_eq!(progress_text(5_000_000, 10_000_000, 4_000_000, 1.0), "5.0 MB of 10.0 MB · 1.0 MB/s · 5 s left");
        assert_eq!(progress_text(10, 0, 0, 0.1), "10 B");
    }
}
