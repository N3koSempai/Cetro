mod selftest;
mod tabs;
mod url;

use adw::prelude::*;
use gtk::{gio, glib};
use std::rc::Rc;
use tabs::TabManager;

const APP_ID: &str = "dev.cetro.Browser";

fn build_ui(app: &adw::Application, start: Option<String>) {
    let tab_view = adw::TabView::new();
    let tab_bar = adw::TabBar::builder().view(&tab_view).autohide(false).build();

    let new_tab_btn = gtk::Button::from_icon_name("tab-new-symbolic");
    new_tab_btn.set_tooltip_text(Some("Nueva pestaña (Ctrl+T)"));
    new_tab_btn.set_action_name(Some("win.new-tab"));
    let header = adw::HeaderBar::new();
    header.pack_start(&new_tab_btn);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.add_top_bar(&tab_bar);
    toolbar.set_content(Some(&tab_view));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Cetro Browser")
        .default_width(1200)
        .default_height(800)
        .content(&toolbar)
        .build();

    let mgr: Rc<TabManager> = TabManager::new(tab_view.clone());

    // Cerrar la ventana al cerrar la última pestaña.
    {
        let w = window.clone();
        tab_view.connect_notify_local(Some("n-pages"), move |tv, _| {
            if tv.n_pages() == 0 {
                w.close();
            }
        });
    }

    // Acciones y atajos
    let add = |name: &str, f: Box<dyn Fn()>| {
        let a = gio::SimpleAction::new(name, None);
        a.connect_activate(move |_, _| f());
        window.add_action(&a);
    };
    {
        let m = mgr.clone();
        add(
            "new-tab",
            Box::new(move || {
                m.open(None, true).ai_entry.grab_focus();
            }),
        );
    }
    {
        let m = mgr.clone();
        add("close-tab", Box::new(move || m.close_current()));
    }
    {
        let m = mgr.clone();
        add(
            "focus-url",
            Box::new(move || {
                if let Some(t) = m.current_tab() {
                    t.url_entry.grab_focus();
                    t.url_entry.select_region(0, -1);
                }
            }),
        );
    }
    {
        let m = mgr.clone();
        add(
            "focus-ai",
            Box::new(move || {
                if let Some(t) = m.current_tab() {
                    t.ai_entry.grab_focus();
                }
            }),
        );
    }
    app.set_accels_for_action("win.new-tab", &["<Control>t"]);
    app.set_accels_for_action("win.close-tab", &["<Control>w"]);
    app.set_accels_for_action("win.focus-url", &["<Control>l"]);
    app.set_accels_for_action("win.focus-ai", &["<Control>k"]);

    // Pestaña inicial
    match start {
        Some(u) => {
            mgr.open(Some(&u), true);
        }
        None => {
            mgr.open(None, true).ai_entry.grab_focus();
        }
    }

    window.present();

    if std::env::var_os("CETRO_SELFTEST").is_some() {
        selftest::run(mgr);
    }
}

fn main() -> glib::ExitCode {
    // URL inicial: primer argumento que no sea una opción
    let start = std::env::args()
        .skip(1)
        .find(|a| !a.starts_with('-'))
        .map(|a| url::normalize_url(&a));

    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(move |app| build_ui(app, start.clone()));
    app.run_with_args::<&str>(&[])
}
