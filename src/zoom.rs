//! Page zoom, remembered per site.

use gtk::glib;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The levels common browsers step through.
pub const LEVELS: [f64; 16] = [0.3, 0.5, 0.67, 0.8, 0.9, 1.0, 1.1, 1.2, 1.33, 1.5, 1.7, 2.0, 2.4, 3.0, 4.0, 5.0];
const EPSILON: f64 = 0.005;

/// The next level from `current`, which need not be one of the steps.
pub fn step(current: f64, zoom_in: bool) -> f64 {
    let next = if zoom_in {
        LEVELS.iter().find(|l| **l > current + EPSILON)
    } else {
        LEVELS.iter().rev().find(|l| **l < current - EPSILON)
    };
    next.copied().unwrap_or(current)
}

/// Whether two levels are the same one: WebKit does not give back the exact number.
pub fn same(a: f64, b: f64) -> bool {
    (a - b).abs() < EPSILON
}

/// What a level is remembered under: the host of a web page or the name of an internal page.
pub fn site(uri: &str) -> Option<String> {
    let uri = glib::Uri::parse(uri, glib::UriFlags::NONE).ok()?;
    let host = uri.host().filter(|h| !h.is_empty())?.to_ascii_lowercase();
    match uri.scheme().as_str() {
        "http" | "https" => Some(host),
        "cetro" => Some(format!("cetro:{host}")),
        _ => None,
    }
}

fn parse(text: &str) -> BTreeMap<String, f64> {
    text.lines()
        .filter_map(|line| {
            let (site, level) = line.split_once(' ')?;
            let level: f64 = level.parse().ok()?;
            (LEVELS[0]..=LEVELS[LEVELS.len() - 1]).contains(&level).then(|| (site.to_string(), level))
        })
        .collect()
}

fn serialize(levels: &BTreeMap<String, f64>) -> String {
    levels.iter().map(|(site, level)| format!("{site} {level}\n")).collect()
}

pub struct Store {
    file: PathBuf,
    levels: RefCell<BTreeMap<String, f64>>,
    /// Level of the sites without one of their own.
    default: Cell<f64>,
}

impl Store {
    pub fn load(file: PathBuf, default: f64) -> Self {
        let levels = std::fs::read_to_string(&file).map(|t| parse(&t)).unwrap_or_default();
        Self { file, levels: RefCell::new(levels), default: Cell::new(default) }
    }

    pub fn default_level(&self) -> f64 {
        self.default.get()
    }

    pub fn set_default(&self, level: f64) {
        self.default.set(level);
    }

    pub fn level(&self, site: Option<&str>) -> f64 {
        site.and_then(|s| self.levels.borrow().get(s).copied()).unwrap_or_else(|| self.default.get())
    }

    pub fn set(&self, site: &str, level: f64) {
        {
            let mut levels = self.levels.borrow_mut();
            if same(level, self.default.get()) {
                levels.remove(site);
            } else {
                levels.insert(site.to_string(), level);
            }
        }
        let text = serialize(&self.levels.borrow());
        if let Err(e) = std::fs::write(&self.file, text) {
            eprintln!("[zoom] cannot save {}: {e}", self.file.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_through_levels_and_stops_at_the_ends() {
        assert_eq!(step(1.0, true), 1.1);
        assert_eq!(step(1.0, false), 0.9);
        assert_eq!(step(1.05, true), 1.1);
        assert_eq!(step(5.0, true), 5.0);
        assert_eq!(step(0.3, false), 0.3);
    }

    #[test]
    fn sites_are_hosts_or_internal_pages() {
        assert_eq!(site("https://U@Example.org:8443/a?b").as_deref(), Some("example.org"));
        assert_eq!(site("http://[::1]/").as_deref(), Some("::1"));
        assert_eq!(site("cetro://ai/").as_deref(), Some("cetro:ai"));
        assert_eq!(site("data:text/html,x"), None);
        assert_eq!(site("file:///tmp/a"), None);
    }

    #[test]
    fn levels_survive_a_round_trip_and_junk_is_ignored() {
        let levels = parse("a.org 1.5\nbad\nb.org 99\nc.org x\n");
        assert_eq!(levels.len(), 1);
        assert_eq!(parse(&serialize(&levels)), levels);
    }
}
