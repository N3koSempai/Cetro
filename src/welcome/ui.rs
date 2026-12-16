//! The presentation shown on the first run. Skipping it leads to the last step.

use super::art;
use crate::i18n::{tr, trf};
use crate::search::engine::SearchEngine;
use crate::settings::Store;
use adw::prelude::*;
use gtk::glib;
use std::cell::Cell;
use std::rc::Rc;

struct Slide {
    /// Needs Hetairos AI: skipped when the enhanced features are off.
    ai: bool,
    icon: Option<&'static str>,
    title: String,
    body: String,
    note: Option<String>,
}

fn slides() -> Vec<Slide> {
    vec![
        Slide {
            ai: true,
            icon: None,
            title: tr("Ask your local AI"),
            body: tr("Answers with cited sources, generated on your own computer by Hetairos AI."),
            note: Some(tr("Hetairos AI is installed separately; without it Cetro is a regular browser. \
                           AI searches go to Google, or to public SearXNG instances if it fails.")),
        },
        Slide {
            ai: false,
            icon: Some("security-high-symbolic"),
            title: tr("Browse without ads"),
            body: tr("A built-in blocker stops ads and trackers. You can pause it whenever a site needs it."),
            note: None,
        },
        Slide {
            ai: false,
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
    page.append(&adw::Clamp::builder().maximum_size(640).child(&list).build());
    page.append(&text(&tr("Cetro is free software, under the GPL-3.0-or-later license."), "cetro-note"));
    page
}

/// What the overview page hands back: the page and the controls the steps need to reach.
struct Overview {
    page: gtk::ScrolledWindow,
    proceed: gtk::Button,
    enhanced: gtk::Switch,
}

fn feature_list(items: &[String]) -> gtk::Box {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 10);
    list.add_css_class("cetro-features");
    for item in items {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let mark = gtk::Image::from_icon_name("object-select-symbolic");
        mark.add_css_class("cetro-welcome-icon");
        mark.set_valign(gtk::Align::Start);
        mark.set_margin_top(2);
        row.append(&mark);
        let label = gtk::Label::builder().label(item).wrap(true).xalign(0.0).hexpand(true).build();
        label.set_max_width_chars(36);
        row.append(&label);
        list.append(&row);
    }
    list
}

fn card(art: &gtk::DrawingArea, title: &str, tagline: &str, items: &[String]) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 12);
    card.add_css_class("cetro-card");
    card.set_hexpand(true);
    art.add_css_class("cetro-art");
    card.append(art);
    let heading = gtk::Label::builder().label(title).xalign(0.0).css_classes(["cetro-card-title"]).build();
    heading.set_accessible_role(gtk::AccessibleRole::Heading);
    card.append(&heading);
    card.append(&gtk::Label::builder().label(tagline).wrap(true).xalign(0.0).css_classes(["cetro-card-tagline"]).build());
    card.append(&feature_list(items));
    card
}

