//! Find in page: one bar per tab over WebKit's `FindController`.
//!
//! WebKit reports how many matches there are but not which one is current, so the position is
//! counted here. For that to be true, every new search starts at the top of the document.

use crate::i18n::{tr, trf};
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use webkit6::prelude::*;
use webkit6::{FindOptions, LoadEvent, WebView};

/// Matches counted and highlighted at most.
const MAX_MATCHES: u32 = 1000;
/// Isolated world, so the page cannot interfere with these scripts.
const WORLD: &str = "cetro-find";

fn count_text(current: u32, total: u32) -> String {
    match total {
        0 => tr("No results"),
        t if t > MAX_MATCHES => trf("More than {n}", &[("n", &MAX_MATCHES.to_string())]),
        t => trf("{current} of {total}", &[("current", &current.to_string()), ("total", &t.to_string())]),
    }
}

/// The position after moving one match, wrapping at both ends.
fn advance(current: u32, total: u32, forward: bool) -> u32 {
    match (total, forward) {
        (0, _) => 0,
        (t, true) => current % t + 1,
        (t, false) => (current + t - 2) % t + 1,
    }
}

pub struct FindBar {
    pub root: gtk::Revealer,
    entry: gtk::SearchEntry,
    count: gtk::Label,
    case: gtk::ToggleButton,
    view: RefCell<glib::WeakRef<WebView>>,
    /// Text and case option of the search WebKit is holding.
    searched: RefCell<Option<(String, bool)>>,
    current: Cell<u32>,
    total: Cell<u32>,
    serial: Cell<u64>,
}

impl FindBar {
    pub fn new() -> Rc<Self> {
        let entry = gtk::SearchEntry::builder().placeholder_text(tr("Find in page")).width_chars(28).build();
        let count = gtk::Label::builder().css_classes(["dim-label", "numeric"]).width_chars(14).build();
        let previous = gtk::Button::from_icon_name("go-up-symbolic");
        previous.set_tooltip_text(Some(&tr("Previous (Shift+Enter)")));
        let next = gtk::Button::from_icon_name("go-down-symbolic");
        next.set_tooltip_text(Some(&tr("Next (Enter)")));
        let case = gtk::ToggleButton::with_label("Aa");
        case.set_tooltip_text(Some(&tr("Match case")));
        let close = gtk::Button::from_icon_name("window-close-symbolic");
        close.set_tooltip_text(Some(&tr("Close (Esc)")));

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        row.set_halign(gtk::Align::End);
        row.set_margin_top(4);
        row.set_margin_bottom(4);
        row.set_margin_end(6);
        for widget in [
            entry.upcast_ref::<gtk::Widget>(),
            count.upcast_ref(),
            previous.upcast_ref(),
            next.upcast_ref(),
            case.upcast_ref(),
            close.upcast_ref(),
        ] {
            row.append(widget);
        }
        let root = gtk::Revealer::builder().child(&row).build();

        let bar = Rc::new(Self {
            root,
            entry,
            count,
            case,
            view: Default::default(),
            searched: Default::default(),
            current: Cell::new(0),
            total: Cell::new(0),
            serial: Cell::new(0),
        });

        let weak = Rc::downgrade(&bar);
        let on = move |f: fn(&Rc<FindBar>)| {
            let weak = weak.clone();
            move || {
                if let Some(bar) = weak.upgrade() {
                    f(&bar);
                }
            }
        };
        let run = on(|b| b.run());
        bar.entry.connect_search_changed(move |_| run());
        let run = on(|b| b.run());
        bar.case.connect_toggled(move |_| run());
        let f = on(|b| b.step(true));
        bar.entry.connect_activate(move |_| f());
        let f = on(|b| b.step(true));
        bar.entry.connect_next_match(move |_| f());
        let f = on(|b| b.step(true));
        next.connect_clicked(move |_| f());
        let f = on(|b| b.step(false));
        bar.entry.connect_previous_match(move |_| f());
        let f = on(|b| b.step(false));
        previous.connect_clicked(move |_| f());
        let f = on(|b| b.dismiss());
        bar.entry.connect_stop_search(move |_| f());
        let f = on(|b| b.dismiss());
        close.connect_clicked(move |_| f());

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let f = on(|b| b.step(false));
        keys.connect_key_pressed(move |_, key, _, state| {
            if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) && state.contains(gdk::ModifierType::SHIFT_MASK) {
                f();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        bar.entry.add_controller(keys);
        bar
    }

    pub fn is_open(&self) -> bool {
        self.root.reveals_child()
    }

    /// Listens to a new view of the tab.
    pub fn attach(self: &Rc<Self>, wv: &WebView) {
        let Some(controller) = wv.find_controller() else { return };
        let weak = Rc::downgrade(self);
        controller.connect_counted_matches(move |_, total| {
            if let Some(bar) = weak.upgrade() {
                bar.total.set(total);
                bar.show_count();
            }
        });
        let weak = Rc::downgrade(self);
        controller.connect_failed_to_find_text(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.total.set(0);
                bar.show_count();
            }
        });
        // Matches belong to a document: leaving it closes the bar.
        let weak = Rc::downgrade(self);
        wv.connect_load_changed(move |_, event| {
            if event == LoadEvent::Started {
                if let Some(bar) = weak.upgrade() {
                    bar.close();
                }
            }
        });
    }

