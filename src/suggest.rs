//! Suggestions under the address bar.
//!
//! Nothing is preselected, so Enter always does what the typed text says. Down and Up choose,
//! Enter opens the choice, Esc closes and Shift+Delete removes it from the history.

use crate::places::{bare, Place, Places};
use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const SHOWN: usize = 8;

type Open = Box<dyn Fn(&str)>;

pub struct Suggester {
    entry: glib::WeakRef<gtk::Entry>,
    popover: gtk::Popover,
    list: gtk::ListBox,
    places: Rc<Places>,
    shown: RefCell<Vec<Place>>,
    /// Set while the program writes in the entry.
    quiet: Rc<Cell<bool>>,
    open: Open,
}

fn row(place: &Place) -> gtk::Box {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let line = |text: &str| {
        gtk::Label::builder().label(text).xalign(0.0).ellipsize(pango::EllipsizeMode::End).build()
    };
    let name = if place.title.is_empty() { bare(&place.url) } else { &place.title };
    let title = line(&if place.bookmarked { format!("★ {name}") } else { name.to_string() });
    let address = line(bare(&place.url));
    address.add_css_class("dim-label");
    address.add_css_class("caption");
    content.append(&title);
    content.append(&address);
    content
}

impl Suggester {
    /// Watches `entry`. `quiet` is raised while the program changes its text.
    pub fn attach(entry: &gtk::Entry, places: Rc<Places>, quiet: Rc<Cell<bool>>, open: impl Fn(&str) + 'static) {
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Single).build();
        let popover = gtk::Popover::builder()
            .child(&list)
            .autohide(false)
            .has_arrow(false)
            .can_focus(false)
            .position(gtk::PositionType::Bottom)
            .build();
        popover.set_parent(entry);
        {
            let popover = popover.clone();
            entry.connect_destroy(move |_| popover.unparent());
        }
        let this = Rc::new(Self {
            entry: entry.downgrade(),
            popover,
            list,
            places,
            shown: Default::default(),
            quiet,
            open: Box::new(open),
        });

        let s = this.clone();
        entry.connect_changed(move |entry| {
            let focused = entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN);
            if !s.quiet.get() && focused {
                s.update(&entry.text());
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let s = this.clone();
        keys.connect_key_pressed(move |_, key, _, state| s.key(key, state));
        entry.add_controller(keys);
        let focus = gtk::EventControllerFocus::new();
        let s = this.clone();
        focus.connect_leave(move |_| s.popover.popdown());
        entry.add_controller(focus);
        let s = Rc::downgrade(&this);
        this.list.connect_row_activated(move |_, row| {
            if let Some(s) = s.upgrade() {
                s.choose(row.index());
            }
        });
    }

    fn update(&self, text: &str) {
        let found = self.places.suggest(text, SHOWN);
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        for place in &found {
            let item = gtk::ListBoxRow::builder().child(&row(place)).focus_on_click(false).build();
            self.list.append(&item);
        }
        let empty = found.is_empty();
        self.shown.replace(found);
        match self.entry.upgrade() {
            Some(entry) if !empty => {
                self.popover.set_size_request(entry.width(), -1);
                self.popover.popup();
            }
            _ => self.popover.popdown(),
        }
    }

    fn choose(&self, index: i32) {
        let url = self.shown.borrow().get(index as usize).map(|p| p.url.clone());
        let (Some(url), Some(entry)) = (url, self.entry.upgrade()) else { return };
        self.popover.popdown();
        self.places.learn(&entry.text(), &url);
        (self.open)(&url);
    }

    fn select(&self, step: i32) {
        let count = self.shown.borrow().len() as i32;
        // One position more than rows: "nothing selected", back to the typed text.
        let current = self.list.selected_row().map_or(count, |r| r.index());
        let next = (current + step).rem_euclid(count + 1);
        match self.list.row_at_index(next) {
            Some(row) => self.list.select_row(Some(&row)),
            None => self.list.unselect_all(),
        }
    }

    fn key(&self, key: gdk::Key, state: gdk::ModifierType) -> glib::Propagation {
        if !self.popover.is_visible() {
            return glib::Propagation::Proceed;
        }
        let selected = self.list.selected_row().map(|r| r.index());
        match key {
            gdk::Key::Down | gdk::Key::KP_Down => self.select(1),
            gdk::Key::Up | gdk::Key::KP_Up => self.select(-1),
            gdk::Key::Escape => self.popover.popdown(),
            gdk::Key::Return | gdk::Key::KP_Enter => match selected {
                Some(index) => self.choose(index),
                None => {
                    self.popover.popdown();
                    return glib::Propagation::Proceed;
                }
            },
            gdk::Key::Delete if state.contains(gdk::ModifierType::SHIFT_MASK) => {
                let Some(index) = selected else { return glib::Propagation::Proceed };
                let url = self.shown.borrow().get(index as usize).map(|p| p.url.clone());
                if let (Some(url), Some(entry)) = (url, self.entry.upgrade()) {
                    self.places.forget(&url);
                    self.update(&entry.text());
                }
            }
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }
}