/// The first step: what a standard browser has, and what the enhanced one adds. The choice of
/// the switch is saved at once; the settings change it later.
fn overview(store: &Rc<Store>) -> Overview {
    let standard = card(
        &art::standard(&tr("A browser window loading a page while the blocker removes an ad")),
        &tr("Standard browser"),
        &tr("Everything you expect from a browser, ready from the first tab."),
        &[
            tr("Runs on the WebKit engine"),
            tr("Tabs, bookmarks, history and session restore"),
            tr("Built-in ad and tracker blocker"),
            tr("Reader mode and password manager"),
            tr("Downloads, find in page and zoom"),
        ],
    );

    let enhanced = card(
        &art::enhanced(&tr("A video turning into a written summary, with a voice reading aloud")),
        &tr("Enhanced browser"),
        &tr("A local AI that works for you while you browse."),
        &[
            tr("Ask questions and get answers with cited sources"),
            tr("Summarize videos from their captions, in a side panel"),
            tr("Read any page aloud"),
        ],
    );
    enhanced.add_css_class("enhanced");

    // Where the AI lives, and the switch that turns the enhanced features off.
    let needs = gtk::LinkButton::builder().uri(crate::ai::INSTALL_URL).css_classes(["cetro-needs"]).halign(gtk::Align::Start).build();
    let needs_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    needs_row.append(&gtk::Label::new(Some(&tr("Needs the Hetairos AI app"))));
    needs_row.append(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
    needs.set_child(Some(&needs_row));
    needs.set_tooltip_text(Some(crate::ai::INSTALL_URL));
    enhanced.append(&needs);

    let badges = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .max_children_per_line(3)
        .column_spacing(8)
        .row_spacing(8)
        .homogeneous(false)
        .build();
    for badge in [tr("AI Local"), tr("No tracking"), tr("Fast on a standard PC")] {
        let label = gtk::Label::builder().label(badge).css_classes(["cetro-badge"]).build();
        badges.append(&gtk::FlowBoxChild::builder().child(&label).focusable(false).build());
    }
    enhanced.append(&badges);

    enhanced.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let switch_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let caption = gtk::Label::builder().label(tr("Enable enhanced features")).xalign(0.0).hexpand(true).wrap(true).build();
    let switch = gtk::Switch::builder().active(store.get().ai_enabled).valign(gtk::Align::Center).build();
    switch.update_relation(&[gtk::accessible::Relation::LabelledBy(&[caption.upcast_ref()])]);
    switch_row.append(&caption);
    switch_row.append(&switch);
    enhanced.append(&switch_row);

    let dim = {
        let enhanced = enhanced.clone();
        move |on: bool| {
            if on {
                enhanced.remove_css_class("off");
            } else {
                enhanced.add_css_class("off");
            }
        }
    };
    dim(switch.is_active());
    {
        let store = store.clone();
        switch.connect_active_notify(move |s| {
            store.change(|p| p.ai_enabled = s.is_active());
            dim(s.is_active());
        });
    }

    let plus = gtk::Label::builder().label("+").valign(gtk::Align::Center).css_classes(["cetro-plus"]).build();
    let cards = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    cards.set_homogeneous(false);
    cards.append(&standard);
    cards.append(&plus);
    cards.append(&enhanced);

    let proceed = gtk::Button::with_label(&tr("Continue"));
    proceed.add_css_class("cetro-nav");
    proceed.add_css_class("suggested-action");
    proceed.set_halign(gtk::Align::Center);

    let page = gtk::Box::new(gtk::Orientation::Vertical, 16);
    page.set_valign(gtk::Align::Center);
    page.append(&text(&tr("What Cetro offers"), "cetro-welcome-title"));
    page.append(&text(&tr("Pick how you want to browse. You can change it later in Settings."), "cetro-welcome-body"));
    page.append(&cards);
    page.append(&proceed);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&page)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(false)
        .vexpand(true)
        .build();
    Overview { page: scroll, proceed, enhanced: switch }
}

