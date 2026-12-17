mod ai;
mod ask;
mod blocker;
mod downloads;
mod errors;
mod find;
mod i18n;
mod library;
mod passwords;
mod permissions;
mod places;
mod reader;
mod search;
mod selftest;
mod session;
mod settings;
mod sidebar;
mod speech;
mod suggest;
mod tabs;
mod theme;
mod url;
mod welcome;
mod zoom;

use crate::i18n::{tr, trf};
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::rc::Rc;
use tabs::TabManager;
use webkit6::prelude::*;

const APP_ID: &str = "io.github.N3koSempai.Cetro";

/// The window and what it holds: the welcome pages first, the browser once they are accepted.
struct Instance {
    window: glib::WeakRef<adw::ApplicationWindow>,
    manager: RefCell<Option<Rc<TabManager>>>,
    /// Addresses asked for while the browser did not exist yet.
    waiting: RefCell<Vec<String>>,
}

impl Instance {
    fn open(&self, address: String) {
        match self.manager.borrow().as_ref() {
            Some(mgr) => {
                let tab = mgr.open(None, true);
                mgr.submit_url(&tab, &address);
            }
            None => self.waiting.borrow_mut().push(address),
        }
    }
}

fn build_window(app: &adw::Application) -> adw::ApplicationWindow {
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Cetro Browser")
        .default_width(1200)
        .default_height(800)
        .build();
    // A print dialog still open waits in a main loop of its own, which quit() does not end: the
    // process would stay alive without a window. The session is already saved by then.
    let app = app.clone();
    window.connect_unrealize(move |_| {
        app.quit();
        // Never reached when quitting works.
        glib::timeout_add_seconds_local_once(2, || std::process::exit(0));
    });
    window
}

/// Nothing of the browser exists until the first-run presentation ends: no page loads, no session
/// comes back and no list is downloaded.
fn start(app: &adw::Application, address: Option<String>) -> Rc<Instance> {
    let window = build_window(app);
    let instance = Rc::new(Instance {
        window: window.downgrade(),
        manager: Default::default(),
        waiting: RefCell::new(address.into_iter().collect()),
    });
    let browse = {
        let (app, instance) = (app.clone(), instance.clone());
        move || {
            let Some(window) = instance.window.upgrade() else { return };
            let addresses = instance.waiting.take();
            let manager = build_browser(&app, &window, addresses);
            instance.manager.replace(Some(manager));
        }
    };
    let data_dir = tabs::data_dir();
    match welcome::pending(&data_dir) {
        true => {
            // The saved text size applies here too.
            let store = Rc::new(settings::Store::load(data_dir.join("settings.json")));
            store.apply_interface();
            let finished = move || {
                welcome::finish(&data_dir);
                browse();
            };
            window.set_content(Some(&welcome::ui::build(store, finished)));
            window.present();
        }
        false => {
            browse();
            window.present();
        }
    }
    instance
}

