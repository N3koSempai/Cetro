//! The pages shown before the browser. Skipping the presentation leads to the license.

use super::{markup, Pending, LICENSE};
use crate::i18n::{tr, trf};
use crate::search::engine::SearchEngine;
use crate::settings::Store;
use adw::prelude::*;
use gtk::{gdk, glib};
use std::cell::Cell;
use std::rc::Rc;

struct Slide {
    icon: Option<&'static str>,
    title: String,
    body: String,
    note: Option<String>,
}

fn slides() -> Vec<Slide> {
    vec![
        Slide {
            icon: None,
            title: tr("Ask your local AI"),
            body: tr("Answers with cited sources, generated on your own computer by Hetairos AI."),
            note: Some(tr("Hetairos AI is installed separately; without it Cetro is a regular browser. \
                           AI searches go to Google, or to public SearXNG instances if it fails.")),
        },
        Slide {
            icon: Some("security-high-symbolic"),
            title: tr("Browse without ads"),
            body: tr("A built-in blocker stops ads and trackers. You can pause it whenever a site needs it."),
            note: None,
        },
        Slide {
            icon: Some("format-justify-left-symbolic"),
            title: tr("Read in peace, use less memory"),
            body: tr("Reader mode keeps only the text of a page, and idle tabs sleep to save memory."),
            note: None,
        },
    ]
}

fn text(content: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(content).wrap(true).justify(gtk::Justification::Center).build();
    label.set_max_width_chars(44);
    label.add_css_class(class);
    label
}

fn slide_page(slide: &Slide) -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 20);
    page.set_valign(gtk::Align::Center);
    page.set_vexpand(true);
    match slide.icon {
        Some(name) => {
            let icon = gtk::Image::from_icon_name(name);
            icon.set_pixel_size(128);
            icon.add_css_class("cetro-welcome-icon");
            page.append(&icon);
        }
        None => page.append(&crate::theme::mark(144)),
    }
    page.append(&text(&slide.title, "cetro-welcome-title"));
    page.append(&text(&slide.body, "cetro-welcome-body"));
    if let Some(note) = &slide.note {
        page.append(&text(note, "cetro-note"));
    }
    page
}

/// Which engine the search bar uses. The choice is saved at once; the settings change it later.
fn engine_page(store: &Rc<Store>) -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 20);
    page.set_valign(gtk::Align::Center);
    page.set_vexpand(true);
    page.append(&text(&tr("Choose your search engine"), "cetro-welcome-title"));
    page.append(&text(&tr("It answers what you type in the search bar. You can change it in Settings."), "cetro-welcome-body"));

    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).build();
    list.add_css_class("boxed-list");
    let chosen = store.get().search_engine;
    let mut first: Option<gtk::CheckButton> = None;
    for engine in SearchEngine::ALL {
        let radio = gtk::CheckButton::new();
        match &first {
            Some(group) => radio.set_group(Some(group)),
            None => first = Some(radio.clone()),
        }
        radio.set_active(engine == chosen);
        let store = store.clone();
        radio.connect_toggled(move |r| {
            if r.is_active() {
                store.change(|p| p.search_engine = engine);
            }
        });
        let row = adw::ActionRow::builder().title(engine.name()).subtitle(tr(engine.note())).activatable_widget(&radio).build();
        row.add_prefix(&radio);
        list.append(&row);
    }
    page.append(&list);
    page
}

/// The license, and the view that scrolls it.
fn license_page() -> (gtk::Box, gtk::ScrolledWindow) {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    page.set_margin_top(8);
    page.set_valign(gtk::Align::Center);
    page.set_vexpand(true);
    page.append(&text(&tr("License"), "cetro-welcome-title"));
    page.append(&text(&tr("Cetro is source-available software. Take a look before you start."), "cetro-welcome-body"));

    let license = gtk::Label::builder().use_markup(true).label(markup(LICENSE)).wrap(true).xalign(0.0).build();
    license.set_max_width_chars(64);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&license)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_height(220)
        .max_content_height(340)
        .propagate_natural_height(true)
        .focusable(true)
        .overlay_scrolling(false)
        .build();
    scroll.add_css_class("cetro-license");
    scroll_with_keys(&scroll);
    page.append(&scroll);
    (page, scroll)
}

/// Reading the whole text must not need a pointer.
fn scroll_with_keys(scroll: &gtk::ScrolledWindow) {
    let keys = gtk::EventControllerKey::new();
    let view = scroll.downgrade();
    keys.connect_key_pressed(move |_, key, _, _| {
        let Some(view) = view.upgrade() else { return glib::Propagation::Proceed };
        let a = view.vadjustment();
        let to = match key {
            gdk::Key::Up => a.value() - a.step_increment(),
            gdk::Key::Down => a.value() + a.step_increment(),
            gdk::Key::Page_Up => a.value() - a.page_increment(),
            gdk::Key::Page_Down | gdk::Key::space => a.value() + a.page_increment(),
            gdk::Key::Home => a.lower(),
            gdk::Key::End => a.upper(),
            _ => return glib::Propagation::Proceed,
        };
        a.set_value(to);
        glib::Propagation::Stop
    });
    scroll.add_controller(keys);
}

