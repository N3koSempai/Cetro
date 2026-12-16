//! Settings of the settings dialog, kept in `settings.json`. Options that belong to another store
//! (session, passwords, blocker) stay there; the dialog only edits them.

pub mod ui;

use crate::search::engine::SearchEngine;
use crate::zoom;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::ops::RangeInclusive;
use std::path::PathBuf;

pub const FONT_SIZES: RangeInclusive<u32> = 9..=32;
/// The AI search starts with Google, unlike the search bar; SearXNG is its fallback.
const AI_SEARCH_ENGINE: SearchEngine = SearchEngine::Google;
/// 0 means no minimum.
pub const MIN_FONT_SIZES: RangeInclusive<u32> = 0..=32;
pub const TEXT_SCALES: RangeInclusive<u32> = 80..=200;

#[derive(Clone, Debug, PartialEq)]
pub struct Preferences {
    /// Fonts of web pages that do not choose their own; `None` keeps WebKit's.
    pub sans: Option<String>,
    pub serif: Option<String>,
    pub monospace: Option<String>,
    pub font_size: Option<u32>,
    pub minimum_font_size: u32,
    /// Level of the sites without a remembered one.
    pub zoom: f64,
    pub zoom_text_only: bool,
    pub caret_browsing: bool,
    pub smooth_scrolling: bool,
    pub reduce_motion: bool,
    /// Size of the interface text, in percent.
    pub text_scale: u32,
    /// Engine of the common search bar.
    pub search_engine: SearchEngine,
    /// Engine of the AI search; SearXNG answers when it fails.
    pub ai_search_engine: SearchEngine,
    /// The features that need Hetairos AI (questions, video summaries, read aloud). Off hides them.
    pub ai_enabled: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            sans: None,
            serif: None,
            monospace: None,
            font_size: None,
            minimum_font_size: 0,
            zoom: 1.0,
            zoom_text_only: false,
            caret_browsing: false,
            smooth_scrolling: true,
            reduce_motion: false,
            text_scale: 100,
            search_engine: SearchEngine::default(),
            ai_search_engine: AI_SEARCH_ENGINE,
            ai_enabled: true,
        }
    }
}

impl Preferences {
    /// Anything missing or out of range keeps its default.
    fn parse(text: &str) -> Self {
        let value: Value = serde_json::from_str(text).unwrap_or_default();
        let default = Self::default();
        let family = |key: &str| value[key].as_str().filter(|f| !f.is_empty()).map(str::to_string);
        let number = |key: &str, range: RangeInclusive<u32>| {
            value[key].as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| range.contains(n))
        };
        let flag = |key: &str, default: bool| value[key].as_bool().unwrap_or(default);
        Self {
            sans: family("sans"),
            serif: family("serif"),
            monospace: family("monospace"),
            font_size: number("font_size", FONT_SIZES),
            minimum_font_size: number("minimum_font_size", MIN_FONT_SIZES).unwrap_or(default.minimum_font_size),
            zoom: value["zoom"].as_f64().filter(|z| zoom::LEVELS.contains(z)).unwrap_or(default.zoom),
            zoom_text_only: flag("zoom_text_only", default.zoom_text_only),
            caret_browsing: flag("caret_browsing", default.caret_browsing),
            smooth_scrolling: flag("smooth_scrolling", default.smooth_scrolling),
            reduce_motion: flag("reduce_motion", default.reduce_motion),
            text_scale: number("text_scale", TEXT_SCALES).unwrap_or(default.text_scale),
            search_engine: value["search_engine"].as_str().and_then(SearchEngine::from_id).unwrap_or_default(),
            ai_search_engine: value["ai_search_engine"].as_str().and_then(SearchEngine::from_id).unwrap_or(default.ai_search_engine),
            ai_enabled: flag("ai_enabled", default.ai_enabled),
        }
    }

    fn serialize(&self) -> String {
        json!({
            "sans": self.sans,
            "serif": self.serif,
            "monospace": self.monospace,
            "font_size": self.font_size,
            "minimum_font_size": self.minimum_font_size,
            "zoom": self.zoom,
            "zoom_text_only": self.zoom_text_only,
            "caret_browsing": self.caret_browsing,
            "smooth_scrolling": self.smooth_scrolling,
            "reduce_motion": self.reduce_motion,
            "text_scale": self.text_scale,
            "search_engine": self.search_engine.id(),
            "ai_search_engine": self.ai_search_engine.id(),
            "ai_enabled": self.ai_enabled,
        })
        .to_string()
    }
}

