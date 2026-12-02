//! Header button with overall progress and a popover listing the downloads.
//! Names and addresses come from servers: they are only ever set as plain text.

use super::{policy, Downloads, Item, State};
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

    let title = gtk::Label::builder().label("Descargas").css_classes(["heading"]).hexpand(true).xalign(0.0).build();
    let clear = gtk::Button::with_label("Limpiar lista");
    clear.set_tooltip_text(Some("No borra los archivos"));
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

    let ask = gtk::CheckButton::with_label("Preguntar siempre dónde guardar");
    ask.set_active(downloads.ask_where());

    let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
    body.append(&head);
    body.append(&scroll);
    body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    body.append(&ask);

    let popover = gtk::Popover::builder().child(&body).build();
    let button = gtk::MenuButton::builder()
        .child(&content)
        .popover(&popover)
        .tooltip_text("Descargas (Ctrl+J)")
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
        State::Running if item.path.is_none() => "Esperando confirmación".into(),
        State::Running => policy::progress_text(item.received, item.total, item.elapsed),
        State::Done if item.path.as_ref().is_some_and(|p| !p.exists()) => "El archivo ya no está".into(),
        State::Done => policy::format_size(item.received),
        State::Cancelled => "Cancelada".into(),
        State::Failed(e) => format!("Falló: {e}"),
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

/// Opens a file with its application, confirming first when it can run code.
fn open(downloads: &Rc<Downloads>, item: &Item) {
    let Some(path) = item.path.clone() else { return };
    let (parent, name, risky) = (downloads.parent(), item.name.clone(), item.is_risky());
    glib::spawn_future_local(async move {
        if risky {
            let confirm = gtk::AlertDialog::builder()
                .modal(true)
                .message(format!("¿Abrir «{name}»?"))
                .detail("Puede ejecutar código en tu equipo. Ábrelo solo si confías en su origen.")
                .buttons(["Cancelar", "Abrir"])
                .cancel_button(0)
                .default_button(0)
                .build();
            if !matches!(confirm.choose_future(parent.as_ref()).await, Ok(1)) {
                return;
            }
        }
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
        if let Err(e) = launcher.launch_future(parent.as_ref()).await {
            alert(parent, "No se pudo abrir el archivo", e.message());
        }
    });
}

fn show_in_folder(downloads: &Rc<Downloads>, item: &Item) {
    let Some(path) = item.path.clone() else { return };
    let parent = downloads.parent();
    glib::spawn_future_local(async move {
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
        if let Err(e) = launcher.open_containing_folder_future(parent.as_ref()).await {
            alert(parent, "No se pudo abrir la carpeta", e.message());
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
        match &item.state {
            State::Running => {
                let bar = gtk::ProgressBar::new();
                row.append(&bar);
                self.live.borrow_mut().insert(id, Live { detail, bar });
                action(&buttons, "Cancelar", move |_| d.cancel(id));
            }
            state => {
                if *state == State::Done && item.path.as_ref().is_some_and(|p| p.exists()) {
                    let (d1, i) = (d.clone(), item.clone());
                    action(&buttons, "Abrir", move |_| open(&d1, &i));
                    let (d1, i) = (d.clone(), item.clone());
                    action(&buttons, "Mostrar en carpeta", move |_| show_in_folder(&d1, &i));
                    let d1 = d.clone();
                    action(&buttons, "A la papelera", move |_| {
                        if let Err(e) = d1.trash(id) {
                            alert(d1.parent(), "No se pudo mover a la papelera", &e);
                        }
                    });
                } else if item.can_retry() {
                    let d1 = d.clone();
                    action(&buttons, "Volver a descargar", move |_| d1.retry(id));
                }
                action(&buttons, "Quitar", move |_| d.remove(id));
            }
        }
        row.append(&buttons);
        row
    }

    fn rebuild(self: &Rc<Self>) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.live.borrow_mut().clear();
        let items = self.downloads.items();
        if items.is_empty() {
            self.list.append(&label("No hay descargas.", &["dim-label"]));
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
