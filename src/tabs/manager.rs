//! Gestor de pestañas: crea, selecciona, duerme y despierta pestañas.
//!
//! Ahorro de recursos (de mayor a menor impacto):
//! 1. **Pestañas perezosas**: una pestaña sin cargar no tiene `WebView` ni proceso web.
//! 2. **Descarte**: las pestañas inactivas liberan su `WebView` (y proceso) conservando el historial
//!    con `WebViewSessionState`; al volver se restauran en el mismo punto.
//! 3. **Presión de memoria**: `GMemoryMonitor` (vía portal en Flatpak) acelera el descarte.
//! 4. **Recursos compartidos**: una sola `NetworkSession` (cookies, caché, DNS, favicons) y un solo
//!    `UserContentManager` para todas las pestañas.

use super::event::{EventBus, TabEvent, TabId};
use super::policy::{select_victims, Candidate, Policy, Pressure};
use super::tab::{Snapshot, Tab};
use crate::url::{is_restorable, normalize_url};
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Instant;
use webkit6::prelude::*;
use webkit6::{NetworkSession, Settings, UserContentManager, WebView};

/// Recursos compartidos por todas las pestañas. Punto de enganche para extensiones:
/// scripts/estilos de usuario y filtros de contenido se registran en `user_content`.
pub struct Shared {
    pub session: NetworkSession,
    pub user_content: UserContentManager,
    pub settings: Settings,
}

impl Shared {
    fn new() -> Self {
        let dir = glib::user_data_dir().join("cetro-browser");
        let cache = glib::user_cache_dir().join("cetro-browser");
        let session = NetworkSession::new(dir.to_str(), cache.to_str());
        if let Some(m) = session.website_data_manager() {
            m.set_favicons_enabled(true);
        }
        // Experimento (ver docs/pestanas.md): el modelo de caché decide si WebKit conserva procesos web cerrados.
        if let (Some(ctx), Ok(m)) = (webkit6::WebContext::default(), std::env::var("CETRO_CACHE_MODEL")) {
            ctx.set_cache_model(match m.as_str() {
                "viewer" => webkit6::CacheModel::DocumentViewer,
                "doc_browser" => webkit6::CacheModel::DocumentBrowser,
                _ => webkit6::CacheModel::WebBrowser,
            });
        }
        let settings = Settings::new();
        settings.set_enable_developer_extras(true);
        Self {
            session,
            user_content: UserContentManager::new(),
            settings,
        }
    }
}

pub struct TabManager {
    tab_view: adw::TabView,
    shared: Shared,
    tabs: RefCell<Vec<Rc<Tab>>>,
    next_id: Cell<u64>,
    current: Cell<Option<TabId>>,
    policy: Policy,
    pub bus: Rc<EventBus>,
    weak: Weak<TabManager>,
}

impl TabManager {
    pub fn new(tab_view: adw::TabView) -> Rc<Self> {
        let mgr = Rc::new_cyclic(|weak| Self {
            tab_view,
            shared: Shared::new(),
            tabs: RefCell::new(Vec::new()),
            next_id: Cell::new(1),
            current: Cell::new(None),
            policy: Policy::default(),
            bus: Rc::new(EventBus::default()),
            weak: weak.clone(),
        });
        mgr.connect_tab_view();
        mgr.start_background_tasks();
        mgr
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.borrow().len()
    }

    pub fn ids(&self) -> Vec<TabId> {
        self.tabs.borrow().iter().map(|t| t.id).collect()
    }

    pub fn current_tab(&self) -> Option<Rc<Tab>> {
        let id = self.current.get()?;
        self.find(id)
    }

    fn find(&self, id: TabId) -> Option<Rc<Tab>> {
        self.tabs.borrow().iter().find(|t| t.id == id).cloned()
    }

    fn find_by_page(&self, page: &adw::TabPage) -> Option<Rc<Tab>> {
        let child = page.child();
        self.tabs.borrow().iter().find(|t| t.root == child).cloned()
    }

    // ── Ciclo de vida ───────────────────────────────────────────────────────────