pub struct Store {
    file: PathBuf,
    preferences: RefCell<Preferences>,
    /// WebKit's own values, to go back to when a choice is removed.
    stock: webkit6::Settings,
    /// Whether the desktop had animations on when Cetro started.
    desktop_animations: bool,
}

impl Store {
    pub fn load(file: PathBuf) -> Self {
        let preferences = std::fs::read_to_string(&file).map(|t| Preferences::parse(&t)).unwrap_or_default();
        Self {
            file,
            preferences: RefCell::new(preferences),
            stock: webkit6::Settings::new(),
            desktop_animations: gtk::Settings::default().is_none_or(|s| s.is_gtk_enable_animations()),
        }
    }

    pub fn get(&self) -> Preferences {
        self.preferences.borrow().clone()
    }

    pub fn default_font_size(&self) -> u32 {
        self.stock.default_font_size()
    }

    pub fn change(&self, change: impl FnOnce(&mut Preferences)) {
        change(&mut self.preferences.borrow_mut());
        if let Some(dir) = self.file.parent() {
            // The first run saves before anything else created the folder.
            let _ = std::fs::create_dir_all(dir);
        }
        let temporary = self.file.with_extension("tmp");
        let text = self.preferences.borrow().serialize();
        let written = std::fs::write(&temporary, text).and_then(|()| std::fs::rename(&temporary, &self.file));
        if let Err(e) = written {
            eprintln!("[settings] cannot save {}: {e}", self.file.display());
        }
    }

    /// Applies what concerns web pages. The views share `web`, so open tabs change too.
    pub fn apply_web(&self, web: &webkit6::Settings) {
        let p = self.preferences.borrow();
        let stock = &self.stock;
        let family = |chosen: &Option<String>, stock: Option<gtk::glib::GString>| {
            chosen.clone().or_else(|| stock.map(Into::into)).unwrap_or_default()
        };
        let sans = family(&p.sans, stock.sans_serif_font_family());
        web.set_sans_serif_font_family(&sans);
        // What pages that name no font at all get.
        web.set_default_font_family(&family(&p.sans, stock.default_font_family()));
        web.set_serif_font_family(&family(&p.serif, stock.serif_font_family()));
        web.set_monospace_font_family(&family(&p.monospace, stock.monospace_font_family()));
        web.set_default_font_size(p.font_size.unwrap_or_else(|| stock.default_font_size()));
        web.set_minimum_font_size(p.minimum_font_size);
        web.set_zoom_text_only(p.zoom_text_only);
        web.set_enable_caret_browsing(p.caret_browsing);
        web.set_enable_smooth_scrolling(p.smooth_scrolling);
    }

    /// Applies what concerns Cetro's own windows.
    pub fn apply_interface(&self) {
        let p = self.preferences.borrow();
        crate::theme::set_text_scale(p.text_scale);
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(self.desktop_animations && !p.reduce_motion);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_survive_a_round_trip_and_junk_is_ignored() {
        let preferences = Preferences {
            sans: Some("Cantarell".into()),
            font_size: Some(20),
            zoom: 1.2,
            smooth_scrolling: false,
            text_scale: 130,
            search_engine: SearchEngine::Ecosia,
            ai_search_engine: SearchEngine::DuckDuckGo,
            ai_enabled: false,
            ..Preferences::default()
        };
        assert_eq!(Preferences::parse(&preferences.serialize()), preferences);
        assert_eq!(Preferences::parse("not json"), Preferences::default());
        let junk = r#"{"sans":"","font_size":500,"zoom":7.5,"text_scale":-1,"caret_browsing":"yes","search_engine":"bing"}"#;
        assert_eq!(Preferences::parse(junk), Preferences::default());
    }
}