/// Puts the browser in the window, with `addresses` open.
fn build_browser(app: &adw::Application, window: &adw::ApplicationWindow, addresses: Vec<String>) -> Rc<TabManager> {
    let window = window.clone();
    let tab_view = adw::TabView::new();
    let split = adw::OverlaySplitView::builder()
        .sidebar(&sidebar::build(&tab_view))
        .sidebar_width_fraction(0.2)
        .min_sidebar_width(220.0)
        .max_sidebar_width(300.0)
        .show_sidebar(true)
        .build();
    let toggle = gtk::ToggleButton::builder()
        .icon_name("sidebar-show-symbolic")
        .tooltip_text(tr("Show or hide the tabs (F9)"))
        .active(true)
        .build();
    toggle.add_css_class("flat");
    split.bind_property("show-sidebar", &toggle, "active").bidirectional().sync_create().build();
    let header = adw::HeaderBar::builder().show_title(false).show_start_title_buttons(false).css_classes(["cetro-chrome"]).build();
    header.pack_start(&toggle);

    let mgr: Rc<TabManager> = TabManager::new(tab_view.clone());
    let downloads_btn = downloads::ui::button(mgr.downloads.clone());
    let menu = gio::Menu::new();
    menu.append(Some(&tr("Bookmarks")), Some("win.bookmarks"));
    menu.append(Some(&tr("History")), Some("win.history"));
    menu.append(Some(&tr("Reopen closed tab")), Some("win.reopen-tab"));
    menu.append(Some(&tr("Passwords")), Some("win.passwords"));
    menu.append(Some(&tr("Forget this site's permissions")), Some("win.forget-permissions"));
    menu.append(Some(&tr("Settings")), Some("win.settings"));
    let menu_btn = gtk::MenuButton::builder().icon_name("open-menu-symbolic").menu_model(&menu).primary(true).build();
    menu_btn.set_tooltip_text(Some(&tr("Menu")));
    header.pack_end(&menu_btn);
    header.pack_end(&downloads_btn);
    header.pack_end(&blocker::ui::button(mgr.clone()));

    // Sin pestañas se muestra el hero; con pestañas, la vista de pestañas y su barra.
    let stack = gtk::Stack::new();
    stack.add_named(&mgr.home().root, Some("home"));
    stack.add_named(&tab_view, Some("tabs"));

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.add_top_bar(&mgr.passwords.bar);
    toolbar.set_content(Some(&stack));
    split.set_content(Some(&toolbar));
    // On a narrow window the rail floats over the page instead of taking its width.
    let narrow = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 720sp").expect("valid condition"));
    narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
    window.add_breakpoint(narrow);

    window.set_content(Some(&split));
    mgr.downloads.set_parent(&window);
    // Before the confirmation below, which can stop the signal.
    {
        let m = mgr.clone();
        window.connect_close_request(move |_| {
            m.close_session();
            glib::Propagation::Proceed
        });
    }
    confirm_close_while_downloading(&window, mgr.downloads.clone());

    {
        let (stack, m) = (stack.clone(), Rc::downgrade(&mgr));
        tab_view.connect_notify_local(Some("n-pages"), move |tv, _| {
            let empty = tv.n_pages() == 0;
            stack.set_visible_child_name(if empty { "home" } else { "tabs" });
            if empty {
                if let Some(m) = m.upgrade() {
                    m.home().focus_input();
                }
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
                // Sin pestañas, el hero ya es la pestaña nueva.
                if m.tab_count() == 0 {
                    m.home().focus_input();
                } else {
                    m.open(None, true).focus_input();
                }
            }),
        );
    }
    {
        let (m, w) = (mgr.clone(), window.clone());
        // En el hero sin pestañas, Ctrl+W cierra la ventana.
        add(
            "close-tab",
            Box::new(move || {
                if m.tab_count() == 0 {
                    w.close();
                } else {
                    m.close_current();
                }
            }),
        );
    }
    {
        let m = mgr.clone();
        add(
            "focus-url",
            Box::new(move || {
                let t = m.active_view();
                t.url_entry.grab_focus();
                t.url_entry.select_region(0, -1);
            }),
        );
    }
    {
        let m = mgr.clone();
        add(
            "focus-ai",
            Box::new(move || {
                m.active_view().focus_input();
            }),
        );
    }
    {
        let split = split.clone();
        add("sidebar", Box::new(move || split.set_show_sidebar(!split.shows_sidebar())));
    }
    app.set_accels_for_action("win.sidebar", &["F9"]);
    {
        let button = downloads_btn.clone();
        add("downloads", Box::new(move || button.popup()));
    }
    {
        let m = mgr.clone();
        add("find", Box::new(move || m.open_find()));
    }
    for (name, forward) in [("find-next", true), ("find-previous", false)] {
        let m = mgr.clone();
        add(name, Box::new(move || m.find_step(forward)));
    }
    for (name, zoom_in) in [("zoom-in", Some(true)), ("zoom-out", Some(false)), ("zoom-reset", None)] {
        let m = mgr.clone();
        add(name, Box::new(move || m.zoom(zoom_in)));
    }
    let navigation: [(&str, fn(&webkit6::WebView), &[&str]); 4] = [
        ("back", |wv| wv.go_back(), &["<Alt>Left", "<Alt>KP_Left", "Back"]),
        ("forward", |wv| wv.go_forward(), &["<Alt>Right", "<Alt>KP_Right", "Forward"]),
        ("reload", |wv| wv.reload(), &["<Control>r", "F5", "Refresh"]),
        ("reload-hard", |wv| wv.reload_bypass_cache(), &["<Control><Shift>r", "<Control>F5", "<Shift>F5"]),
    ];
    for (name, action, keys) in navigation {
        let m = mgr.clone();
        add(name, Box::new(move || m.navigate(action)));
        app.set_accels_for_action(&format!("win.{name}"), keys);
    }
    {
        let m = mgr.clone();
        add("forget-permissions", Box::new(move || m.forget_site_permissions()));
    }
    {
        let (m, w) = (mgr.clone(), window.clone());
        add("history", Box::new(move || m.open_library(w.upcast_ref(), "history")));
    }
    app.set_accels_for_action("win.history", &["<Control>h"]);
    {
        let (m, w) = (mgr.clone(), window.clone());
        add("bookmarks", Box::new(move || m.open_library(w.upcast_ref(), "bookmarks")));
    }
    app.set_accels_for_action("win.bookmarks", &["<Control><Shift>o"]);
    {
        let m = mgr.clone();
        add("bookmark", Box::new(move || m.bookmark_current()));
    }
    app.set_accels_for_action("win.bookmark", &["<Control>d"]);
    {
        let (m, w) = (mgr.clone(), window.clone());
        add("passwords", Box::new(move || m.open_library(w.upcast_ref(), "passwords")));
    }
    {
        let (m, w) = (mgr.clone(), window.clone());
        // One at a time: the shortcut must not stack dialogs.
        let shown: RefCell<glib::WeakRef<adw::PreferencesDialog>> = Default::default();
        add(
            "settings",
            Box::new(move || {
                if shown.borrow().upgrade().is_none_or(|d| d.root().is_none()) {
                    shown.replace(settings::ui::dialog(&m, &w).downgrade());
                }
            }),
        );
    }
    app.set_accels_for_action("win.settings", &["<Control>comma"]);
    app.set_accels_for_action("win.find", &["<Control>f"]);
    app.set_accels_for_action("win.find-next", &["<Control>g", "F3"]);
    app.set_accels_for_action("win.find-previous", &["<Control><Shift>g", "<Shift>F3"]);
    app.set_accels_for_action("win.zoom-in", &["<Control>plus", "<Control>equal", "<Control>KP_Add"]);
    app.set_accels_for_action("win.zoom-out", &["<Control>minus", "<Control>KP_Subtract"]);
    app.set_accels_for_action("win.zoom-reset", &["<Control>0", "<Control>KP_0"]);
    app.set_accels_for_action("win.reopen-tab", &["<Control><Shift>t"]);
    app.set_accels_for_action("win.downloads", &["<Control>j"]);
    app.set_accels_for_action("win.new-tab", &["<Control>t"]);
    app.set_accels_for_action("win.close-tab", &["<Control>w"]);
    app.set_accels_for_action("win.focus-url", &["<Control>l"]);
    app.set_accels_for_action("win.focus-ai", &["<Control>k"]);

    // Diagnostic runs leave the saved session alone.
    let restored = !is_diagnostic() && mgr.start_session(tabs::data_dir().join("session"));
    mgr.session_actions(&window);
    mgr.settings.apply_interface();

    // Pestaña inicial
    let mut addresses = addresses.into_iter();
    match addresses.next() {
        Some(text) if restored => {
            let tab = mgr.open(None, true);
            mgr.submit_url(&tab, &text);
        }
        Some(text) => {
            let home = mgr.home().clone();
            mgr.submit_url(&home, &text);
        }
        None if restored => {}
        None => {
            mgr.home().focus_input();
        }
    }
    for text in addresses {
        let tab = mgr.open(None, true);
        mgr.submit_url(&tab, &text);
    }

    // Diagnóstico: `CETRO_ASK=<pregunta>` la envía a la IA, escribe las etapas en stderr y sale.
    if let Ok(query) = std::env::var("CETRO_ASK") {
        let home = mgr.home().clone();
        mgr.submit_ai(&home, &query);
    }

    // Diagnostic: `CETRO_VIDEO=<address>` opens a video, summarizes it from its captions and exits.
    if let Ok(address) = std::env::var("CETRO_VIDEO") {
        mgr.diagnose_video(&address);
    }

    if std::env::var_os("CETRO_SELFTEST").is_some() {
        selftest::run(mgr.clone());
    }
    mgr
}