    /// Shows the bar, starting from the text selected in the page if there is any.
    pub fn open(self: &Rc<Self>, wv: &WebView) {
        self.view.borrow().set(Some(wv));
        let was_open = self.is_open();
        self.root.set_reveal_child(true);
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
        let (bar, wv) = (self.clone(), wv.clone());
        glib::spawn_future_local(async move {
            let selected = wv
                .evaluate_javascript_future("String(getSelection())", Some(WORLD), None)
                .await
                .map(|v| v.to_str().to_string())
                .unwrap_or_default();
            // While open, the selection is the current match, not something the person picked.
            if !was_open && !selected.trim().is_empty() && !selected.contains('\n') {
                bar.entry.set_text(selected.trim());
                bar.entry.select_region(0, -1);
            }
            bar.run();
        });
    }

    fn query(&self) -> (String, bool) {
        (self.entry.text().to_string(), self.case.is_active())
    }

    /// Starts the search over, unless WebKit is already holding this one.
    fn run(self: &Rc<Self>) {
        let query = self.query();
        if !self.is_open() || self.searched.borrow().as_ref() == Some(&query) {
            return;
        }
        let Some(wv) = self.view.borrow().upgrade() else { return };
        let Some(controller) = wv.find_controller() else { return };
        self.searched.replace(Some(query.clone()));
        self.current.set(0);
        self.total.set(0);
        self.count.set_label("");
        let serial = self.serial.get() + 1;
        self.serial.set(serial);
        controller.search_finish();
        if query.0.is_empty() {
            return;
        }
        // WebKit searches from the focused frame and from each frame's selection. The current
        // match may be selected inside a frame, so drop that first and then go back to the top.
        wv.execute_editing_command("Unselect");
        let bar = self.clone();
        glib::spawn_future_local(async move {
                let _ = wv
                .evaluate_javascript_future("window.focus(); getSelection().removeAllRanges()", Some(WORLD), None)
                .await;
            if bar.serial.get() != serial {
                return;
            }
            let (text, match_case) = query;
            let mut options = FindOptions::WRAP_AROUND;
            if !match_case {
                options |= FindOptions::CASE_INSENSITIVE;
            }
            bar.current.set(1);
            controller.count_matches(&text, options.bits(), MAX_MATCHES);
            controller.search(&text, options.bits(), MAX_MATCHES);
        });
    }

    pub fn step(self: &Rc<Self>, forward: bool) {
        // Enter can arrive before the entry has announced its new text.
        if self.searched.borrow().as_ref() != Some(&self.query()) {
            return self.run();
        }
        let Some(controller) = self.view.borrow().upgrade().and_then(|wv| wv.find_controller()) else { return };
        if !self.is_open() || self.total.get() == 0 {
            return;
        }
        if forward {
            controller.search_next();
        } else {
            controller.search_previous();
        }
        self.current.set(advance(self.current.get(), self.total.get(), forward));
        self.show_count();
    }

    fn show_count(&self) {
        let searching = self.searched.borrow().as_ref().is_some_and(|(t, _)| !t.is_empty());
        if searching {
            self.count.set_label(&count_text(self.current.get(), self.total.get()));
        }
    }

    /// Removes the highlights and hides the bar.
    pub fn close(&self) {
        if !self.is_open() {
            return;
        }
        self.root.set_reveal_child(false);
        self.serial.set(self.serial.get() + 1);
        self.searched.replace(None);
        self.count.set_label("");
        if let Some(controller) = self.view.borrow().upgrade().and_then(|wv| wv.find_controller()) {
            controller.search_finish();
        }
    }

    /// Closed by the person: the keyboard goes back to the page.
    fn dismiss(&self) {
        self.close();
        if let Some(wv) = self.view.borrow().upgrade() {
            wv.grab_focus();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_wraps_both_ways() {
        assert_eq!(advance(1, 3, true), 2);
        assert_eq!(advance(3, 3, true), 1);
        assert_eq!(advance(1, 3, false), 3);
        assert_eq!(advance(2, 3, false), 1);
        assert_eq!(advance(1, 0, true), 0);
    }

    #[test]
    fn count_is_described() {
        assert_eq!(count_text(2, 5), "2 of 5");
        assert_eq!(count_text(1, 0), "No results");
        assert_eq!(count_text(1, u32::MAX), "More than 1000");
    }
}
