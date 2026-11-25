//! Una pestaña: su interfaz (doble input + cuerpo) y su contenido (vivo o dormido).
//!
//! La interfaz de la pestaña (entradas, botones) existe siempre; lo caro, el `WebView`
//! (y con él el proceso web), solo existe mientras la pestaña está `Live`.

use super::event::TabId;
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::time::Instant;
use webkit6::{WebView, WebViewSessionState};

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
    pub ai_entry: gtk::Entry,
    pub url_entry: gtk::Entry,
    pub back: gtk::Button,
    pub forward: gtk::Button,
    pub reload: gtk::Button,
    body: gtk::Box,
    placeholder: adw::StatusPage,
    pub page: RefCell<Option<adw::TabPage>>,
    content: RefCell<Content>,
    pub last_active: Cell<Instant>,
}

impl Tab {
    pub fn new(id: TabId) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);

        // Fila 1: input de IA
        let ai_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let ai_icon = gtk::Image::from_icon_name("starred-symbolic");
        let ai_entry = gtk::Entry::builder()
            .hexpand(true)
            .placeholder_text("Pregunta o busca con IA…")
            .build();
        ai_row.append(&ai_icon);
        ai_row.append(&ai_entry);

        // Fila 2: navegación + input común
        let nav_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let back = gtk::Button::from_icon_name("go-previous-symbolic");
        let forward = gtk::Button::from_icon_name("go-next-symbolic");
        let reload = gtk::Button::from_icon_name("view-refresh-symbolic");
        back.set_sensitive(false);
        forward.set_sensitive(false);
        let url_entry = gtk::Entry::builder()
            .hexpand(true)
            .placeholder_text("Busca o escribe una URL")
            .build();
        nav_row.append(&back);
        nav_row.append(&forward);
        nav_row.append(&reload);
        nav_row.append(&url_entry);

        for row in [&ai_row, &nav_row] {
            row.set_margin_top(4);
            row.set_margin_bottom(2);
            row.set_margin_start(6);
            row.set_margin_end(6);
            root.append(row);
        }

        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.set_vexpand(true);
        let placeholder = adw::StatusPage::builder()
            .icon_name("web-browser-symbolic")
            .title("Nueva pestaña")
            .vexpand(true)
            .build();
        body.append(&placeholder);
        root.append(&body);

        Self {
            id,
            root,
            ai_entry,
            url_entry,
            back,
            forward,
            reload,
            body,
            placeholder,
            page: RefCell::new(None),
            content: RefCell::new(Content::Dormant(Snapshot::default())),
            last_active: Cell::new(Instant::now()),
        }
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
        self.body.remove(&self.placeholder);
        self.body.append(wv);
        match self.content.replace(Content::Live(wv.clone())) {
            Content::Dormant(s) => Some(s),
            Content::Live(_) => None,
        }
    }

    /// Pasa a `Dormant`: quita el WebView y suelta la última referencia → WebKit libera el proceso.
    pub fn set_dormant(&self, snap: Snapshot) {
        self.placeholder.set_title(if snap.title.is_empty() {
            "Nueva pestaña"
        } else {
            &snap.title
        });
        self.placeholder.set_description(snap.uri.as_deref());
        if let Some(u) = &snap.uri {
            self.url_entry.set_text(u);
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
