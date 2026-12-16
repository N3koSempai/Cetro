//! The settings dialog. Every change applies and is saved at once.

use super::{FONT_SIZES, MIN_FONT_SIZES, TEXT_SCALES};
use crate::i18n::{tr, trf};
use crate::search::engine::SearchEngine;
use crate::tabs::TabManager;
use crate::zoom;
use adw::prelude::*;
use gtk::glib;
use std::rc::Rc;

const REPOSITORY: &str = "https://github.com/N3koSempai/Cetro";
const CHANNEL: &str = "https://t.me/kliasoftware";
const LICENSE: &str = "https://github.com/N3koSempai/Cetro/blob/main/LICENSE";

/// A new dialog, opening on the browser section.
pub fn dialog(manager: &Rc<TabManager>, window: &adw::ApplicationWindow) -> adw::PreferencesDialog {
    let dialog = adw::PreferencesDialog::builder().title(tr("Settings")).build();
    dialog.add(&browser_page(manager, window));
    dialog.add(&interface_page(manager, window));
    dialog.add(&about_page(manager, &dialog));
    dialog.present(Some(window));
    dialog
}

fn page(title: &str, icon: &str) -> adw::PreferencesPage {
    adw::PreferencesPage::builder().title(title).icon_name(icon).build()
}

fn group(page: &adw::PreferencesPage, title: &str) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(title).build();
    page.add(&group);
    group
}

fn switch(group: &adw::PreferencesGroup, title: &str, active: bool, changed: impl Fn(bool) + 'static) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder().title(title).active(active).build();
    row.connect_active_notify(move |row| changed(row.is_active()));
    group.add(&row);
    row
}

fn number(
    group: &adw::PreferencesGroup,
    title: &str,
    range: std::ops::RangeInclusive<u32>,
    step: u32,
    value: u32,
    changed: impl Fn(u32) + 'static,
) {
    let row = adw::SpinRow::with_range((*range.start()).into(), (*range.end()).into(), step.into());
    row.set_title(title);
    row.set_value(value.into());
    row.connect_value_notify(move |row| changed(row.value().round() as u32));
    group.add(&row);
}

/// A list of choices; `changed` receives the position of the one picked.
fn choice(
    group: &adw::PreferencesGroup,
    title: &str,
    options: &[&str],
    selected: usize,
    changed: impl Fn(usize) + 'static,
) -> adw::ComboRow {
    let row = adw::ComboRow::builder().title(title).model(&gtk::StringList::new(options)).build();
    row.set_selected(selected as u32);
    row.connect_selected_notify(move |row| changed(row.selected() as usize));
    group.add(&row);
    row
}

fn engine_choice(
    group: &adw::PreferencesGroup,
    title: &str,
    current: SearchEngine,
    changed: impl Fn(SearchEngine) + 'static,
) -> adw::ComboRow {
    let names: Vec<&str> = SearchEngine::ALL.iter().map(|e| e.name()).collect();
    let position = SearchEngine::ALL.iter().position(|e| *e == current).unwrap_or(0);
    choice(group, title, &names, position, move |i| changed(SearchEngine::ALL[i]))
}

fn browser_page(manager: &Rc<TabManager>, window: &adw::ApplicationWindow) -> adw::PreferencesPage {
    let page = page(&tr("Browser"), "web-browser-symbolic");

    let preferences = manager.settings.get();

    let enhanced = group(&page, &tr("Enhanced browsing"));
    enhanced.set_description(Some(&tr("Questions with sources, video summaries and reading aloud. They need the Hetairos AI app.")));
    let m = manager.clone();
    let ai_switch = switch(&enhanced, &tr("Use Hetairos AI"), preferences.ai_enabled, move |on| {
        m.change_settings(|p| p.ai_enabled = on)
    });

    let search = group(&page, &tr("Search"));
    let m = manager.clone();
    let bar = engine_choice(&search, &tr("Search engine"), preferences.search_engine, move |picked| {
        m.change_settings(|p| p.search_engine = picked)
    });
    bar.set_subtitle(&tr("Used by the search bar."));
    let m = manager.clone();
    let ai = engine_choice(&search, &tr("Search engine for Hetairos AI"), preferences.ai_search_engine, move |picked| {
        m.change_settings(|p| p.ai_search_engine = picked)
    });
    ai.set_subtitle(&tr("If it fails, SearXNG is used."));
    ai_switch.bind_property("active", &ai, "sensitive").sync_create().build();

    let tabs = group(&page, &tr("Tabs"));
    let m = manager.clone();
    switch(&tabs, &tr("Restore tabs on startup"), manager.restores_session(), move |on| m.set_restores_session(on));

    let privacy = group(&page, &tr("Privacy"));
    let passwords = manager.passwords.clone();
    switch(&privacy, &tr("Offer to save passwords"), passwords.offers_to_save(), move |on| {
        passwords.set_offers_to_save(on)
    });
    let blocker = adw::ActionRow::builder().title(tr("Blocker")).activatable(true).build();
    blocker.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    let (m, w) = (manager.clone(), window.downgrade());
    blocker.connect_activated(move |_| {
        crate::blocker::ui::open_settings(&m.blocker, w.upgrade().map(|w| w.upcast::<gtk::Window>()).as_ref())
    });
    privacy.add(&blocker);
    page
}

