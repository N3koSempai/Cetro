//! The filter list catalogue, its downloads and the preprocessor directives of the lists.
//! Lists are downloaded on the person's computer and never bundled (docs/bloqueador.md §5).

use crate::i18n::{n_, tr, trf};
use gtk::glib;
use serde_json::{json, Value};
use soup::prelude::*;
use std::path::Path;

const MAX_BYTES: usize = 20 * 1024 * 1024;
const TIMEOUT_SECS: u32 = 60;
const DEFAULT_EXPIRY_SECS: u64 = 4 * 24 * 60 * 60;
const MIN_EXPIRY_SECS: u64 = 60 * 60;
const MAX_EXPIRY_SECS: u64 = 14 * 24 * 60 * 60;
const MAX_INCLUDES: usize = 40;

#[derive(Clone, Copy, PartialEq)]
pub enum Default_ {
    On,
    Off,
    /// On when this is one of the system languages.
    Language(&'static str),
}

pub struct List {
    pub id: &'static str,
    pub title: &'static str,
    pub url: &'static str,
    pub default: Default_,
    /// May use the scriptlets that require trust, as uBlock Origin allows its own lists.
    pub trusted: bool,
}

macro_rules! list {
    ($id:literal, $title:expr, $url:literal, $default:expr, $trusted:literal) => {
        List { id: $id, title: $title, url: $url, default: $default, trusted: $trusted }
    };
}

use Default_::{Language, Off, On};

pub const CATALOGUE: &[List] = &[
    list!("easylist", n_("EasyList (ads)"), "https://easylist.to/easylist/easylist.txt", On, false),
    list!("easyprivacy", n_("EasyPrivacy (trackers)"), "https://easylist.to/easylist/easyprivacy.txt", On, false),
    list!("ubo", n_("uBlock Origin: filters"), "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/filters.txt", On, true),
    list!("ubo-privacy", n_("uBlock Origin: privacy"), "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/privacy.txt", On, true),
    list!("ubo-quick", n_("uBlock Origin: quick fixes"), "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/quick-fixes.txt", On, true),
    list!("ubo-unbreak", n_("uBlock Origin: unbreak"), "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/unbreak.txt", On, true),
    list!("es", n_("Spanish"), "https://easylist-downloads.adblockplus.org/easylistspanish.txt", Language("es"), false),
    list!("de", n_("German"), "https://easylist.to/easylistgermany/easylistgermany.txt", Language("de"), false),
    list!("fr", n_("French"), "https://easylist-downloads.adblockplus.org/liste_fr.txt", Language("fr"), false),
    list!("it", n_("Italian"), "https://easylist-downloads.adblockplus.org/easylistitaly.txt", Language("it"), false),
    list!("pt", n_("Portuguese"), "https://easylist-downloads.adblockplus.org/easylistportuguese.txt", Language("pt"), false),
    list!("nl", n_("Dutch"), "https://easylist-downloads.adblockplus.org/easylistdutch.txt", Language("nl"), false),
    list!("cookies", n_("Cookie notices"), "https://secure.fanboy.co.nz/fanboy-cookiemonster.txt", Off, false),
    list!("annoyances", n_("Annoyances (pop-ups, newsletters)"), "https://secure.fanboy.co.nz/fanboy-annoyance.txt", Off, false),
];

impl List {
    pub fn on_by_default(&self, languages: &[String]) -> bool {
        match self.default {
            On => true,
            Off => false,
            Language(code) => languages.iter().any(|l| l.split(['_', '-', '.']).next() == Some(code)),
        }
    }
}

/// What is known of a downloaded file, to ask only for changes and only when it expires.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Meta {
    pub etag: String,
    pub last_modified: String,
    pub checked_at: u64,
    pub expires_secs: u64,
    /// It names other files: an unchanged main file then says nothing about them.
    pub includes: bool,
}

