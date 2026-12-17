//! Una pestaña: su interfaz (doble input + cuerpo) y su contenido (vivo o dormido).
//!
//! La interfaz tiene dos modos: **hero** (pestaña vacía: ambos inputs centrados) y **navegación**
//! (solo el input común arriba y el contenido debajo). Son los mismos widgets; cambian su
//! disposición y la visibilidad del input de IA.
//!
//! La interfaz de la pestaña (entradas, botones) existe siempre; lo caro, el `WebView`
//! (y con él el proceso web), solo existe mientras la pestaña está `Live`.

use crate::i18n::tr;
use super::event::TabId;
use crate::ask::AskBox;
use crate::find::FindBar;
use crate::permissions::PermissionBar;
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;
use webkit6::{WebView, WebViewSessionState};

/// Búsqueda común en curso: permite probar otra instancia si la elegida falla.
pub struct PendingSearch {
    pub query: String,
    /// Instancia cargándose; `None` mientras se espera la lista.
    pub instance: Option<String>,
    pub tried: Vec<String>,
    /// Instances that answered with an empty page.
    pub empty: usize,
    /// Distingue esta búsqueda de las que la sustituyan.
    pub serial: u64,
}

/// Lo necesario para recrear el contenido de una pestaña dormida.
#[derive(Default)]
pub struct Snapshot {
    pub uri: Option<String>,
    pub title: String,
    /// Historial de navegación serializable (atrás/adelante) de WebKit.
    pub session: Option<WebViewSessionState>,
}

enum Content {
    Live(WebView),
    Dormant(Snapshot),
}

pub struct Tab {
    pub id: TabId,
    pub root: gtk::Box,
    pub ai_entry: AskBox,
    pub url_entry: gtk::Entry,
    pub back: gtk::Button,
    pub forward: gtk::Button,
    pub reload: gtk::Button,
    /// Modo lectura (solo texto) de la página actual; ver `crate::reader`.
    pub reader: gtk::Button,
    /// Reads the page aloud with Hetairos AI; see `crate::speech`.
    pub speak: gtk::Button,
    /// Summarizes the video of the page from its captions; see `crate::ai::summarize_video`.
    pub summarize: gtk::Button,
    /// Whether the page is bookmarked; clicking changes it.
    pub star: gtk::Button,
    /// Saved logins of the site, shown only when there are some.
    pub logins: gtk::MenuButton,
    /// Zoom level of the page, shown only when it is not 100 %; clicking resets it.
    pub zoom: gtk::Button,
    /// Load progress, shown only while the page loads.
    progress: gtk::ProgressBar,
    pub find: Rc<FindBar>,
    /// Asks about what the page wants to use.
    pub permissions: Rc<PermissionBar>,
    inputs: adw::Clamp,
    ai_row: gtk::Box,
    /// Mark, name and note, shown only on the empty tab.
    brand: gtk::Box,
    note: gtk::Label,
    body: gtk::Box,
    placeholder: adw::StatusPage,
    pub page: RefCell<Option<adw::TabPage>>,
    content: RefCell<Content>,
    pub last_active: Cell<Instant>,
    /// Opened by a page (`target=_blank`), not by the person.
    pub opened_by_page: Cell<bool>,
    pub search: RefCell<Option<PendingSearch>>,
    /// The next page was asked for by typing or picking its address.
    pub typed: Cell<bool>,
    /// Address of the visit last written to the history.
    pub recorded: RefCell<String>,
    /// Raised while the program writes in the address bar, so it suggests nothing.
    pub quiet: Rc<Cell<bool>>,
    /// Última pregunta a la IA, para poder reintentarla.
    pub question: RefCell<String>,
    /// The captions the player of this tab downloaded, for the video summary.
    pub captions: RefCell<Option<crate::ai::Captured>>,
    /// Panel beside the page, with the summary of its video; hidden until there is one.
    side: gtk::Box,
    /// Closes the panel.
    pub side_close: gtk::Button,
    side_view: RefCell<Option<WebView>>,
    /// Whether the page has a video to summarize; the button only shows then.
    video_page: Cell<bool>,
    /// Whether the page is the reader view: reading aloud is only offered there.
    reading: Cell<bool>,
    /// Whether the features that need Hetairos AI are on; off hides their controls.
    ai_enabled: Cell<bool>,
    /// Address of the page the panel talks about: it closes when the tab goes to another.
    pub panel_page: RefCell<String>,
    /// The page and the panel, side by side.
    row: gtk::Box,
}