/// A choice among the installed families, the first entry being WebKit's own.
fn family(
    group: &adw::PreferencesGroup,
    title: &str,
    families: &[String],
    current: Option<String>,
    changed: impl Fn(Option<String>) + 'static,
) {
    let mut names = vec![tr("Default")];
    names.extend_from_slice(families);
    // A chosen family that is no longer installed stays listed.
    if let Some(chosen) = current.as_ref().filter(|c| !families.contains(c)) {
        names.push(chosen.clone());
    }
    let selected = current.and_then(|c| names.iter().skip(1).position(|n| *n == c)).map_or(0, |i| i + 1);
    let options: Vec<&str> = names.iter().map(String::as_str).collect();
    let picked = names.clone();
    let row = choice(group, title, &options, selected, move |i| {
        changed(picked.get(i).filter(|_| i > 0).cloned())
    });
    // Long lists are searched by typing.
    row.set_expression(Some(gtk::PropertyExpression::new(
        gtk::StringObject::static_type(),
        gtk::Expression::NONE,
        "string",
    )));
    row.set_enable_search(true);
}

fn interface_page(manager: &Rc<TabManager>, window: &adw::ApplicationWindow) -> adw::PreferencesPage {
    let page = page(&tr("Interface"), "preferences-desktop-accessibility-symbolic");
    let current = manager.settings.get();

    let mut installed: Vec<(String, bool)> = window
        .pango_context()
        .list_families()
        .iter()
        .map(|f| (f.name().to_string(), f.is_monospace()))
        .collect();
    installed.sort_by_key(|(name, _)| name.to_lowercase());
    let all: Vec<String> = installed.iter().map(|(name, _)| name.clone()).collect();
    let monospace: Vec<String> = installed.into_iter().filter(|(_, mono)| *mono).map(|(name, _)| name).collect();

    let fonts = group(&page, &tr("Fonts of web pages"));
    fonts.set_description(Some(&tr("Used where a page does not choose its own.")));
    let m = manager.clone();
    family(&fonts, &tr("Sans-serif font"), &all, current.sans, move |f| m.change_settings(|p| p.sans = f));
    let m = manager.clone();
    family(&fonts, &tr("Serif font"), &all, current.serif, move |f| m.change_settings(|p| p.serif = f));
    let m = manager.clone();
    family(&fonts, &tr("Monospace font"), &monospace, current.monospace, move |f| {
        m.change_settings(|p| p.monospace = f)
    });
    let stock = manager.settings.default_font_size();
    let m = manager.clone();
    number(&fonts, &tr("Font size"), FONT_SIZES, 1, current.font_size.unwrap_or(stock), move |size| {
        m.change_settings(|p| p.font_size = (size != stock).then_some(size))
    });
    let m = manager.clone();
    number(&fonts, &tr("Minimum font size"), MIN_FONT_SIZES, 1, current.minimum_font_size, move |size| {
        m.change_settings(|p| p.minimum_font_size = size)
    });

    let zooming = group(&page, &tr("Zoom"));
    let labels: Vec<String> = zoom::LEVELS.iter().map(|l| format!("{:.0} %", l * 100.0)).collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let selected = zoom::LEVELS.iter().position(|l| *l == current.zoom).unwrap_or(0);
    let m = manager.clone();
    let default_zoom = choice(&zooming, &tr("Default zoom"), &labels, selected, move |i| {
        if let Some(level) = zoom::LEVELS.get(i) {
            m.change_settings(|p| p.zoom = *level);
        }
    });
    default_zoom.set_subtitle(&tr("Sites you have zoomed keep their own level."));
    let m = manager.clone();
    switch(&zooming, &tr("Zoom text only"), current.zoom_text_only, move |on| {
        m.change_settings(|p| p.zoom_text_only = on)
    });

    let access = group(&page, &tr("Accessibility"));
    let m = manager.clone();
    number(&access, &tr("Interface text size (%)"), TEXT_SCALES, 10, current.text_scale, move |scale| {
        m.change_settings(|p| p.text_scale = scale)
    });
    let m = manager.clone();
    switch(&access, &tr("Reduce interface animations"), current.reduce_motion, move |on| {
        m.change_settings(|p| p.reduce_motion = on)
    });
    let m = manager.clone();
    switch(&access, &tr("Browse with a text cursor"), current.caret_browsing, move |on| {
        m.change_settings(|p| p.caret_browsing = on)
    });
    let m = manager.clone();
    switch(&access, &tr("Smooth scrolling"), current.smooth_scrolling, move |on| {
        m.change_settings(|p| p.smooth_scrolling = on)
    });
    page
}

fn about_page(manager: &Rc<TabManager>, dialog: &adw::PreferencesDialog) -> adw::PreferencesPage {
    let page = page(&tr("About"), "help-about-symbolic");
    let about = group(&page, "Cetro Browser");
    about.set_description(Some(&trf("Version {version}", &[("version", env!("CARGO_PKG_VERSION"))])));
    for (title, url) in [(tr("Source code"), REPOSITORY), (tr("Channel"), CHANNEL), (tr("License"), LICENSE)] {
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(glib::markup_escape_text(url))
            .activatable(true)
            .build();
        row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        let (m, dialog) = (manager.clone(), dialog.downgrade());
        row.connect_activated(move |_| {
            m.open_address(url);
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        });
        about.add(&row);
    }
    page
}