impl Meta {
    pub fn from_json(v: &Value) -> Self {
        let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Self {
            etag: text("etag"),
            last_modified: text("last_modified"),
            checked_at: v["checked_at"].as_u64().unwrap_or(0),
            expires_secs: v["expires_secs"].as_u64().unwrap_or(DEFAULT_EXPIRY_SECS),
            includes: v["includes"].as_bool() == Some(true),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({ "etag": self.etag, "last_modified": self.last_modified,
                "checked_at": self.checked_at, "expires_secs": self.expires_secs, "includes": self.includes })
    }

    pub fn expired(&self, now: u64) -> bool {
        // A mark in the future (changed clock) counts as expired.
        now < self.checked_at || now - self.checked_at >= self.expires_secs
    }
}

/// The `! Expires: 4 days` header of a list, within sane limits.
pub fn expiry_secs(text: &str) -> u64 {
    let declared = text.lines().take(40).find_map(|line| {
        let rest = line.strip_prefix('!')?.trim().strip_prefix("Expires:")?.trim();
        let mut words = rest.split_whitespace();
        let amount: u64 = words.next()?.parse().ok()?;
        let unit = if words.next().is_some_and(|w| w.starts_with("hour")) { 60 * 60 } else { 24 * 60 * 60 };
        Some(amount.saturating_mul(unit))
    });
    declared.unwrap_or(DEFAULT_EXPIRY_SECS).clamp(MIN_EXPIRY_SECS, MAX_EXPIRY_SECS)
}

/// Whether the body looks like a filter list and not, say, an error page.
pub fn looks_like_list(text: &str) -> bool {
    let start = text.trim_start_matches('\u{feff}').trim_start();
    !start.is_empty() && !start.starts_with('<') && !start.starts_with('{') && start.lines().count() > 5
}

pub enum Fetched {
    NotModified,
    New { body: String, etag: String, last_modified: String },
}

pub async fn fetch(url: &str, known: Option<&Meta>) -> Result<Fetched, String> {
    let session = soup::Session::new();
    session.set_timeout(TIMEOUT_SECS);
    session.set_user_agent(concat!("CetroBrowser/", env!("CARGO_PKG_VERSION")));
    let message = soup::Message::new("GET", url).map_err(|e| e.to_string())?;
    let request = message.request_headers().ok_or_else(|| tr("no headers"))?;
    if let Some(meta) = known {
        if !meta.etag.is_empty() {
            request.append("If-None-Match", &meta.etag);
        }
        if !meta.last_modified.is_empty() {
            request.append("If-Modified-Since", &meta.last_modified);
        }
    }
    let body = session
        .send_and_read_future(&message, glib::Priority::DEFAULT)
        .await
        .map_err(|e| e.to_string())?;
    match message.status() {
        soup::Status::NotModified => return Ok(Fetched::NotModified),
        soup::Status::Ok => {}
        status => return Err(trf("answered {status}", &[("status", &format!("{status:?}"))])),
    }
    if body.len() > MAX_BYTES {
        return Err(tr("response too large"));
    }
    let header = |name: &str| {
        message.response_headers().and_then(|h| h.one(name)).map(String::from).unwrap_or_default()
    };
    Ok(Fetched::New {
        etag: header("ETag"),
        last_modified: header("Last-Modified"),
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

/// Writes through a temporary file: a half written file is never left.
pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(tmp, path)
}

/// Downloads a whole list, replacing its `!#include` lines with the files they name (same server
/// and folder or below).
pub async fn fetch_includes(url: &str, body: String) -> Result<String, String> {
    let base = url.rsplit_once('/').map_or(url, |(base, _)| base);
    let mut out = String::new();
    let mut includes = 0;
    for line in body.lines() {
        match line.strip_prefix("!#include ").map(str::trim) {
            Some(name) if !name.contains(':') && !name.contains("..") && !name.starts_with('/') => {
                includes += 1;
                if includes > MAX_INCLUDES {
                    return Err(tr("too many included files"));
                }
                match fetch(&format!("{base}/{name}"), None).await? {
                    Fetched::New { body, .. } if looks_like_list(&body) || body.starts_with('!') => out.push_str(&body),
                    _ => return Err(trf("could not read {name}", &[("name", name)])),
                }
            }
            _ => out.push_str(line),
        }
        out.push('\n');
    }
    Ok(out)
}

/// A condition of `!#if`: names joined by `&&` and `||`, each maybe negated. Cetro is a WebKit
/// browser with uBlock-like syntax; every other name is false.
fn condition(expression: &str) -> bool {
    expression.split("||").any(|all| {
        all.split("&&").all(|name| {
            let name = name.trim().trim_matches(['(', ')']);
            let (negated, name) = match name.strip_prefix('!') {
                Some(rest) => (true, rest.trim()),
                None => (false, name),
            };
            negated != matches!(name, "env_safari" | "ext_ublock")
        })
    })
}

/// Drops the lines under conditions that do not apply here.
pub fn preprocess(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    // For each open `!#if`: whether its parent is kept and whether the current branch is.
    let mut open: Vec<(bool, bool)> = Vec::new();
    for line in text.lines() {
        let keeping = open.last().is_none_or(|(_, keep)| *keep);
        if let Some(expression) = line.strip_prefix("!#if ") {
            open.push((keeping, keeping && condition(expression)));
        } else if line.starts_with("!#else") {
            if let Some((parent, keep)) = open.last_mut() {
                *keep = *parent && !*keep;
            }
        } else if line.starts_with("!#endif") {
            open.pop();
        } else if keeping {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_comes_from_the_header_within_limits() {
        assert_eq!(expiry_secs("[Adblock]\n! Expires: 4 days (update frequency)"), 4 * 86400);
        assert_eq!(expiry_secs("! Expires: 8 hours"), 8 * 3600);
        assert_eq!(expiry_secs("! Expires: 900 days"), MAX_EXPIRY_SECS);
        assert_eq!(expiry_secs("||ads^"), DEFAULT_EXPIRY_SECS);
        let meta = Meta { checked_at: 100, expires_secs: 50, ..Meta::default() };
        assert!(!meta.expired(120) && meta.expired(150) && meta.expired(10));
    }

    #[test]
    fn error_pages_are_not_lists() {
        assert!(!looks_like_list("<!doctype html>\n\n\n\n\n\n\n"));
        assert!(!looks_like_list(""));
        assert!(looks_like_list("[Adblock Plus 2.0]\n!\n!\n!\n!\n||a^\n"));
    }

    #[test]
    fn conditions_keep_only_what_applies() {
        let text = "a\n!#if env_firefox\nb\n!#else\nc\n!#endif\n!#if !env_mobile && ext_ublock\nd\n!#endif\n\
                    !#if env_chromium\n!#if env_safari\ne\n!#else\nf\n!#endif\n!#endif\ng";
        assert_eq!(preprocess(text), "a\nc\nd\ng\n");
    }

    #[test]
    fn regional_lists_follow_the_system_language() {
        let es = CATALOGUE.iter().find(|l| l.id == "es").unwrap();
        assert!(es.on_by_default(&["es_ES.UTF-8".into()]));
        assert!(!es.on_by_default(&["en_US".into(), "C".into()]));
    }
}
