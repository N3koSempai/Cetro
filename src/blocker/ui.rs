//! The shield button of the header bar and the blocker's settings window.

use crate::i18n::{tr, trf, trn};
use super::lists::CATALOGUE;
use super::{site, Blocker, PAUSE_MINUTES};
use crate::tabs::{Tab, TabManager};
use gtk::glib;
use gtk::prelude::*;
use std::cell::Cell;
use std::rc::Rc;
use webkit6::prelude::*;

const ACTIVE_ICON: &str = "security-high-symbolic";
const PAUSED_ICON: &str = "security-low-symbolic";

fn status_text(blocker: &Blocker) -> String {
    let status = blocker.status();
    let mut text = if status.updated_at == 0 {
        if status.updating { tr("Preparing the lists…") } else { tr("No lists yet") }
    } else {
        let when = glib::DateTime::from_unix_local(status.updated_at as i64)
            .and_then(|d| d.format("%x %H:%M"))
            .map(String::from)
            .unwrap_or_default();
        let mut text = format!("{} · {when}", trn("{n} rule", "{n} rules", status.rules));
        if status.updating {
            text.push_str(" · ");
            text.push_str(&tr("updating…"));
        }
        text
    };
    if let Some(error) = status.error {
        text.push('\n');
        text.push_str(&error);
    }
    text
}

/// The tab shown and the address it has.
fn current(manager: &TabManager) -> Option<(Rc<Tab>, webkit6::WebView, String)> {
    let tab = manager.active_view();
    let wv = tab.webview()?;
    let url = wv.uri().map(String::from).unwrap_or_default();
    Some((tab, wv, url))
}

pub fn button(manager: Rc<TabManager>) -> gtk::MenuButton {
    let blocker = manager.blocker.clone();
    let site_check = gtk::CheckButton::new();
    let tab_check = gtk::CheckButton::with_label(&tr("Pause on this tab"));
    let while_check = gtk::CheckButton::with_label(&trn("Pause for {n} minute", "Pause for {n} minutes", PAUSE_MINUTES as usize));
    let enabled_check = gtk::CheckButton::with_label(&tr("Blocker enabled"));
    let status = gtk::Label::builder().xalign(0.0).wrap(true).max_width_chars(34).build();
    status.add_css_class("dim-label");
    let settings = gtk::Button::with_label(&tr("Blocker settings…"));

    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.set_margin_top(8);
    content.set_margin_bottom(8);
    content.set_margin_start(8);
    content.set_margin_end(8);
    for widget in [&site_check, &tab_check, &while_check] {
        content.append(widget);
    }
    content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    content.append(&enabled_check);
    content.append(&status);
    content.append(&settings);
    let popover = gtk::Popover::new();
    popover.set_child(Some(&content));

    let button = gtk::MenuButton::builder().icon_name(ACTIVE_ICON).popover(&popover).build();
    button.set_tooltip_text(Some(&tr("Ad blocker")));

    // Set while the checks are filled in, so that doing it is not taken as the person's choice.
    let filling = Rc::new(Cell::new(false));
    let fill = {
        let (manager, blocker, filling) = (Rc::downgrade(&manager), blocker.clone(), filling.clone());
        let (site_check, tab_check, while_check, enabled_check, status) =
            (site_check.clone(), tab_check.clone(), while_check.clone(), enabled_check.clone(), status.clone());
        move || {
            let Some(manager) = manager.upgrade() else { return };
            filling.set(true);
            let page = current(&manager);
            let host = page.as_ref().and_then(|(_, _, url)| site(url));
            site_check.set_label(Some(&match &host {
                Some(host) => trf("Pause on {site}", &[("site", host)]),
                None => tr("Pause on this site"),
            }));
            site_check.set_sensitive(host.is_some() && blocker.enabled());
            site_check.set_active(host.is_some_and(|h| blocker.site_paused(&h)));
            tab_check.set_sensitive(page.is_some() && blocker.enabled());
            tab_check.set_active(page.is_some_and(|(tab, _, _)| blocker.tab_paused(tab.id)));
            while_check.set_sensitive(blocker.enabled());
            while_check.set_active(blocker.paused_for_a_while());
            enabled_check.set_active(blocker.enabled());
            status.set_text(&status_text(&blocker));
            filling.set(false);
        }
    };
    let fill = Rc::new(fill);
    {
        let fill = fill.clone();
        popover.connect_show(move |_| fill());
    }

    // Every change takes effect on the next load: the page is reloaded.
    let choose = |check: &gtk::CheckButton, apply: Box<dyn Fn(&TabManager, bool)>| {
        let (manager, filling, fill) = (Rc::downgrade(&manager), filling.clone(), fill.clone());
        check.connect_toggled(move |check| {
            if filling.get() {
                return;
            }
            let Some(manager) = manager.upgrade() else { return };
            apply(&manager, check.is_active());
            fill();
            if let Some((_, wv, _)) = current(&manager) {
                wv.reload();
            }
        });
    };
    choose(
        &site_check,
        Box::new(|m, on| {
            if let Some(host) = current(m).and_then(|(_, _, url)| site(&url)) {
                m.blocker.set_site_paused(&host, on);
            }
        }),
    );
    choose(
        &tab_check,
        Box::new(|m, on| {
            if let Some((tab, _, _)) = current(m) {
                m.blocker.set_tab_paused(tab.id, on);
            }
        }),
    );
    choose(&while_check, Box::new(|m, on| m.blocker.set_paused_for_a_while(on)));
    choose(&enabled_check, Box::new(|m, on| m.blocker.set_enabled(on)));

    {
        let (blocker, popover, button) = (blocker.clone(), popover.clone(), button.downgrade());
        settings.connect_clicked(move |_| {
            popover.popdown();
            let parent = button.upgrade().and_then(|b| b.root()).and_downcast::<gtk::Window>();
            open_settings(&blocker, parent.as_ref());
        });
    }

    // The icon tells whether the page shown is protected.
    let (manager, weak) = (Rc::downgrade(&manager), button.downgrade());
    glib::timeout_add_seconds_local(1, move || {
        let (Some(manager), Some(button)) = (manager.upgrade(), weak.upgrade()) else {
            return glib::ControlFlow::Break;
        };
        let paused = match current(&manager) {
            Some((tab, _, url)) => manager.blocker.is_paused(tab.id, &url),
            None => !manager.blocker.enabled() || manager.blocker.paused_for_a_while(),
        };
        let icon = if paused { PAUSED_ICON } else { ACTIVE_ICON };
        if button.icon_name().as_deref() != Some(icon) {
            button.set_icon_name(icon);
        }
        glib::ControlFlow::Continue
    });
    button
}

