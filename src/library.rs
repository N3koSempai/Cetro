//! The window where saved data is looked through and deleted. Each kind of data is a section.

use crate::i18n::{tr, trf};
use gtk::prelude::*;
use gtk::{glib, pango};
use std::rc::Rc;

#[derive(Clone)]
pub struct Item {
    pub title: String,
    pub detail: String,
    /// What the section needs to open or delete it.
    pub key: String,
}

/// Receives the items of a section, possibly later.
pub type Show = Box<dyn FnOnce(Vec<Item>)>;

pub struct Section {
    pub name: &'static str,
    pub title: String,
    /// Items matching the search text.
    pub load: Box<dyn Fn(&str, Show)>,
    pub remove: Box<dyn Fn(&str)>,
    /// Clicking an item.
    pub activate: Box<dyn Fn(&str)>,
    /// Label and action of "delete everything".
    pub clear: Option<(String, Box<dyn Fn()>)>,
}

fn label(text: &str, dim: bool) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.0).ellipsize(pango::EllipsizeMode::End).build();
    if dim {
        label.add_css_class("dim-label");
        label.add_css_class("caption");
    }
    label
}

fn refresh(section: &Rc<Section>, list: &gtk::ListBox, search: &gtk::SearchEntry) {
    let (weak, list_ref, entry) = (Rc::downgrade(section), list.downgrade(), search.downgrade());
    let filter = search.text();
    (section.load)(
        &filter,
        Box::new(move |items| {
            let (Some(section), Some(list), Some(search)) = (weak.upgrade(), list_ref.upgrade(), entry.upgrade()) else {
                return;
            };
            while let Some(child) = list.first_child() {
                list.remove(&child);
            }
            for item in items {
                let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
                text.set_hexpand(true);
                text.append(&label(&item.title, false));
                text.append(&label(&item.detail, true));
                let delete = gtk::Button::from_icon_name("user-trash-symbolic");
                delete.add_css_class("flat");
                delete.set_tooltip_text(Some(&tr("Delete")));
                line.append(&text);
                line.append(&delete);
                let row = gtk::ListBoxRow::builder().child(&line).build();
                // The key travels with the row.
                row.set_widget_name(&item.key);
                list.append(&row);
                let (section, list, search) = (Rc::downgrade(&section), list.downgrade(), search.downgrade());
                delete.connect_clicked(move |_| {
                    if let (Some(section), Some(list), Some(search)) = (section.upgrade(), list.upgrade(), search.upgrade()) {
                        (section.remove)(&item.key);
                        refresh(&section, &list, &search);
                    }
                });
            }
        }),
    );
}

fn page(window: &gtk::Window, section: Rc<Section>) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let search = gtk::SearchEntry::builder().placeholder_text(tr("Search…")).build();
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).build();
    let scroll = gtk::ScrolledWindow::builder().child(&list).vexpand(true).build();
    root.append(&search);
    root.append(&scroll);

    // The page keeps its section alive; the callbacks below only borrow it.
    let keep = section.clone();
    root.connect_destroy(move |_| {
        let _ = &keep;
    });
    {
        let (section, list) = (section.clone(), list.clone());
        search.connect_search_changed(move |search| refresh(&section, &list, search));
    }
    {
        let (section, window) = (Rc::downgrade(&section), window.downgrade());
        list.connect_row_activated(move |_, row| {
            let (Some(section), Some(window)) = (section.upgrade(), window.upgrade()) else { return };
            (section.activate)(&row.widget_name());
            window.close();
        });
    }
    if let Some((text, _)) = &section.clear {
        let button = gtk::Button::builder().label(text).halign(gtk::Align::End).build();
        button.add_css_class("destructive-action");
        root.append(&button);
        let (section, window, list, search) = (section.clone(), window.downgrade(), list.clone(), search.clone());
        let text = text.clone();
        button.connect_clicked(move |_| {
            let Some(window) = window.upgrade() else { return };
            let dialog = gtk::AlertDialog::builder()
                .modal(true)
                .message(trf("{action}?", &[("action", &text)]))
                .detail(tr("This cannot be undone."))
                .buttons([tr("Cancel"), tr("Delete")])
                .cancel_button(0)
                .default_button(0)
                .build();
            let (section, list, search) = (section.clone(), list.clone(), search.clone());
            glib::spawn_future_local(async move {
                if matches!(dialog.choose_future(Some(&window)).await, Ok(1)) {
                    if let Some((_, clear)) = &section.clear {
                        clear();
                    }
                    refresh(&section, &list, &search);
                }
            });
        });
    }
    refresh(&section, &list, &search);
    root
}

/// Opens the window on the section called `shown`.
pub fn open(parent: Option<&gtk::Window>, sections: Vec<Section>, shown: &str) {
    let window = gtk::Window::builder().title(tr("Library")).default_width(640).default_height(560).build();
    window.set_transient_for(parent);
    let stack = gtk::Stack::new();
    for section in sections {
        let (name, title) = (section.name, section.title.clone());
        stack.add_titled(&page(&window, Rc::new(section)), Some(name), &title);
    }
    stack.set_visible_child_name(shown);
    let header = gtk::HeaderBar::new();
    header.set_title_widget(Some(&gtk::StackSwitcher::builder().stack(&stack).build()));
    window.set_titlebar(Some(&header));
    stack.set_margin_top(8);
    stack.set_margin_bottom(8);
    stack.set_margin_start(8);
    stack.set_margin_end(8);
    window.set_child(Some(&stack));
    window.present();
}