    /// Abre una pestaña. Si `uri` es `None` queda en blanco, **sin WebView** hasta la primera navegación.
    pub fn open(&self, uri: Option<&str>, select: bool) -> Rc<Tab> {
        let id = TabId(self.next_id.get());
        self.next_id.set(id.0 + 1);
        let tab = Rc::new(Tab::new(id));
        self.wire(&tab);
        tab.set_dormant(Snapshot {
            uri: uri.map(String::from),
            ..Default::default()
        });
        self.tabs.borrow_mut().push(tab.clone());
        let page = self.tab_view.append(&tab.root);
        page.set_title("Nueva pestaña");
        *tab.page.borrow_mut() = Some(page.clone());
        self.bus.emit(TabEvent::Created(id));
        if select {
            self.tab_view.set_selected_page(&page);
            // Si ya era la seleccionada no hay notificación: despertar a mano.
            self.on_selected(Some(page));
        }
        tab
    }

    /// Selecciona una pestaña por id (la despierta si estaba dormida).
    pub fn select(&self, id: TabId) {
        if let Some(page) = self.find(id).and_then(|t| t.page.borrow().clone()) {
            self.tab_view.set_selected_page(&page);
        }
    }

    /// Cierra la pestaña actual.
    pub fn close_current(&self) {
        if let Some(page) = self.tab_view.selected_page() {
            self.tab_view.close_page(&page);
        }
    }

    /// Crea el WebView de la pestaña si no existe (primera navegación o despertar).
    fn ensure_live(&self, tab: &Rc<Tab>) -> WebView {
        if let Some(wv) = tab.webview() {
            return wv;
        }
        let wv = self.build_webview(tab, None);
        let snap = tab.set_live(&wv);
        let mut restored = false;
        if let Some(snap) = snap {
            if let Some(state) = &snap.session {
                wv.restore_session_state(state);
                if let Some(item) = wv.back_forward_list().and_then(|l| l.current_item()) {
                    wv.go_to_back_forward_list_item(&item);
                    restored = true;
                }
            }
            if !restored {
                if let Some(uri) = &snap.uri {
                    wv.load_uri(uri);
                }
            }
            if snap.session.is_some() {
                self.bus.emit(TabEvent::Restored(tab.id));
            }
        }
        wv
    }

    /// Libera el WebView de una pestaña conservando su historial. Devuelve si se descartó.
    pub fn discard(&self, id: TabId) -> bool {
        let Some(tab) = self.find(id) else { return false };
        let Some(wv) = tab.webview() else { return false };
        let uri = wv.uri().map(|u| u.to_string());
        if !uri.as_deref().is_some_and(is_restorable) {
            return false;
        }
        let snap = Snapshot {
            title: wv.title().map(|t| t.to_string()).unwrap_or_default(),
            session: wv.session_state(),
            uri,
        };
        drop(wv);
        tab.set_dormant(snap);
        if let Some(page) = tab.page.borrow().as_ref() {
            page.set_loading(false);
            page.set_indicator_icon(gio::Icon::NONE);
        }
        self.bus.emit(TabEvent::Discarded(id));
        true
    }

    // ── Política de descarte ────────────────────────────────────────────────────

    fn candidates(&self) -> Vec<Candidate> {
        let selected = self.current.get();
        let now = Instant::now();
        self.tabs
            .borrow()
            .iter()
            .map(|t| {
                let wv = t.webview();
                Candidate {
                    id: t.id,
                    idle: now.saturating_duration_since(t.last_active.get()),
                    live: wv.is_some(),
                    selected: selected == Some(t.id),
                    pinned: t.page.borrow().as_ref().is_some_and(|p| p.is_pinned()),
                    loading: wv.as_ref().is_some_and(|w| w.is_loading()),
                    playing_audio: wv.as_ref().is_some_and(|w| w.is_playing_audio()),
                    restorable: wv
                        .as_ref()
                        .and_then(|w| w.uri())
                        .is_some_and(|u| is_restorable(&u)),
                    dirty: false,
                }
            })
            .collect()
    }

    fn apply_policy(&self, pressure: Pressure) {
        let victims = select_victims(&self.policy, &self.candidates(), pressure);
        for id in victims {
            self.discard(id);
        }
    }