pub fn open_settings(blocker: &Rc<Blocker>, parent: Option<&gtk::Window>) {
    let window = gtk::Window::builder()
        .title(tr("Blocker"))
        .default_width(520)
        .default_height(640)
        .modal(true)
        .build();
    window.set_transient_for(parent);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.set_margin_top(16);
    content.set_margin_bottom(16);
    content.set_margin_start(16);
    content.set_margin_end(16);
    let title = |text: &str| {
        let label = gtk::Label::builder().label(text).xalign(0.0).build();
        label.add_css_class("heading");
        label
    };

    content.append(&title(&tr("Lists")));
    let checks: Vec<(&'static str, gtk::CheckButton)> = CATALOGUE
        .iter()
        .map(|list| {
            let check = gtk::CheckButton::with_label(&tr(list.title));
            check.set_active(blocker.list_enabled(list.id));
            content.append(&check);
            (list.id, check)
        })
        .collect();

    content.append(&title(&tr("Custom filters (uBlock Origin syntax, one per line)")));
    let custom = gtk::TextView::builder().monospace(true).top_margin(8).left_margin(8).build();
    custom.buffer().set_text(&blocker.custom_filters());
    let scroll = gtk::ScrolledWindow::builder().child(&custom).min_content_height(120).vexpand(true).build();
    content.append(&scroll);

    let status = gtk::Label::builder().xalign(0.0).wrap(true).build();
    status.add_css_class("dim-label");
    status.set_text(&status_text(blocker));
    content.append(&status);

    let update = gtk::Button::with_label(&tr("Update now"));
    let apply = gtk::Button::with_label(&tr("Save and apply"));
    apply.add_css_class("suggested-action");
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    buttons.append(&update);
    buttons.append(&apply);
    content.append(&buttons);

    {
        let blocker = blocker.clone();
        update.connect_clicked(move |_| blocker.update(true));
    }
    {
        let blocker = blocker.clone();
        apply.connect_clicked(move |_| {
            let chosen = checks.iter().map(|(id, check)| (*id, check.is_active())).collect();
            let buffer = custom.buffer();
            let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
            blocker.configure(chosen, &text);
        });
    }
    {
        let (blocker, status, window) = (blocker.clone(), status.clone(), window.downgrade());
        glib::timeout_add_seconds_local(1, move || {
            if window.upgrade().is_none_or(|w| !w.is_visible()) {
                return glib::ControlFlow::Break;
            }
            status.set_text(&status_text(&blocker));
            glib::ControlFlow::Continue
        });
    }

    let page = gtk::ScrolledWindow::builder().child(&content).hscrollbar_policy(gtk::PolicyType::Never).build();
    window.set_child(Some(&page));
    window.present();
}