/// The content of the window until the presentation ends, which calls `finished` once.
pub fn build(store: Rc<Store>, finished: impl Fn() + 'static) -> gtk::Widget {
    let finished = Rc::new(finished);
    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::SlideLeftRight)
        .vexpand(true)
        .build();

    // Steps in order: the overview, the slides, and last the search engine.
    let page = overview(&store);
    stack.add_named(&page.page, Some("0"));
    let (proceed, enhanced) = (page.proceed, page.enhanced);
    let mut count = 1usize;
    let mut ai_steps: Vec<usize> = Vec::new();
    for slide in slides() {
        if slide.ai {
            ai_steps.push(count);
        }
        stack.add_named(&slide_page(&slide), Some(&count.to_string()));
        count += 1;
    }
    let last = count;
    let engines = engine_page(&store);
    stack.add_named(&engines, Some(&last.to_string()));

    // Steps that need Hetairos AI are skipped while the enhanced features are off.
    let ai_on = Rc::new(Cell::new(store.get().ai_enabled));
    let skipped = {
        let (ai_on, ai_steps) = (ai_on.clone(), ai_steps.clone());
        Rc::new(move |step: usize| !ai_on.get() && ai_steps.contains(&step))
    };

    let dots = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    dots.set_halign(gtk::Align::Center);
    let marks: Rc<Vec<gtk::Box>> = Rc::new(
        (0..=last)
            .map(|i| {
                let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                dot.add_css_class("cetro-dot");
                dot.set_visible(!skipped(i));
                dots.append(&dot);
                dot
            })
            .collect(),
    );

    let button = |label: String| gtk::Button::with_label(&label);
    let back = button(tr("Back"));
    let skip = button(tr("Skip"));
    let next = button(tr("Next"));
    let start = button(tr("Start browsing"));
    for b in [&back, &skip, &next, &start] {
        b.add_css_class("cetro-nav");
    }
    next.add_css_class("suggested-action");
    start.add_css_class("suggested-action");

    let actions = gtk::CenterBox::new();
    actions.set_start_widget(Some(&skip));
    let right = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    right.append(&back);
    right.append(&next);
    right.append(&start);
    actions.set_end_widget(Some(&right));

    let column = gtk::Box::new(gtk::Orientation::Vertical, 28);
    column.set_margin_bottom(32);
    column.set_margin_start(32);
    column.set_margin_end(32);
    column.append(&stack);
    column.append(&dots);
    column.append(&actions);
    let clamp = adw::Clamp::builder().maximum_size(980).tightening_threshold(760).child(&column).build();

    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    view.set_content(Some(&clamp));
    view.add_css_class("cetro-hero");

    let step = Rc::new(Cell::new(0usize));
    let show: Rc<dyn Fn(usize)> = {
        let (stack, back, skip, next) = (stack.clone(), back.clone(), skip.clone(), next.clone());
        let (start, step) = (start.clone(), step.clone());
        let (marks, skipped, proceed) = (marks.clone(), skipped.clone(), proceed.clone());
        Rc::new(move |to: usize| {
            let to = to.min(last);
            step.set(to);
            let ending = to == last;
            // The overview has its own button to go on.
            let overview = to == 0;
            stack.set_visible_child_name(&to.to_string());
            back.set_visible(to > 0);
            skip.set_visible(!ending);
            next.set_visible(!ending && !overview);
            start.set_visible(ending);
            for (i, dot) in marks.iter().enumerate() {
                if i == to {
                    dot.add_css_class("current");
                } else {
                    dot.remove_css_class("current");
                }
            }
            let hidden = (0..=last).filter(|i| skipped(*i)).count();
            let before = (0..to).filter(|i| skipped(*i)).count();
            let slide = trf(
                "Step {step} of {total}",
                &[("step", &(to + 1 - before).to_string()), ("total", &(last + 1 - hidden).to_string())],
            );
            stack.update_property(&[gtk::accessible::Property::Label(&slide)]);
            if ending {
                start.grab_focus();
            } else if overview {
                proceed.grab_focus();
            } else {
                next.grab_focus();
            }
        })
    };
    let forward = {
        let (show, step, skipped) = (show.clone(), step.clone(), skipped.clone());
        Rc::new(move || {
            let mut to = step.get() + 1;
            while skipped(to) {
                to += 1;
            }
            show(to)
        })
    };
    {
        let (show, step, skipped) = (show.clone(), step.clone(), skipped.clone());
        back.connect_clicked(move |_| {
            let mut to = step.get().saturating_sub(1);
            while to > 0 && skipped(to) {
                to -= 1;
            }
            show(to)
        });
    }
    {
        let forward = forward.clone();
        next.connect_clicked(move |_| forward());
    }
    {
        let forward = forward.clone();
        proceed.connect_clicked(move |_| forward());
    }
    {
        // Turning the AI off takes its steps out of the way, and out of the dots.
        let (ai_on, marks, steps) = (ai_on.clone(), marks.clone(), ai_steps.clone());
        enhanced.connect_active_notify(move |s| {
            ai_on.set(s.is_active());
            for i in &steps {
                marks[*i].set_visible(s.is_active());
            }
        });
    }
    {
        let show = show.clone();
        skip.connect_clicked(move |_| show(last));
    }
    start.connect_clicked(move |button| {
        button.set_sensitive(false);
        // Replacing the content destroys this button: not from inside its own signal.
        glib::idle_add_local_once(glib::clone!(
            #[strong]
            finished,
            move || finished()
        ));
    });
    // Once the window is up, so that the focus sticks.
    glib::idle_add_local_once(move || show(0));
    view.upcast()
}
