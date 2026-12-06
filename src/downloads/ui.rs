//! Header button with overall progress and a popover listing the downloads.
//! Names and addresses come from servers: they are only ever set as plain text.

use crate::i18n::{tr, trf};
use super::{integrity, policy, Downloads, Item, State};
use gtk::prelude::*;
use gtk::{gio, glib, pango};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

const REFRESH: Duration = Duration::from_millis(500);

/// Widgets of a running entry that change while it downloads.
struct Live {
    detail: gtk::Label,
    bar: gtk::ProgressBar,
}

struct View {
    downloads: Rc<Downloads>,
    list: gtk::Box,
    button_bar: gtk::ProgressBar,
    live: RefCell<HashMap<u64, Live>>,
    ticking: Cell<bool>,
}

pub fn button(downloads: Rc<Downloads>) -> gtk::MenuButton {
    let icon = gtk::Image::from_icon_name("folder-download-symbolic");
    let button_bar = gtk::ProgressBar::builder().css_classes(["osd"]).width_request(16).visible(false).build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 1);
    content.set_valign(gtk::Align::Center);
    content.append(&icon);
    content.append(&button_bar);

    let title = gtk::Label::builder().label(&tr("Downloads")).css_classes(["heading"]).hexpand(true).xalign(0.0).build();
    let clear = gtk::Button::with_label(&tr("Clear list"));
    clear.set_tooltip_text(Some(&tr("Does not delete the files")));
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    head.append(&title);
    head.append(&clear);

    let list = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(420)
        .width_request(400)
        .build();

    let ask = gtk::CheckButton::with_label(&tr("Always ask where to save"));
    ask.set_active(downloads.ask_where());

    let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
    body.append(&head);
    body.append(&scroll);
    body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    body.append(&ask);
    let origin = gtk::CheckButton::with_label(&tr("Record in each file where it was downloaded from"));
    origin.set_active(downloads.save_origin());
    let d = downloads.clone();
    origin.connect_toggled(move |c| d.set_save_origin(c.is_active()));
    body.append(&origin);

    let popover = gtk::Popover::builder().child(&body).build();
    let button = gtk::MenuButton::builder()
        .child(&content)
        .popover(&popover)
        .tooltip_text(&tr("Downloads (Ctrl+J)"))
        .build();

    let d = downloads.clone();
    clear.connect_clicked(move |_| d.clear());
    let d = downloads.clone();
    ask.connect_toggled(move |c| d.set_ask_where(c.is_active()));

    let view = Rc::new(View {
        downloads: downloads.clone(),
        list,
        button_bar,
        live: Default::default(),
        ticking: Cell::new(false),
    });
    view.rebuild();
    let queued = Rc::new(Cell::new(false));
    downloads.on_changed(move || {
        // Several changes in a row rebuild once, and never inside a click handler.
        if queued.replace(true) {
            return;
        }
        let (view, queued) = (view.clone(), queued.clone());
        glib::idle_add_local_once(move || {
            queued.set(false);
            view.rebuild();
        });
    });
    button
}

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .css_classes(classes.to_vec())
        .ellipsize(pango::EllipsizeMode::Middle)
        .max_width_chars(48)
        .build()
}

fn action(row: &gtk::Box, text: &str, f: impl Fn(&gtk::Button) + 'static) {
    let button = gtk::Button::with_label(text);
    button.connect_clicked(f);
    row.append(&button);
}

fn describe(item: &Item) -> String {
    let origin = policy::origin_label(&item.url);
    let status = match &item.state {
        State::Running if item.path.is_none() => tr("Waiting for confirmation"),
        State::Running => policy::progress_text(item.received, item.total, item.base, item.elapsed),
        State::Paused => format!("{} · {}", tr("Paused"), policy::progress_text(item.received, item.total, 0, 0.0)),
        State::Done if item.path.as_ref().is_some_and(|p| !p.exists()) => tr("The file is no longer there"),
        State::Done => policy::format_size(item.received),
        State::Cancelled => tr("Cancelled"),
        State::Failed(e) => trf("Failed: {error}", &[("error", e)]),
    };
    format!("{status} · {origin}")
}

fn alert(parent: Option<gtk::Window>, message: &str, detail: &str) {
    gtk::AlertDialog::builder()
        .modal(true)
        .message(message)
        .detail(detail)
        .build()
        .show(parent.as_ref());
}

/// Computes the file's SHA-256 on demand and compares it with the one the person pastes.
fn verification(downloads: &Rc<Downloads>, id: u64) -> gtk::Expander {
    let entry = gtk::Entry::builder().placeholder_text(tr("Paste the published SHA-256 and press Enter")).build();
    let result = gtk::Label::builder().xalign(0.0).wrap(true).selectable(true).max_width_chars(48).build();
    result.set_wrap_mode(pango::WrapMode::WordChar);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
    content.append(&entry);
    content.append(&result);
    let expander = gtk::Expander::builder().label(tr("Verify integrity")).child(&content).build();

    let (d, out, input) = (downloads.clone(), result.clone(), entry.clone());
    let check: Rc<dyn Fn()> = Rc::new(move || {
        let (d, out, pasted) = (d.clone(), out.clone(), input.text().to_string());
        out.set_css_classes(&["caption"]);
        out.set_label(&tr("Calculating…"));
        glib::spawn_future_local(async move {
            let Some(actual) = d.sha256(id).await else {
                out.set_label(&tr("Could not read the file."));
                return;
            };
            if pasted.trim().is_empty() {
                out.set_label(&format!("SHA-256: {actual}"));
            } else if integrity::parse_sha256(&pasted) == Some(actual.clone()) {
                out.set_css_classes(&["success", "caption"]);
                out.set_label(&tr("It matches."));
            } else {
                out.set_css_classes(&["error", "caption"]);
                out.set_label(&trf("It does NOT match. SHA-256 of the file: {hash}", &[("hash", &actual)]));
            }
        });
    });
    let c = check.clone();
    entry.connect_activate(move |_| c());
    expander.connect_expanded_notify(move |e| {
        if e.is_expanded() {
            check();
        }
    });
    expander
}