    fn start_background_tasks(&self) {
        // Revisión periódica por inactividad / tope de pestañas vivas.
        let weak = self.weak.clone();
        glib::timeout_add_seconds_local(30, move || {
            match weak.upgrade() {
                Some(m) => {
                    m.apply_policy(Pressure::None);
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            }
        });

        // Presión de memoria del sistema.
        let monitor = gio::MemoryMonitor::dup_default();
        let weak = self.weak.clone();
        monitor.connect_low_memory_warning(move |_, level| {
            let Some(m) = weak.upgrade() else { return };
            let pressure = match level {
                gio::MemoryMonitorWarningLevel::Low => Pressure::Low,
                gio::MemoryMonitorWarningLevel::Medium => Pressure::Medium,
                _ => Pressure::Critical,
            };
            m.apply_policy(pressure);
        });
        // El monitor debe vivir lo que dure la app.
        std::mem::forget(monitor);
    }

    // ── Cableado ────────────────────────────────────────────────────────────────

    fn connect_tab_view(&self) {
        let weak = self.weak.clone();
        self.tab_view.connect_selected_page_notify(move |tv| {
            if let Some(m) = weak.upgrade() {
                m.on_selected(tv.selected_page());
            }
        });
        let weak = self.weak.clone();
        self.tab_view.connect_page_detached(move |_, page, _| {
            if let Some(m) = weak.upgrade() {
                if let Some(tab) = m.find_by_page(page) {
                    m.tabs.borrow_mut().retain(|t| t.id != tab.id);
                    if m.current.get() == Some(tab.id) {
                        m.current.set(None);
                    }
                    m.bus.emit(TabEvent::Closed(tab.id));
                }
            }
        });
    }

    fn on_selected(&self, page: Option<adw::TabPage>) {
        let now = Instant::now();
        // La que se deja empieza a contar su inactividad desde ahora.
        if let Some(prev) = self.current_tab() {
            prev.last_active.set(now);
        }
        let Some(tab) = page.and_then(|p| self.find_by_page(&p)) else {
            return;
        };
        if self.current.get() == Some(tab.id) && tab.is_live() {
            return;
        }
        self.current.set(Some(tab.id));
        tab.last_active.set(now);
        if tab.has_content() {
            self.ensure_live(&tab);
        }
        self.bus.emit(TabEvent::Selected(tab.id));
    }

    /// Conecta las entradas y botones de la pestaña (no dependen del WebView).
    fn wire(&self, tab: &Rc<Tab>) {
        let (weak_m, weak_t) = (self.weak.clone(), Rc::downgrade(tab));

        {
            let (m, t) = (weak_m.clone(), weak_t.clone());
            tab.url_entry.connect_activate(move |e| {
                if std::env::var_os("CETRO_DEBUG").is_some() {
                    eprintln!("[ui] url_entry activate: {:?}", e.text());
                }
                if let (Some(m), Some(t)) = (m.upgrade(), t.upgrade()) {
                    m.ensure_live(&t).load_uri(&normalize_url(&e.text()));
                }
            });
        }
        {
            let (m, t) = (weak_m.clone(), weak_t.clone());
            tab.ai_entry.connect_activate(move |e| {
                if let (Some(m), Some(t)) = (m.upgrade(), t.upgrade()) {
                    // Marcador de posición hasta implementar el pipeline de IA (ver docs/arquitectura.md §4).
                    let q = glib::markup_escape_text(e.text().as_str());
                    let html = format!(
                        "<meta charset=utf-8><body style='font-family:sans-serif;padding:2rem'>\
                         <h2>Búsqueda con IA</h2><p>Consulta: <b>{q}</b></p>\
                         <p><i>El pipeline de IA aún no está implementado.</i></p>"
                    );
                    m.ensure_live(&t).load_html(&html, Some("cetro://ai/"));
                }
            });
        }
        for (btn, action) in [
            (&tab.back, WebView::go_back as fn(&WebView)),
            (&tab.forward, WebView::go_forward),
            (&tab.reload, WebView::reload),
        ] {
            let t = weak_t.clone();
            btn.connect_clicked(move |_| {
                if let Some(wv) = t.upgrade().and_then(|t| t.webview()) {
                    action(&wv);
                }
            });
        }
    }

    /// Construye un WebView con los recursos compartidos y lo conecta a su pestaña.
    fn build_webview(&self, tab: &Rc<Tab>, related: Option<&WebView>) -> WebView {
        let mut b = WebView::builder()
            .network_session(&self.shared.session)
            .user_content_manager(&self.shared.user_content)
            .settings(&self.shared.settings);
        if let Some(r) = related {
            b = b.related_view(r);
        }
        let wv = b.build();

        let (weak_m, weak_t) = (self.weak.clone(), Rc::downgrade(tab));

        {
            let (m, t) = (weak_m.clone(), weak_t.clone());
            wv.connect_uri_notify(move |wv| {
                if let (Some(m), Some(t), Some(uri)) = (m.upgrade(), t.upgrade(), wv.uri()) {
                    t.url_entry.set_text(&uri);
                    m.bus.emit(TabEvent::Navigated { id: t.id, uri: uri.to_string() });
                }
            });
        }
        {
            let (m, t) = (weak_m.clone(), weak_t.clone());
            wv.connect_title_notify(move |wv| {
                let (Some(m), Some(t)) = (m.upgrade(), t.upgrade()) else { return };
                let title = wv.title().map(|s| s.to_string()).unwrap_or_default();
                if let Some(p) = t.page.borrow().as_ref() {
                    p.set_title(if title.is_empty() { "Sin título" } else { &title });
                }
                m.bus.emit(TabEvent::TitleChanged { id: t.id, title });
            });
        }
        {
            let t = weak_t.clone();
            wv.connect_is_loading_notify(move |wv| {
                if let Some(t) = t.upgrade() {
                    if let Some(p) = t.page.borrow().as_ref() {
                        p.set_loading(wv.is_loading());
                    }
                }
            });
        }
        {
            let t = weak_t.clone();
            wv.connect_is_playing_audio_notify(move |wv| {
                if let Some(t) = t.upgrade() {
                    if let Some(p) = t.page.borrow().as_ref() {
                        if wv.is_playing_audio() {
                            p.set_indicator_icon(Some(&gio::ThemedIcon::new("audio-volume-high-symbolic")));
                        } else {
                            p.set_indicator_icon(gio::Icon::NONE);
                        }
                    }
                }
            });
        }
        {
            let t = weak_t.clone();
            wv.connect_favicon_notify(move |wv| {
                if let Some(t) = t.upgrade() {
                    if let Some(p) = t.page.borrow().as_ref() {
                        match wv.favicon() {
                            Some(tex) => p.set_icon(Some(tex.upcast_ref::<gio::Icon>())),
                            None => p.set_icon(gio::Icon::NONE),
                        }
                    }
                }
            });
        }
        {
            let t = weak_t.clone();
            wv.connect_load_changed(move |wv, _| {
                if let Some(t) = t.upgrade() {
                    t.back.set_sensitive(wv.can_go_back());
                    t.forward.set_sensitive(wv.can_go_forward());
                }
            });
        }
        // Diagnóstico (CETRO_DEBUG=1): eventos de carga y caídas del proceso web.
        if std::env::var_os("CETRO_DEBUG").is_some() {
            wv.connect_load_changed(|wv, ev| {
                eprintln!("[wk] load_changed {ev:?} uri={:?}", wv.uri());
            });
            wv.connect_load_failed(|_, ev, uri, err| {
                eprintln!("[wk] load_failed {ev:?} {uri}: {err}");
                false
            });
            wv.connect_web_process_terminated(|_, r| eprintln!("[wk] proceso web terminado: {r:?}"));
        }
        // Diagnóstico (CETRO_DEBUG=1): eventos de carga y caídas del proceso web.
        if std::env::var_os("CETRO_DEBUG").is_some() {
            wv.connect_load_changed(|wv, ev| {
                eprintln!("[wk] load_changed {ev:?} uri={:?}", wv.uri());
            });
            wv.connect_load_failed(|_, ev, uri, err| {
                eprintln!("[wk] load_failed {ev:?} {uri}: {err}");
                false
            });
            wv.connect_web_process_terminated(|_, r| eprintln!("[wk] proceso web terminado: {r:?}"));
            wv.connect_estimated_load_progress_notify(|wv| {
                eprintln!("[wk] progreso {:.0}%", wv.estimated_load_progress() * 100.0);
            });
        }
        // target=_blank / window.open: nueva pestaña con vista relacionada (comparte proceso y opener).
        {
            let m = weak_m;
            wv.connect_create(move |parent, _nav| {
                let m = m.upgrade()?;
                let tab = m.open(None, true);
                let view = m.build_webview(&tab, Some(parent));
                tab.set_live(&view);
                Some(view.upcast())
            });
        }
        wv
    }
}