/// Width of the summary panel.
const SIDE_WIDTH: i32 = 400;

impl Tab {
    pub fn new(id: TabId) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);

        // Fila 1: input de IA
        let ai_row = gtk::Box::builder().spacing(8).css_classes(["cetro-ask"]).build();
        let ai_entry = AskBox::new(&tr("Ask anything you want to know"));
        // The button stays by the last line as the box grows.
        let ask = gtk::Button::builder().label(tr("Ask")).valign(gtk::Align::End).css_classes(["suggested-action"]).build();
        let entry = ai_entry.clone();
        ask.connect_clicked(move |_| entry.submit());
        ai_row.append(&ai_entry.root);
        ai_row.append(&ask);

        // Fila 2: navegación + input común
        let nav_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let back = gtk::Button::from_icon_name("go-previous-symbolic");
        let forward = gtk::Button::from_icon_name("go-next-symbolic");
        let reload = gtk::Button::from_icon_name("view-refresh-symbolic");
        let reader = gtk::Button::from_icon_name("format-justify-left-symbolic");
        reader.set_tooltip_text(Some(&tr("Reader mode (text only)")));
        let speak = crate::speech::new_button();
        let summarize = gtk::Button::from_icon_name("video-x-generic-symbolic");
        summarize.set_tooltip_text(Some(&tr("Summarize this video with AI")));
        back.set_tooltip_text(Some(&tr("Back (Alt+←)")));
        forward.set_tooltip_text(Some(&tr("Forward (Alt+→)")));
        reload.set_tooltip_text(Some(&tr("Reload (Ctrl+R)")));
        let star = gtk::Button::from_icon_name("non-starred-symbolic");
        star.set_tooltip_text(Some(&tr("Add or remove bookmark (Ctrl+D)")));
        let logins = gtk::MenuButton::builder().icon_name("dialog-password-symbolic").visible(false).build();
        logins.set_tooltip_text(Some(&tr("Fill in a saved password")));
        back.set_sensitive(false);
        forward.set_sensitive(false);
        let url_entry = gtk::Entry::builder()
            .hexpand(true)
            .placeholder_text(tr("Search the web or type an address"))
            .build();
        for button in [&back, &forward, &reload, &star, &reader, &speak, &summarize] {
            button.add_css_class("flat");
        }
        nav_row.append(&back);
        nav_row.append(&forward);
        nav_row.append(&reload);
        let zoom = gtk::Button::builder().css_classes(["flat"]).visible(false).build();
        zoom.set_tooltip_text(Some(&tr("Reset zoom (Ctrl+0)")));
        nav_row.append(&url_entry);
        nav_row.append(&zoom);
        nav_row.append(&logins);
        nav_row.append(&star);
        nav_row.append(&summarize);
        nav_row.append(&speak);
        nav_row.append(&reader);

        let inputs_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let brand = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).margin_bottom(32).build();
        brand.append(&crate::theme::mark(112));
        brand.append(&gtk::Label::builder().label("CETRO").css_classes(["cetro-wordmark"]).build());
        inputs_box.append(&brand);

        for row in [&ai_row, &nav_row] {
            row.set_margin_top(8);
            row.set_margin_bottom(8);
            row.set_margin_start(8);
            row.set_margin_end(8);
            inputs_box.append(row);
        }
        let note = gtk::Label::builder()
            .label(tr("local ai · hetairos · answers with sources"))
            .wrap(true)
            .margin_top(16)
            .css_classes(["cetro-note"])
            .build();
        inputs_box.append(&note);
        let inputs = adw::Clamp::builder().child(&inputs_box).build();
        // The hero is centred: as much margin above as the box has grown keeps its top where it
        // was, so it grows downwards only.
        let (hero, row) = (inputs.downgrade(), ai_row.downgrade());
        ai_entry.connect_grown(move |grown| {
            if let (Some(hero), Some(row)) = (hero.upgrade(), row.upgrade()) {
                hero.set_margin_top(if row.is_visible() { grown } else { 0 });
            }
        });
        root.append(&inputs);

        let progress = gtk::ProgressBar::builder().css_classes(["osd"]).visible(false).build();
        root.append(&progress);

        let permissions = PermissionBar::new();
        root.append(&permissions.root);

        let find = FindBar::new();
        root.append(&find.root);

        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.set_vexpand(true);
        let placeholder = adw::StatusPage::builder()
            .icon_name("web-browser-symbolic")
            .title(tr("New tab"))
            .vexpand(true)
            .build();
        body.append(&placeholder);
        body.set_hexpand(true);
        let side = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .width_request(SIDE_WIDTH)
            .css_classes(["cetro-side"])
            .visible(false)
            .build();
        let side_close = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .css_classes(["flat"])
            .tooltip_text(tr("Close"))
            .build();
        let head = gtk::Box::builder().spacing(4).margin_start(12).margin_end(4).margin_top(4).margin_bottom(4).build();
        head.append(&gtk::Label::builder().label(tr("Video summary")).xalign(0.0).hexpand(true).css_classes(["heading"]).build());
        head.append(&side_close);
        side.append(&head);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        row.set_vexpand(true);
        row.append(&body);
        row.append(&side);
        root.append(&row);

        let tab = Self {
            id,
            root,
            ai_entry,
            url_entry,
            back,
            forward,
            reload,
            reader,
            speak,
            summarize,
            star,
            logins,
            zoom,
            progress,
            find,
            permissions,
            inputs,
            ai_row,
            brand,
            note,
            body,
            placeholder,
            page: RefCell::new(None),
            content: RefCell::new(Content::Dormant(Snapshot::default())),
            last_active: Cell::new(Instant::now()),
            opened_by_page: Cell::new(false),
            search: RefCell::new(None),
            typed: Cell::new(false),
            recorded: RefCell::new(String::new()),
            quiet: Default::default(),
            question: RefCell::new(String::new()),
            captions: RefCell::new(None),
            side,
            side_close,
            side_view: RefCell::new(None),
            video_page: Cell::new(false),
            reading: Cell::new(false),
            ai_enabled: Cell::new(true),
            panel_page: RefCell::new(String::new()),
            row,
        };
        tab.set_hero(true);
        tab
    }

    /// Alterna entre el hero (inputs centrados) y la disposición de navegación.
    fn set_hero(&self, hero: bool) {
        // En navegación, un máximo enorme hace que el Clamp ocupe todo el ancho.
        let (max, threshold) = if hero { (640, 560) } else { (i32::MAX, i32::MAX) };
        self.inputs.set_maximum_size(max);
        self.inputs.set_tightening_threshold(threshold);
        self.inputs.set_vexpand(hero);
        self.inputs.set_valign(if hero { gtk::Align::Center } else { gtk::Align::Fill });
        self.brand.set_visible(hero);
        self.note.set_visible(hero);
        let (added, removed) = if hero { ("cetro-hero-address", "cetro-address") } else { ("cetro-address", "cetro-hero-address") };
        self.url_entry.remove_css_class(removed);
        self.url_entry.add_css_class(added);
        if hero {
            self.root.add_css_class("cetro-hero");
        } else {
            self.root.remove_css_class("cetro-hero");
        }
        let ai = self.ai_enabled.get();
        self.ai_row.set_visible(hero && ai);
        self.note.set_visible(hero && ai);
        if !hero {
            self.inputs.set_margin_top(0);
        }
        for b in [&self.back, &self.forward, &self.reload, &self.star, &self.reader] {
            b.set_visible(!hero);
        }
        self.speak.set_visible(!hero && ai && self.reading.get());
        self.summarize.set_visible(!hero && ai && self.video_page.get());
        self.row.set_visible(!hero);
    }

    /// Marks whether the page is the reader view, which is the only place to read aloud.
    pub fn set_reading(&self, reading: bool) {
        self.reading.set(reading);
        self.speak.set_visible(reading && self.ai_enabled.get() && self.row.is_visible());
    }

    /// Shows the summary button only on pages with a video to summarize.
    pub fn set_video_page(&self, video: bool) {
        self.video_page.set(video);
        self.summarize.set_visible(video && self.ai_enabled.get() && self.row.is_visible());
    }

    /// Puts the cursor in the first input that is shown: the question box, or the address.
    pub fn focus_input(&self) {
        if self.ai_row.is_visible() {
            self.ai_entry.grab_focus();
        } else {
            self.url_entry.grab_focus();
        }
    }

    /// Shows or hides everything that needs Hetairos AI: the question box, reading aloud and the
    /// video summary. Turning it off also closes a panel that is open.
    pub fn set_ai_enabled(&self, enabled: bool) {
        self.ai_enabled.set(enabled);
        if !enabled {
            self.hide_side();
        }
        let hero = !self.row.is_visible();
        self.set_hero(hero);
    }

    /// Shows `view` in the side panel, in place of any other.
    pub fn show_side(&self, view: &WebView) {
        self.hide_side();
        view.set_vexpand(true);
        self.side.append(view);
        self.side_view.replace(Some(view.clone()));
        self.side.set_visible(true);
    }

    /// Closes the side panel and lets go of its view, and with it of its web process.
    pub fn hide_side(&self) {
        if let Some(view) = self.side_view.take() {
            self.side.remove(&view);
        }
        self.side.set_visible(false);
    }

    pub fn side_view(&self) -> Option<WebView> {
        self.side_view.borrow().clone()
    }

    /// Hides the tab's own bar while its page is full screen.
    pub fn show_inputs(&self, show: bool) {
        self.inputs.set_visible(show);
    }

    pub fn show_zoom(&self, level: f64, default: f64) {
        self.zoom.set_label(&format!("{:.0} %", level * 100.0));
        self.zoom.set_visible(!crate::zoom::same(level, default));
    }

    pub fn show_bookmarked(&self, bookmarked: bool) {
        self.star.set_icon_name(if bookmarked { "starred-symbolic" } else { "non-starred-symbolic" });
    }

    /// Writes in the address bar on behalf of the program.
    pub fn set_address(&self, text: &str) {
        self.quiet.set(true);
        self.url_entry.set_text(text);
        self.quiet.set(false);
    }

    /// Shows the progress of the load in course; while it lasts, reload becomes stop.
    pub fn show_loading(&self, loading: bool, progress: f64) {
        self.progress.set_fraction(progress);
        self.progress.set_visible(loading && progress < 1.0);
        let (icon, tip) = if loading {
            ("process-stop-symbolic", tr("Stop"))
        } else {
            ("view-refresh-symbolic", tr("Reload (Ctrl+R)"))
        };
        self.reload.set_icon_name(icon);
        self.reload.set_tooltip_text(Some(&tip));
    }

    pub fn is_live(&self) -> bool {
        matches!(*self.content.borrow(), Content::Live(_))
    }

    pub fn webview(&self) -> Option<WebView> {
        match &*self.content.borrow() {
            Content::Live(wv) => Some(wv.clone()),
            Content::Dormant(_) => None,
        }
    }

    /// Reads the saved state of a sleeping tab.
    pub fn with_snapshot<T>(&self, read: impl FnOnce(&Snapshot) -> Option<T>) -> Option<T> {
        match &*self.content.borrow() {
            Content::Dormant(s) => read(s),
            Content::Live(_) => None,
        }
    }

    /// ¿Hay algo que cargar al despertar (URI o historial)?
    pub fn has_content(&self) -> bool {
        match &*self.content.borrow() {
            Content::Dormant(s) => s.uri.is_some() || s.session.is_some(),
            Content::Live(_) => true,
        }
    }

    /// Pasa a `Live`: devuelve el snapshot previo (si lo había) y muestra el WebView.
    pub fn set_live(&self, wv: &WebView) -> Option<Snapshot> {
        wv.set_vexpand(true);
        self.set_hero(false);
        self.body.remove(&self.placeholder);
        self.body.append(wv);
        match self.content.replace(Content::Live(wv.clone())) {
            Content::Dormant(s) => Some(s),
            Content::Live(_) => None,
        }
    }

    /// Pasa a `Dormant`: quita el WebView y suelta la última referencia → WebKit libera el proceso.
    pub fn set_dormant(&self, snap: Snapshot) {
        self.find.close();
        self.hide_side();
        self.permissions.cancel();
        self.zoom.set_visible(false);
        self.show_loading(false, 0.0);
        self.show_bookmarked(false);
        self.logins.set_visible(false);
        self.set_hero(snap.uri.is_none() && snap.session.is_none());
        let untitled = tr("New tab");
        self.placeholder.set_title(if snap.title.is_empty() { &untitled } else { &snap.title });
        self.placeholder.set_description(snap.uri.as_deref());
        if let Some(u) = &snap.uri {
            self.set_address(u);
        }
        let old = self.content.replace(Content::Dormant(snap));
        if let Content::Live(wv) = old {
            self.body.remove(&wv);
        }
        if self.placeholder.parent().is_none() {
            self.body.append(&self.placeholder);
        }
    }
}