/// Closing the window ends the process and with it any running download: ask first.
fn confirm_close_while_downloading(window: &adw::ApplicationWindow, downloads: Rc<downloads::Downloads>) {
    window.connect_close_request(move |window| {
        // Resumable downloads are kept paused for the next start.
        let running = downloads.unresumable();
        if running == 0 {
            return glib::Propagation::Proceed;
        }
        let dialog = gtk::AlertDialog::builder()
            .modal(true)
            .message(tr("Quit and cancel the downloads?"))
            .detail(trf("Downloads in progress: {n}.", &[("n", &running.to_string())]))
            .buttons([tr("Keep downloading"), tr("Quit")])
            .cancel_button(0)
            .default_button(0)
            .build();
        let (window, downloads) = (window.clone(), downloads.clone());
        glib::spawn_future_local(async move {
            if matches!(dialog.choose_future(Some(&window)).await, Ok(1)) {
                downloads.cancel_all();
                window.destroy();
            }
        });
        glib::Propagation::Stop
    });
}

/// Modes that run once and depend on their environment.
fn is_diagnostic() -> bool {
    ["CETRO_ASK", "CETRO_VIDEO", "CETRO_SELFTEST"].iter().any(|v| std::env::var_os(v).is_some())
}

fn main() -> glib::ExitCode {
    i18n::init();
    // One process owns the profile: later launches hand their address to it. The diagnostic modes
    // keep their own process, since they depend on its environment.
    let mut flags = gio::ApplicationFlags::HANDLES_COMMAND_LINE;
    if is_diagnostic() {
        flags |= gio::ApplicationFlags::NON_UNIQUE;
    }
    let app = adw::Application::builder().application_id(APP_ID).flags(flags).build();

    app.connect_startup(|_| {
        theme::install();
        gtk::Window::set_default_icon_name(APP_ID);
    });

    // The running window, if any. It is held weakly: closing it must end the application.
    let running: RefCell<Option<Rc<Instance>>> = Default::default();
    app.connect_command_line(move |app, command_line| {
        // Initial address: the first argument that is not an option.
        let address = command_line
            .arguments()
            .into_iter()
            .skip(1)
            .map(|a| a.to_string_lossy().into_owned())
            .find(|a| !a.starts_with('-'));
        let existing = running.borrow().as_ref().and_then(|i| Some((i.clone(), i.window.upgrade()?)));
        match existing {
            Some((instance, window)) => {
                if let Some(address) = address {
                    instance.open(address);
                }
                window.present();
            }
            None => {
                running.replace(Some(start(app, address)));
            }
        }
        glib::ExitCode::SUCCESS
    });
    app.run()
}