/// Opens a file with its application, confirming first when it can run code.
fn open(downloads: &Rc<Downloads>, item: &Item) {
    let Some(path) = item.path.clone() else { return };
    let (parent, name, risky) = (downloads.parent(), item.name.clone(), item.is_risky());
    glib::spawn_future_local(async move {
        if risky {
            let confirm = gtk::AlertDialog::builder()
                .modal(true)
                .message(trf("Open “{name}”?", &[("name", &name)]))
                .detail(tr("It can run code on your computer. Open it only if you trust where it came from."))
                .buttons([tr("Cancel"), tr("Open")])
                .cancel_button(0)
                .default_button(0)
                .build();
            if !matches!(confirm.choose_future(parent.as_ref()).await, Ok(1)) {
                return;
            }
        }
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
        if let Err(e) = launcher.launch_future(parent.as_ref()).await {
            alert(parent, &tr("Could not open the file"), e.message());
        }
    });
}

fn show_in_folder(downloads: &Rc<Downloads>, item: &Item) {
    let Some(path) = item.path.clone() else { return };
    let parent = downloads.parent();
    glib::spawn_future_local(async move {
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
        if let Err(e) = launcher.open_containing_folder_future(parent.as_ref()).await {
            alert(parent, &tr("Could not open the folder"), e.message());
        }
    });
}

impl View {
    fn row(&self, item: &Item) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
        row.append(&label(&item.name, &[]));
        let detail = label(&describe(item), &["dim-label", "caption"]);
        row.append(&detail);
        if let Some(warning) = &item.warning {
            row.append(&label(warning, &["warning", "caption"]));
        }

        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let (d, id) = (self.downloads.clone(), item.id);
        let mut verify = None;
        match &item.state {
            State::Running => {
                let bar = gtk::ProgressBar::new();
                row.append(&bar);
                self.live.borrow_mut().insert(id, Live { detail, bar });
                if item.can_pause() {
                    let d1 = d.clone();
                    action(&buttons, &tr("Pause"), move |_| d1.pause(id));
                }
                action(&buttons, &tr("Cancel"), move |_| d.cancel(id));
            }
            _ if item.can_resume() => {
                let d1 = d.clone();
                action(&buttons, &tr("Resume"), move |_| d1.resume(id));
                action(&buttons, &tr("Cancel"), move |_| d.cancel(id));
            }
            state => {
                if *state == State::Done && item.path.as_ref().is_some_and(|p| p.exists()) {
                    let (d1, i) = (d.clone(), item.clone());
                    action(&buttons, &tr("Open"), move |_| open(&d1, &i));
                    let (d1, i) = (d.clone(), item.clone());
                    action(&buttons, &tr("Show in folder"), move |_| show_in_folder(&d1, &i));
                    let d1 = d.clone();
                    verify = Some(verification(&d, id));
                    action(&buttons, &tr("Move to trash"), move |_| {
                        if let Err(e) = d1.trash(id) {
                            alert(d1.parent(), &tr("Could not move it to the trash"), &e);
                        }
                    });
                } else if item.can_retry() {
                    let d1 = d.clone();
                    action(&buttons, &tr("Download again"), move |_| d1.retry(id));
                }
                action(&buttons, &tr("Remove"), move |_| d.remove(id));
            }
        }
        row.append(&buttons);
        if let Some(verify) = verify {
            row.append(&verify);
        }
        row
    }

    fn rebuild(self: &Rc<Self>) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.live.borrow_mut().clear();
        let items = self.downloads.items();
        if items.is_empty() {
            self.list.append(&label(&tr("No downloads."), &["dim-label"]));
        }
        for item in &items {
            self.list.append(&self.row(item));
        }
        self.refresh();
        if self.downloads.running() > 0 && !self.ticking.replace(true) {
            let view = self.clone();
            glib::timeout_add_local(REFRESH, move || {
                view.refresh();
                if view.downloads.running() > 0 {
                    glib::ControlFlow::Continue
                } else {
                    view.ticking.set(false);
                    glib::ControlFlow::Break
                }
            });
        }
    }

    /// Updates the progress of running entries and of the header button.
    fn refresh(&self) {
        let (mut received, mut total, mut running, mut unknown) = (0u64, 0u64, 0, false);
        let live = self.live.borrow();
        for item in self.downloads.items().iter().filter(|i| i.state == State::Running) {
            running += 1;
            received += item.received;
            total += item.total;
            unknown |= item.total == 0;
            let Some(widgets) = live.get(&item.id) else { continue };
            widgets.detail.set_label(&describe(item));
            if item.total > 0 {
                widgets.bar.set_fraction((item.received as f64 / item.total as f64).min(1.0));
            } else if item.received > 0 {
                widgets.bar.pulse();
            }
        }
        self.button_bar.set_visible(running > 0);
        if unknown {
            self.button_bar.pulse();
        } else if total > 0 {
            self.button_bar.set_fraction((received as f64 / total as f64).min(1.0));
        }
    }
}