/// The content of the window until the license is accepted, which calls `accepted` once.
pub fn build(window: &adw::ApplicationWindow, pending: Pending, store: Rc<Store>, accepted: impl Fn() + 'static) -> gtk::Widget {
    let accepted = Rc::new(accepted);
    let slides = match pending {
        Pending::Presentation => slides(),
        Pending::License => Vec::new(),
    };
    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::SlideLeftRight)
        .vexpand(true)
        .build();
    for (i, slide) in slides.iter().enumerate() {
        stack.add_named(&slide_page(slide), Some(&i.to_string()));
    }
    // The engine is asked once, with the presentation; a changed license does not ask it again.
    let last = if pending == Pending::Presentation {
        stack.add_named(&engine_page(&store), Some(&slides.len().to_string()));
        slides.len() + 1
    } else {
        slides.len()
    };
    let (license, scroll) = license_page();
    stack.add_named(&license, Some(&last.to_string()));

    let dots = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    dots.set_halign(gtk::Align::Center);
    dots.set_visible(last > 0);
    let marks: Vec<gtk::Box> = (0..=last)
        .map(|_| {
            let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            dot.add_css_class("cetro-dot");
            dots.append(&dot);
            dot
        })
        .collect();

    let button = |label: String| gtk::Button::with_label(&label);
    let back = button(tr("Back"));
    let skip = button(tr("Skip"));
    let next = button(tr("Next"));
    let quit = button(tr("Quit"));
    let accept = button(tr("Accept and start"));
    for b in [&back, &skip, &next, &quit, &accept] {
        b.add_css_class("cetro-nav");
    }
    next.add_css_class("suggested-action");
    accept.add_css_class("suggested-action");

    let actions = gtk::CenterBox::new();
    let left = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    left.append(&skip);
    left.append(&quit);
    let right = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    right.append(&back);
    right.append(&next);
    right.append(&accept);
    actions.set_start_widget(Some(&left));
    actions.set_end_widget(Some(&right));

    let column = gtk::Box::new(gtk::Orientation::Vertical, 28);
    column.set_margin_bottom(32);
    column.set_margin_start(32);
    column.set_margin_end(32);
    column.append(&stack);
    column.append(&dots);
    column.append(&actions);
    let clamp = adw::Clamp::builder().maximum_size(760).child(&column).build();

    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    view.set_content(Some(&clamp));
    view.add_css_class("cetro-hero");

    let step = Rc::new(Cell::new(0usize));
    let show: Rc<dyn Fn(usize)> = {
        let (stack, back, skip, next) = (stack.clone(), back.clone(), skip.clone(), next.clone());
        let (quit, accept, scroll, step) = (quit.clone(), accept.clone(), scroll.clone(), step.clone());
        Rc::new(move |to: usize| {
            let to = to.min(last);
            step.set(to);
            let reading = to == last;
            stack.set_visible_child_name(&to.to_string());
            back.set_visible(to > 0);
            skip.set_visible(!reading);
            next.set_visible(!reading);
            quit.set_visible(reading);
            accept.set_visible(reading);
            for (i, dot) in marks.iter().enumerate() {
                if i == to {
                    dot.add_css_class("current");
                } else {
                    dot.remove_css_class("current");
                }
            }
            let slide = trf(
                "Step {step} of {total}",
                &[("step", &(to + 1).to_string()), ("total", &(last + 1).to_string())],
            );
            stack.update_property(&[gtk::accessible::Property::Label(&slide)]);
            if reading {
                scroll.grab_focus();
            } else {
                next.grab_focus();
            }
        })
    };
    {
        let (show, step) = (show.clone(), step.clone());
        back.connect_clicked(move |_| show(step.get().saturating_sub(1)));
    }
    {
        let (show, step) = (show.clone(), step.clone());
        next.connect_clicked(move |_| show(step.get() + 1));
    }
    {
        let show = show.clone();
        skip.connect_clicked(move |_| show(last));
    }
    {
        let window = window.downgrade();
        quit.connect_clicked(move |_| {
            if let Some(window) = window.upgrade() {
                window.close();
            }
        });
    }
    accept.connect_clicked(move |button| {
        button.set_sensitive(false);
        // Replacing the content destroys this button: not from inside its own signal.
        glib::idle_add_local_once(glib::clone!(
            #[strong]
            accepted,
            move || accepted()
        ));
    });
    // Once the window is up, so that the focus sticks.
    glib::idle_add_local_once(move || show(0));
    view.upcast()
}
