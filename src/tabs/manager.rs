//! Gestor de pestañas: crea, selecciona, duerme y despierta pestañas.
//!
//! Ahorro de recursos (de mayor a menor impacto):
//! 1. **Pestañas perezosas**: una pestaña sin cargar no tiene `WebView` ni proceso web.
//! 2. **Descarte**: las pestañas inactivas liberan su `WebView` (y proceso) conservando el historial
//!    con `WebViewSessionState`; al volver se restauran en el mismo punto.
//! 3. **Presión de memoria**: `GMemoryMonitor` (vía portal en Flatpak) acelera el descarte.
//! 4. **Recursos compartidos**: una sola `NetworkSession` (cookies, caché, DNS, favicons) y un solo
//!    `UserContentManager` para todas las pestañas.

use crate::i18n::{tr, trf};
use super::event::{EventBus, TabEvent, TabId};
use super::policy::{select_victims, Candidate, Policy, Pressure};
use super::session::SessionState;
use super::tab::{PendingSearch, Snapshot, Tab};
use crate::ai::Action;
use crate::downloads::{self, Downloads};
use crate::errors::{self, ErrorPage};
use crate::library;
use crate::passwords::Passwords;
use crate::permissions;
use crate::places::{self, Place, Places, Visit};
use crate::reader;
use crate::search::{self, search_url, SearchService, Verdict};
use crate::suggest::Suggester;
use crate::blocker::Blocker;
use crate::url::{classify, is_restorable, Input};
use crate::zoom;
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::Duration;
use std::rc::{Rc, Weak};
use std::time::Instant;
use webkit6::prelude::*;
use webkit6::{
    CookiePersistentStorage, LoadEvent, MediaError, NavigationPolicyDecision, NavigationType,
    NetworkError, NetworkSession, PolicyDecisionType, PolicyError, ResponsePolicyDecision,
    SecurityOrigin, Settings, UserContentManager, WebProcessTerminationReason, WebResource, WebView,
};

/// Instancias distintas que se prueban como máximo en una búsqueda.
const MAX_SEARCH_ATTEMPTS: usize = 10;
/// Time an instance has to turn what it served (an automatic anti-bot check, say) into results.
const SEARCH_GRACE: Duration = Duration::from_secs(8);
/// Instances that must find nothing before the search is taken to have no results.
const SEARCH_EMPTY_VERDICT: usize = 3;
/// Base de las páginas internas de estado de la búsqueda.
const SEARCH_PAGE: &str = "cetro://search/";
const AI_PAGE: &str = "cetro://ai/";
/// Base of the page of the summary panel.
const PANEL_PAGE: &str = "cetro://summary/";
/// Quarter seconds to wait for the player to download its captions after asking for them.
const CAPTIONS_WAIT_STEPS: u32 = 48;

pub fn data_dir() -> std::path::PathBuf {
    glib::user_data_dir().join("cetro-browser")
}

/// Recursos compartidos por todas las pestañas. Cada vista tiene su propio `UserContentManager`
/// (ver `build_webview`).
pub struct Shared {
    pub session: NetworkSession,
    pub settings: Settings,
}

impl Shared {
    fn new() -> Self {
        let dir = data_dir();
        let cache = glib::user_cache_dir().join("cetro-browser");
        let session = NetworkSession::new(dir.to_str(), cache.to_str());
        // WebKit keeps cookies in memory only unless a storage file is set: logins would be lost on exit.
        if let Some(cookies) = session.cookie_manager() {
            if let Err(e) = std::fs::create_dir_all(&dir) {
                eprintln!("[session] cannot create {}: {e}", dir.display());
            }
            if let Some(file) = dir.join("cookies.sqlite").to_str() {
                cookies.set_persistent_storage(file, CookiePersistentStorage::Sqlite);
            }
        }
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
        // Needed for camera and microphone requests to reach the permission bar.
        settings.set_enable_media_stream(true);
        // Two-finger swipe to go back and forward.
        settings.set_enable_back_forward_navigation_gestures(true);
        Self {
            session,
            settings,
        }
    }
}

/// The summary of one video. It goes on whether or not a panel shows it.
struct VideoJob {
    /// Last page written, for whoever opens the panel later.
    html: String,
    finished: bool,
    /// Tabs whose panel shows it.
    watchers: Vec<Weak<Tab>>,
}

/// Summaries kept; the oldest finished ones go first.
const MAX_SUMMARIES: usize = 16;

pub struct TabManager {
    tab_view: adw::TabView,
    shared: Shared,
    tabs: RefCell<Vec<Rc<Tab>>>,
    /// Hero que se muestra cuando no hay pestañas. No cuenta como pestaña ni tiene `WebView`.
    home: Rc<Tab>,
    next_id: Cell<u64>,
    search: Rc<SearchService>,
    search_serial: Cell<u64>,
    current: Cell<Option<TabId>>,
    policy: Policy,
    pub downloads: Rc<Downloads>,
    zoom: zoom::Store,
    pub settings: crate::settings::Store,
    permissions: Rc<permissions::Store>,
    places: Rc<Places>,
    pub passwords: Rc<Passwords>,
    pub blocker: Rc<Blocker>,
    pub(super) session_state: SessionState,
    /// Summaries of videos, being written or finished, by video. Lost on exit.
    summaries: RefCell<HashMap<String, Rc<RefCell<VideoJob>>>>,
    pub bus: Rc<EventBus>,
    weak: Weak<TabManager>,
}

impl TabManager {
    pub fn new(tab_view: adw::TabView) -> Rc<Self> {
        let shared = Shared::new();
        let downloads = Downloads::new(shared.session.clone(), &data_dir());
        let permissions = Rc::new(permissions::Store::load(data_dir().join("permissions")));
        announce_notification_permissions(permissions.clone());
        let passwords = Passwords::new(data_dir().join("passwords"));
        let preferences = crate::settings::Store::load(data_dir().join("settings.json"));
        preferences.apply_web(&shared.settings);
        let zoom_levels = zoom::Store::load(data_dir().join("zoom"), preferences.get().zoom);
        let mgr = Rc::new_cyclic(|weak| Self {
            tab_view,
            shared,
            downloads,
            zoom: zoom_levels,
            settings: preferences,
            permissions,
            places: Rc::new(Places::open(&data_dir().join("places.sqlite"))),
            passwords,
            blocker: Blocker::new(data_dir()),
            tabs: RefCell::new(Vec::new()),
            session_state: Default::default(),
            summaries: RefCell::new(HashMap::new()),
            home: Rc::new(Tab::new(TabId(0))),
            next_id: Cell::new(1),
            search: SearchService::new(),
            search_serial: Cell::new(0),
            current: Cell::new(None),
            policy: Policy::default(),
            bus: Rc::new(EventBus::default()),
            weak: weak.clone(),
        });
        mgr.home.set_ai_enabled(mgr.settings.get().ai_enabled);
        mgr.connect_tab_view();
        mgr.watch_download_tabs();
        mgr.wire(&mgr.home);
        mgr.start_background_tasks();
        mgr
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.borrow().len()
    }

    pub fn ids(&self) -> Vec<TabId> {
        self.tabs.borrow().iter().map(|t| t.id).collect()
    }

    pub(super) fn weak(&self) -> Weak<TabManager> {
        self.weak.clone()
    }

    pub(super) fn tab_view(&self) -> &adw::TabView {
        &self.tab_view
    }

    /// Tabs as the tab bar shows them.
    pub(super) fn tabs_in_order(&self) -> Vec<Rc<Tab>> {
        (0..self.tab_view.n_pages()).filter_map(|i| self.find_by_page(&self.tab_view.nth_page(i))).collect()
    }

    /// Selects a tab and wakes it.
    pub(super) fn show(&self, tab: &Tab) {
        let Some(page) = tab.page.borrow().clone() else { return };
        self.tab_view.set_selected_page(&page);
        // No notification if it was already selected.
        self.on_selected(Some(page));
    }

    pub fn current_tab(&self) -> Option<Rc<Tab>> {
        let id = self.current.get()?;
        self.find(id)
    }

    pub fn home(&self) -> &Rc<Tab> {
        &self.home
    }

    /// La interfaz visible: la pestaña actual o, sin pestañas, el hero.
    pub fn active_view(&self) -> Rc<Tab> {
        self.current_tab().unwrap_or_else(|| self.home.clone())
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
        tab.set_ai_enabled(self.settings.get().ai_enabled);
        self.wire(&tab);
        tab.set_dormant(Snapshot {
            uri: uri.map(String::from),
            ..Default::default()
        });
        self.tabs.borrow_mut().push(tab.clone());
        let page = self.tab_view.append(&tab.root);
        page.set_title(&tr("New tab"));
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
            tab.recorded.replace(snap.uri.clone().unwrap_or_default());
            if let Some(state) = &snap.session {
                wv.restore_session_state(state);
                // A tab saved while loading has an address its history does not reach yet.
                let item = wv.back_forward_list().and_then(|l| l.current_item());
                if let Some(item) = item.filter(|i| snap.uri.as_deref().is_none_or(|u| i.uri().is_some_and(|i| i == u))) {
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

    // ── Envío de los inputs ─────────────────────────────────────────────────────

    /// La pestaña donde navegar al enviar desde `from`: desde el hero sin pestañas se abre una.
    fn target_for(&self, from: &Rc<Tab>) -> Rc<Tab> {
        if !Rc::ptr_eq(from, &self.home) {
            return from.clone();
        }
        let tab = self.open(None, true);
        tab.ai_entry.set_text(&self.home.ai_entry.text());
        self.home.ai_entry.set_text("");
        self.home.set_address("");
        tab
    }

    pub fn submit_url(&self, from: &Rc<Tab>, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        let input = classify(text);
        let tab = self.target_for(from);
        // Cualquier envío nuevo anula la búsqueda que estuviera en curso.
        tab.search.replace(None);
        match input {
            Input::Url(uri) => {
                tab.typed.set(true);
                self.ensure_live(&tab).load_uri(&uri);
            }
            Input::Search(query) => match self.settings.get().search_engine.url(&query) {
                // A fixed engine: no instances to rotate, and a check is for the person to solve.
                Some(uri) => self.ensure_live(&tab).load_uri(&uri),
                None => self.start_search(&tab, query),
            },
        }
        // The keyboard belongs to the page from here on.
        if let Some(wv) = tab.webview() {
            wv.grab_focus();
        }
    }

    // ── Búsqueda común ──────────────────────────────────────────────────────────

    fn start_search(&self, tab: &Rc<Tab>, query: String) {
        let serial = self.search_serial.get() + 1;
        self.search_serial.set(serial);
        tab.set_address(&query);
        tab.search.replace(Some(PendingSearch {
            query,
            instance: None,
            tried: Vec::new(),
            empty: 0,
            serial,
        }));
        self.search.refresh_if_stale();
        if !self.search.has_list() {
            self.show_search_status(tab, &tr("Getting search instances from searx.space…"));
        }
        let (m, t) = (self.weak.clone(), Rc::downgrade(tab));
        self.search.when_ready(move |ready| {
            let (Some(m), Some(t)) = (m.upgrade(), t.upgrade()) else { return };
            // Mientras se esperaba, el usuario pudo pedir otra cosa.
            if t.search.borrow().as_ref().map(|s| s.serial) != Some(serial) {
                return;
            }
            match ready {
                Ok(()) => m.try_next_instance(&t),
                Err(e) => m.fail_search(&t, &trf("Could not get the list of instances: {error}", &[("error", &e)])),
            }
        });
    }

    fn try_next_instance(&self, tab: &Rc<Tab>) {
        let next = {
            let mut pending = tab.search.borrow_mut();
            let Some(p) = pending.as_mut() else { return };
            let next = (p.tried.len() < MAX_SEARCH_ATTEMPTS)
                .then(|| self.search.pick(&p.tried))
                .flatten();
            next.map(|base| {
                p.tried.push(base.clone());
                p.instance = Some(base.clone());
                search_url(&base, &p.query)
            })
        };
        match next {
            Some(uri) => self.ensure_live(tab).load_uri(&uri),
            None => self.fail_search(tab, &tr("No available search instance has answered.")),
        }
    }

    /// Si `uri` es la búsqueda en curso de la pestaña, aparta su instancia y programa la siguiente.
    fn search_load_failed(&self, tab: &Rc<Tab>, uri: &str) -> bool {
        let (base, serial) = {
            let mut pending = tab.search.borrow_mut();
            let Some(p) = pending.as_mut() else { return false };
            if !p.instance.as_deref().is_some_and(|b| uri.starts_with(b)) {
                return false;
            }
            // Se vacía para no contar dos veces el mismo fallo.
            (p.instance.take().unwrap_or_default(), p.serial)
        };
        self.search.penalize(&base);
        // Fuera de la señal de WebKit antes de iniciar otra carga.
        let (m, t) = (self.weak.clone(), Rc::downgrade(tab));
        glib::idle_add_local_once(move || {
            let (Some(m), Some(t)) = (m.upgrade(), t.upgrade()) else { return };
            if t.search.borrow().as_ref().map(|s| s.serial) == Some(serial) {
                m.try_next_instance(&t);
            }
        });
        true
    }

    /// What the instance served is no use: it is set aside and the next one is tried.
    /// With none left, the page stays on screen.
    fn skip_instance(&self, tab: &Rc<Tab>) {
        let has_next = {
            let pending = tab.search.borrow();
            let Some(p) = pending.as_ref() else { return };
            if let Some(base) = &p.instance {
                self.search.penalize(base);
            }
            self.search.pick(&p.tried).is_some() && p.tried.len() < MAX_SEARCH_ATTEMPTS
        };
        if has_next {
            self.try_next_instance(tab);
        } else {
            tab.search.replace(None);
        }
    }

    /// An empty page is checked against other instances, without holding it against this one.
    fn empty_answer(&self, tab: &Rc<Tab>) {
        let ask_again = {
            let mut pending = tab.search.borrow_mut();
            let Some(p) = pending.as_mut() else { return };
            p.empty += 1;
            p.empty < SEARCH_EMPTY_VERDICT && p.tried.len() < MAX_SEARCH_ATTEMPTS && self.search.pick(&p.tried).is_some()
        };
        if ask_again {
            self.try_next_instance(tab);
        } else {
            tab.search.replace(None);
        }
    }

    fn fail_search(&self, tab: &Rc<Tab>, reason: &str) {
        let Some(p) = tab.search.take() else { return };
        self.show_search_status(tab, &format!("{reason} {}", tr("Press Enter in the search bar to try again.")));
        tab.set_address(&p.query);
    }

    fn show_search_status(&self, tab: &Rc<Tab>, message: &str) {
        let html = format!(
            "<meta charset=utf-8><title>{}</title>\
             <meta name=color-scheme content=dark>\
             <style>{}body{{padding:32px}}</style><p>{}</p>",
            glib::markup_escape_text(&tr("Web search")),
            crate::theme::PAGE_CSS,
            glib::markup_escape_text(message)
        );
        self.ensure_live(tab).load_html(&html, Some(SEARCH_PAGE));
    }

    pub fn submit_ai(&self, from: &Rc<Tab>, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        let tab = self.target_for(from);
        tab.search.replace(None);
        tab.question.replace(text.trim().to_string());
        // La página tiene que estar cargada con su URI antes de la primera actualización.
        let wv = self.ensure_live(&tab);
        wv.load_html("", Some(AI_PAGE));
        let parent = tab.root.root().and_downcast::<gtk::Window>();
        let engine = self.settings.get().ai_search_engine;
        let (search, question, tab) = (self.search.clone(), text.trim().to_string(), Rc::downgrade(&tab));
        glib::spawn_future_local(async move {
            let show = ai_page_sink(tab);
            crate::ai::answer(search, engine, question, parent, show).await;
            if std::env::var_os("CETRO_ASK").is_some() {
                std::process::exit(0);
            }
        });
    }

    /// Atiende los botones de la página de IA. Solo valen un clic de la persona y desde esa página:
    /// una web no puede dispararlos.
    fn watch_actions(&self, wv: &WebView, tab: &Rc<Tab>) {
        let (m, t) = (self.weak.clone(), Rc::downgrade(tab));
        wv.connect_decide_policy(move |wv, decision, kind| {
            if kind != PolicyDecisionType::NavigationAction {
                return false;
            }
            let Some(action) = decision
                .downcast_ref::<NavigationPolicyDecision>()
                .and_then(|d| d.navigation_action())
            else {
                return false;
            };
            let Some(requested) = action
                .request()
                .and_then(|r| r.uri())
                .and_then(|u| Action::from_uri(&u))
            else {
                return false;
            };
            decision.ignore();
            let trusted = action.is_user_gesture()
                && action.navigation_type() == NavigationType::LinkClicked
                && wv.uri().is_some_and(|u| u == AI_PAGE);
            if trusted {
                let (m, t) = (m.clone(), t.clone());
                // Fuera de la señal de WebKit antes de cargar otra página.
                glib::idle_add_local_once(move || {
                    if let (Some(m), Some(t)) = (m.upgrade(), t.upgrade()) {
                        m.run_action(&t, requested);
                    }
                });
            }
            true
        });
    }

    fn run_action(&self, tab: &Rc<Tab>, action: Action) {
        let question = tab.question.borrow().clone();
        match action {
            Action::Retry => self.submit_ai(tab, &question),
            Action::OpenHetairos => {
                let tab = Rc::downgrade(tab);
                glib::spawn_future_local(async move {
                    let Some(html) = crate::ai::open_hetairos(&question).await else { return };
                    let wv = tab.upgrade().and_then(|t| t.webview());
                    if let Some(wv) = wv.filter(|wv| wv.uri().is_some_and(|u| u == AI_PAGE)) {
                        wv.load_html(&html, Some(AI_PAGE));
                    }
                });
            }
        }
    }

    // ── Resumen de video ────────────────────────────────────────────────────────

    /// Diagnostic (`CETRO_VIDEO`): opens `uri`, waits for the player and summarizes the video.
    /// The process exits when the summary is done, or after a limit.
    pub fn diagnose_video(&self, uri: &str) {
        let tab = self.open(Some(uri), true);
        let (m, t) = (self.weak.clone(), Rc::downgrade(&tab));
        glib::timeout_add_seconds_local_once(15, move || {
            if let (Some(m), Some(t)) = (m.upgrade(), t.upgrade()) {
                m.summarize_video(&t);
            }
        });
        glib::timeout_add_seconds_local_once(300, || std::process::exit(2));
    }

    /// Summarizes the video of the page from the captions its player downloads. If the player has
    /// not downloaded any, it is asked to. The summary is written in the background and kept: the
    /// panel can be closed, or the tab left, and a later click shows what there is.
    fn summarize_video(&self, tab: &Rc<Tab>) {
        let Some(wv) = tab.webview() else { return };
        let Some(uri) = wv.uri().map(|u| u.to_string()) else { return };
        // The button opens the panel and, with it open, closes it.
        if tab.side_view().is_some() {
            tab.hide_side();
            return;
        }
        let Some(key) = crate::ai::video_key(&uri) else { return };
        // Already written, or being written: it is shown, never started again.
        let existing = self.summaries.borrow().get(&key).cloned();
        if let Some(job) = existing {
            watch_job(&job, tab);
            let html = job.borrow().html.clone();
            self.open_panel(tab, &uri).load_html(&html, Some(PANEL_PAGE));
            return;
        }
        let title = wv.title().map(|t| t.to_string()).unwrap_or_default();
        let job = self.new_job(&key, &crate::ai::video_starting(&title), tab);
        let panel = self.open_panel(tab, &uri);
        panel.load_html(&job.borrow().html, Some(PANEL_PAGE));
        let (m, t) = (self.weak.clone(), Rc::downgrade(tab));
        glib::spawn_future_local(async move {
            let Some(tab) = t.upgrade() else { return };
            let Some(m) = m.upgrade() else { return };
            // Captions of another page are not this one's.
            if tab.captions.borrow().as_ref().is_some_and(|c| c.page != uri) {
                tab.captions.replace(None);
            }
            if tab.captions.borrow().is_none() {
                let reply = wv
                    .evaluate_javascript_future(crate::ai::ENABLE_SCRIPT, Some(crate::ai::CAPTIONS_WORLD), None)
                    .await
                    .map(|v| v.to_str().to_string());
                if std::env::var_os("CETRO_DEBUG").is_some() {
                    eprintln!("[video] asked the player for captions: {reply:?}");
                }
                for _ in 0..CAPTIONS_WAIT_STEPS {
                    if tab.captions.borrow().is_some() || wv.uri().is_none_or(|u| u != uri) {
                        break;
                    }
                    glib::timeout_future(Duration::from_millis(250)).await;
                }
                // The player is left as it was found, with or without subtitles on screen.
                let _ = wv
                    .evaluate_javascript_future(crate::ai::RESTORE_SCRIPT, Some(crate::ai::CAPTIONS_WORLD), None)
                    .await;
            }
            // The person went elsewhere while the player was asked.
            if wv.uri().is_none_or(|u| u != uri) {
                m.summaries.borrow_mut().remove(&key);
                return;
            }
            let title = wv.title().map(|t| t.to_string()).unwrap_or_default();
            let found = match tab.captions.borrow_mut().as_mut() {
                Some(captured) => {
                    captured.title = title.clone();
                    true
                }
                None => false,
            };
            if found {
                m.run_video(&tab, &job, &key);
            } else {
                // Nothing to keep: the next click asks the player again.
                m.summaries.borrow_mut().remove(&key);
                show_job(&job, &key, &crate::ai::no_captions_page(&title));
                if std::env::var_os("CETRO_VIDEO").is_some() {
                    eprintln!("[video] no captions were found");
                    std::process::exit(1);
                }
            }
        });
    }

    /// Registers a summary, making room if there are many.
    fn new_job(&self, key: &str, html: &str, tab: &Rc<Tab>) -> Rc<RefCell<VideoJob>> {
        let job = Rc::new(RefCell::new(VideoJob { html: html.to_string(), finished: false, watchers: Vec::new() }));
        watch_job(&job, tab);
        let mut all = self.summaries.borrow_mut();
        if all.len() >= MAX_SUMMARIES {
            let old = all.iter().find(|(_, j)| j.borrow().finished).map(|(k, _)| k.clone());
            if let Some(old) = old {
                all.remove(&old);
            }
        }
        all.insert(key.to_string(), job.clone());
        job
    }

    /// Opens the side panel of `tab`, about the video at `page`, and returns its view.
    fn open_panel(&self, tab: &Rc<Tab>, page: &str) -> WebView {
        // Only what Cetro writes is shown here, and no page of its own scripts.
        let view = WebView::builder()
            .network_session(&self.shared.session)
            .settings(&self.shared.settings)
            .build();
        self.watch_panel(&view, tab);
        tab.panel_page.replace(page.to_string());
        tab.show_side(&view);
        view
    }

    /// Writes the summary of the captions held by `tab`, in the background. Whatever panels show
    /// the video follow it; the last page stays in `job`.
    fn run_video(&self, tab: &Rc<Tab>, job: &Rc<RefCell<VideoJob>>, key: &str) {
        let (m, t, job, key) = (self.weak.clone(), Rc::downgrade(tab), job.clone(), key.to_string());
        glib::spawn_future_local(async move {
            let Some(tab) = t.upgrade() else { return };
            let Some(captured) = tab.captions.borrow_mut().take() else { return };
            let sink = {
                let (job, key) = (job.clone(), key.clone());
                move |html: &str| {
                    show_job(&job, &key, html);
                    true
                }
            };
            let ok = crate::ai::summarize_video(&captured, sink).await;
            job.borrow_mut().finished = true;
            // A failure is not kept: "Try again" starts it anew, from the captions kept here.
            if !ok {
                if let Some(m) = m.upgrade() {
                    m.summaries.borrow_mut().remove(&key);
                }
            }
            tab.captions.replace(Some(captured));
            if std::env::var_os("CETRO_VIDEO").is_some() {
                // `CETRO_VIDEO_HOLD=<seconds>` leaves the window up, to look at it.
                let hold = std::env::var("CETRO_VIDEO_HOLD").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
                glib::timeout_add_seconds_local_once(hold, || std::process::exit(0));
            }
        });
    }

    /// Attends the links of the panel: a minute moves the video, the buttons of a problem work as
    /// in the AI page. Only a click of the person counts, and nothing else can navigate the panel.
    fn watch_panel(&self, view: &WebView, tab: &Rc<Tab>) {
        let (m, t) = (self.weak.clone(), Rc::downgrade(tab));
        view.connect_decide_policy(move |_, decision, kind| {
            if kind != PolicyDecisionType::NavigationAction {
                return false;
            }
            let Some(action) = decision
                .downcast_ref::<NavigationPolicyDecision>()
                .and_then(|d| d.navigation_action())
            else {
                return false;
            };
            let uri = action.request().and_then(|r| r.uri()).map(|u| u.to_string()).unwrap_or_default();
            let clicked = action.is_user_gesture() && action.navigation_type() == NavigationType::LinkClicked;
            let seek = uri.strip_prefix(crate::ai::SEEK_PREFIX).and_then(|s| s.parse::<u64>().ok());
            let button = Action::from_uri(&uri);
            // What loads the panel itself goes through.
            if !clicked && seek.is_none() && button.is_none() {
                return false;
            }
            decision.ignore();
            if clicked && (seek.is_some() || button.is_some()) {
                let (m, t) = (m.clone(), t.clone());
                glib::idle_add_local_once(move || {
                    if let (Some(m), Some(t)) = (m.upgrade(), t.upgrade()) {
                        m.run_panel_action(&t, seek, button);
                    }
                });
            }
            true
        });
    }

    fn run_panel_action(&self, tab: &Rc<Tab>, seek: Option<u64>, button: Option<Action>) {
        if let (Some(seconds), Some(wv)) = (seek, tab.webview()) {
            glib::spawn_future_local(async move {
                let script = crate::ai::seek_script(seconds);
                if let Err(e) = wv.evaluate_javascript_future(&script, Some(crate::ai::CAPTIONS_WORLD), None).await {
                    eprintln!("[video] could not move the video: {e}");
                }
                // So that the keys control the video again.
                wv.grab_focus();
            });
        }
        match button {
            Some(Action::Retry) => {
                let page = tab.panel_page.borrow().clone();
                let Some(key) = crate::ai::video_key(&page) else { return };
                // Once at a time: a second click finds it running.
                if self.summaries.borrow().contains_key(&key) || tab.captions.borrow().is_none() {
                    return;
                }
                let job = self.new_job(&key, &crate::ai::video_starting(""), tab);
                show_job(&job, &key, &job.borrow().html.clone());
                self.run_video(tab, &job, &key);
            }
            Some(Action::OpenHetairos) => {
                glib::spawn_future_local(async move {
                    if let Err(e) = crate::ai::hetairos::show_window().await {
                        eprintln!("[video] cannot open Hetairos: {e:?}");
                    }
                });
            }
            None => {}
        }
    }

    // ── Modo lectura ────────────────────────────────────────────────────────────

    /// Entra al modo lectura de la página actual o, si ya está en él, vuelve a la original.
    fn toggle_reader(&self, tab: &Rc<Tab>) {
        let Some(wv) = tab.webview() else { return };
        let Some(uri) = wv.uri().map(|u| u.to_string()) else { return };
        if uri == reader::PAGE {
            // The address bar still holds the page being read; going back in the history is not
            // reliable, since the reader page may have replaced its entry.
            let original = tab.url_entry.text().to_string();
            if original.is_empty() {
                wv.go_back();
            } else {
                wv.load_uri(&original);
            }
            return;
        }
        if !is_restorable(&uri) || uri.starts_with("file://") {
            return;
        }
        glib::spawn_future_local(async move {
            let json = match wv.evaluate_javascript_future(reader::SCRIPT, Some(reader::WORLD), None).await {
                Ok(v) => v.to_str().to_string(),
                Err(e) => {
                    eprintln!("[reader] extraction failed: {e}");
                    String::new()
                }
            };
            // Si la persona navegó mientras se extraía, el resultado ya no corresponde.
            if wv.uri().is_none_or(|u| u != uri) {
                return;
            }
            let html = match reader::parse(&json) {
                Some(article) => reader::render(&article),
                None => reader::render_failure(&uri),
            };
            wv.load_html(&html, Some(reader::PAGE));
        });
    }

    // ── Find and zoom ───────────────────────────────────────────────────────────

    pub fn open_find(&self) {
        let tab = self.active_view();
        if let Some(wv) = tab.webview() {
            tab.find.open(&wv);
        }
    }

    pub fn find_step(&self, forward: bool) {
        let tab = self.active_view();
        if tab.find.is_open() {
            tab.find.step(forward);
        } else {
            self.open_find();
        }
    }

    /// Saves a change of the settings dialog and applies it to what is open.
    pub fn change_settings(&self, change: impl FnOnce(&mut crate::settings::Preferences)) {
        self.settings.change(change);
        self.settings.apply_web(&self.shared.settings);
        self.settings.apply_interface();
        let preferences = self.settings.get();
        self.zoom.set_default(preferences.zoom);
        self.home.set_ai_enabled(preferences.ai_enabled);
        for tab in self.tabs.borrow().iter() {
            tab.set_ai_enabled(preferences.ai_enabled);
            let Some(wv) = tab.webview() else { continue };
            let site = wv.uri().and_then(|u| zoom::site(&u));
            wv.set_zoom_level(self.zoom.level(site.as_deref()));
            tab.show_zoom(wv.zoom_level(), self.zoom.default_level());
        }
    }

    /// Zooms the visible page one step, or back to the default when `zoom_in` is `None`.
    pub fn zoom(&self, zoom_in: Option<bool>) {
        if let Some(wv) = self.active_view().webview() {
            self.zoom_view(&wv, zoom_in);
        }
    }

    fn zoom_view(&self, wv: &WebView, zoom_in: Option<bool>) {
        let level = zoom_in.map_or_else(|| self.zoom.default_level(), |z| zoom::step(wv.zoom_level(), z));
        wv.set_zoom_level(level);
        let Some(site) = wv.uri().and_then(|u| zoom::site(&u)) else { return };
        self.zoom.set(&site, level);
        // The level belongs to the site: other open tabs on it follow.
        for other in self.tabs.borrow().iter().filter_map(|t| t.webview()) {
            if other.uri().and_then(|u| zoom::site(&u)).as_ref() == Some(&site) {
                other.set_zoom_level(level);
            }
        }
    }

    fn watch_zoom(&self, wv: &WebView, tab: &Rc<Tab>) {
        let m = self.weak.clone();
        wv.connect_load_changed(move |wv, event| {
            if event != LoadEvent::Committed {
                return;
            }
            if let Some(m) = m.upgrade() {
                let site = wv.uri().and_then(|u| zoom::site(&u));
                wv.set_zoom_level(m.zoom.level(site.as_deref()));
            }
        });
        let (t, m) = (Rc::downgrade(tab), self.weak.clone());
        wv.connect_zoom_level_notify(move |wv| {
            if let (Some(t), Some(m)) = (t.upgrade(), m.upgrade()) {
                t.show_zoom(wv.zoom_level(), m.zoom.default_level());
            }
        });
        // Ctrl + wheel, which WebKitGTK leaves to the application.
        let scroll = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE,
        );
        scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (m, view) = (self.weak.clone(), wv.downgrade());
        scroll.connect_scroll(move |scroll, _, dy| {
            if !scroll.current_event_state().contains(gtk::gdk::ModifierType::CONTROL_MASK) {
                return glib::Propagation::Proceed;
            }
            if let (true, Some(m), Some(wv)) = (dy != 0.0, m.upgrade(), view.upgrade()) {
                m.zoom_view(&wv, Some(dy < 0.0));
            }
            glib::Propagation::Stop
        });
        wv.add_controller(scroll);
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
        self.tab_view.connect_page_detached(move |_, page, position| {
            if let Some(m) = weak.upgrade() {
                if let Some(tab) = m.find_by_page(page) {
                    m.remember_closed(&tab, position);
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
        // While restoring, the tab view selects the first page on its own: it must stay asleep.
        if self.session_state.restoring.get() {
            return;
        }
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
        if let Some(page) = tab.page.borrow().as_ref() {
            page.set_needs_attention(false);
        }
        if tab.has_content() {
            self.ensure_live(&tab);
        }
        self.bus.emit(TabEvent::Selected(tab.id));
    }

    /// Conecta las entradas y botones de la pestaña (no dependen del WebView).
    fn wire(&self, tab: &Rc<Tab>) {
        let (weak_m, weak_t) = (self.weak.clone(), Rc::downgrade(tab));

        // Before the activate handler: choosing a suggestion takes Enter.
        {
            let (m, t) = (weak_m.clone(), weak_t.clone());
            Suggester::attach(&tab.url_entry, self.places.clone(), tab.quiet.clone(), move |url| {
                if let (Some(m), Some(t)) = (m.upgrade(), t.upgrade()) {
                    m.submit_url(&t, url);
                }
            });
        }
        {
            let (m, t) = (weak_m.clone(), weak_t.clone());
            tab.url_entry.connect_activate(move |e| {
                if std::env::var_os("CETRO_DEBUG").is_some() {
                    eprintln!("[ui] url_entry activate: {:?}", e.text());
                }
                if let (Some(m), Some(t)) = (m.upgrade(), t.upgrade()) {
                    m.submit_url(&t, &e.text());
                }
            });
        }
        {
            let (m, t) = (weak_m.clone(), weak_t.clone());
            tab.ai_entry.connect_activate(move |ask| {
                if let (Some(m), Some(t)) = (m.upgrade(), t.upgrade()) {
                    m.submit_ai(&t, &ask.text());
                }
            });
        }
        {
            let t = weak_t.clone();
            tab.speak.connect_clicked(move |button| {
                if let Some(t) = t.upgrade() {
                    toggle_speech(&t, button);
                }
            });
        }
        {
            let t = weak_t.clone();
            tab.side_close.connect_clicked(move |_| {
                if let Some(t) = t.upgrade() {
                    t.hide_side();
                }
            });
        }
        {
            let (m, t) = (weak_m.clone(), weak_t.clone());
            tab.summarize.connect_clicked(move |_| {
                if let (Some(m), Some(t)) = (m.upgrade(), t.upgrade()) {
                    m.summarize_video(&t);
                }
            });
        }
        {
            let (m, t) = (weak_m.clone(), weak_t.clone());
            tab.reader.connect_clicked(move |_| {
                if let (Some(m), Some(t)) = (m.upgrade(), t.upgrade()) {
                    m.toggle_reader(&t);
                }
            });
        }
        {
            let (m, t) = (weak_m.clone(), weak_t.clone());
            tab.star.connect_clicked(move |_| {
                if let (Some(m), Some(t)) = (m.upgrade(), t.upgrade()) {
                    m.toggle_bookmark(&t);
                }
            });
        }
        {
            let (m, t) = (weak_m.clone(), weak_t.clone());
            tab.zoom.connect_clicked(move |_| {
                if let (Some(m), Some(wv)) = (m.upgrade(), t.upgrade().and_then(|t| t.webview())) {
                    m.zoom_view(&wv, None);
                }
            });
        }
        for (btn, action) in [
            (&tab.back, WebView::go_back as fn(&WebView)),
            (&tab.forward, WebView::go_forward),
            (&tab.reload, reload_or_stop),
        ] {
            let t = weak_t.clone();
            btn.connect_clicked(move |_| {
                if let Some(wv) = t.upgrade().and_then(|t| t.webview()) {
                    action(&wv);
                }
            });
        }
    }

    // ── Navigation ──────────────────────────────────────────────────────────────

    /// Applies `action` to the visible page, if there is one.
    pub fn navigate(&self, action: fn(&WebView)) {
        if let Some(wv) = self.active_view().webview() {
            action(&wv);
        }
    }

    /// Progress bar and the side buttons of the mouse.
    fn watch_navigation(&self, wv: &WebView, tab: &Rc<Tab>) {
        let t = Rc::downgrade(tab);
        let show = move |wv: &WebView| {
            if let Some(t) = t.upgrade() {
                t.show_loading(wv.is_loading(), wv.estimated_load_progress());
            }
        };
        wv.connect_estimated_load_progress_notify(show.clone());
        wv.connect_is_loading_notify(show);

        // Buttons 8 and 9 are back and forward; WebKitGTK leaves them to the application.
        let click = gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
        let view = wv.downgrade();
        click.connect_pressed(move |gesture, _, _, _| {
            let Some(wv) = view.upgrade() else { return };
            match gesture.current_button() {
                8 => wv.go_back(),
                9 => wv.go_forward(),
                _ => return,
            }
            gesture.set_state(gtk::EventSequenceState::Claimed);
        });
        wv.add_controller(click);
    }

    // ── History ─────────────────────────────────────────────────────────────────

    /// Writes the page on screen to the history, once per visit and only if it was served.
    fn record_visit(&self, wv: &WebView, tab: &Tab) {
        let Some(uri) = wv.uri().map(|u| u.to_string()) else { return };
        if !(uri.starts_with("http://") || uri.starts_with("https://")) || *tab.recorded.borrow() == uri {
            return;
        }
        // Our error pages and failed responses have no successful status.
        let status = wv.main_resource().and_then(|r| r.response()).map_or(0, |r| r.status_code());
        if !(200..400).contains(&status) {
            return;
        }
        let visit = if tab.typed.take() { Visit::Typed } else { Visit::Followed };
        let title = wv.title().unwrap_or_default();
        self.places.record(&uri, &title, visit, places::now());
        tab.recorded.replace(uri);
    }

    pub fn bookmark_current(&self) {
        self.toggle_bookmark(&self.active_view());
    }

    fn toggle_bookmark(&self, tab: &Tab) {
        let Some(wv) = tab.webview() else { return };
        let Some(uri) = wv.uri().map(|u| u.to_string()).filter(|u| is_restorable(u)) else { return };
        if self.places.is_bookmarked(&uri) {
            self.places.remove_bookmark(&uri);
        } else {
            let title = wv.title().unwrap_or_default();
            self.places.add_bookmark(&uri, &title, places::now());
        }
        self.refresh_stars();
    }

    /// The same address can be open in several tabs.
    fn refresh_stars(&self) {
        for tab in self.tabs.borrow().iter() {
            let uri = tab.webview().and_then(|wv| wv.uri());
            tab.show_bookmarked(uri.is_some_and(|u| self.places.is_bookmarked(&u)));
        }
    }

    /// Opens `url` in a new tab.
    pub fn open_address(&self, url: &str) {
        let tab = self.open(None, true);
        self.submit_url(&tab, url);
    }

    /// The window of saved data, on the section `shown`.
    pub fn open_library(&self, parent: &gtk::Window, shown: &str) {
        let sections = vec![self.bookmarks_section(), self.history_section(), self.passwords_section()];
        library::open(Some(parent), sections, shown);
    }

    fn passwords_section(&self) -> library::Section {
        let (load, remove, copy) = (self.passwords.clone(), self.passwords.clone(), self.passwords.clone());
        library::Section {
            name: "passwords",
            title: tr("Passwords"),
            load: Box::new(move |filter: &str, show: library::Show| {
                let (passwords, filter) = (load.clone(), filter.to_lowercase());
                glib::spawn_future_local(async move {
                    let saved = passwords.logins(None).await.into_iter().map(|(origin, username)| library::Item {
                        title: if username.is_empty() { tr("(no username)") } else { username.clone() },
                        detail: format!("{origin} · {}", tr("click to copy the password")),
                        key: format!("{origin}\n{username}"),
                    });
                    let never = passwords.never_saved().into_iter().map(|origin| library::Item {
                        title: tr("Never save"),
                        detail: origin.clone(),
                        key: format!("never\n{origin}"),
                    });
                    let matches = |i: &library::Item| {
                        filter.is_empty() || format!("{} {}", i.title, i.detail).to_lowercase().contains(&filter)
                    };
                    show(saved.chain(never).filter(matches).collect());
                });
            }),
            remove: Box::new(move |key: &str| match key.split_once('\n') {
                Some(("never", origin)) => remove.offer_again(origin),
                Some((origin, username)) => remove.forget(origin, username),
                None => {}
            }),
            activate: Box::new(move |key: &str| {
                if let Some((origin, username)) = key.split_once('\n').filter(|(o, _)| *o != "never") {
                    copy.copy(origin.to_string(), username.to_string());
                }
            }),
            clear: None,
        }
    }

    fn bookmarks_section(&self) -> library::Section {
        let (places, remove) = (self.places.clone(), self.weak.clone());
        let weak = self.weak.clone();
        library::Section {
            name: "bookmarks",
            title: tr("Bookmarks"),
            load: Box::new(move |filter: &str, show: library::Show| {
                show(places.bookmarks(filter).into_iter().map(item).collect())
            }),
            remove: Box::new(move |url: &str| {
                if let Some(m) = remove.upgrade() {
                    m.places.remove_bookmark(url);
                    m.refresh_stars();
                }
            }),
            activate: Box::new(move |url: &str| {
                if let Some(m) = weak.upgrade() {
                    m.open_address(url);
                }
            }),
            clear: None,
        }
    }

    fn history_section(&self) -> library::Section {
        let (places, remove, clear) = (self.places.clone(), self.places.clone(), self.places.clone());
        let weak = self.weak.clone();
        library::Section {
            name: "history",
            title: tr("History"),
            load: Box::new(move |filter: &str, show: library::Show| {
                show(places.recent(filter, 500).into_iter().map(item).collect())
            }),
            remove: Box::new(move |url: &str| remove.forget(url)),
            activate: Box::new(move |url: &str| {
                if let Some(m) = weak.upgrade() {
                    m.open_address(url);
                }
            }),
            clear: Some((tr("Clear all history"), Box::new(move || clear.clear()))),
        }
    }

    // ── Saved logins ────────────────────────────────────────────────────────────

    /// Offers the logins saved for the site once its page is there.
    fn watch_logins(&self, wv: &WebView, tab: &Rc<Tab>) {
        let (passwords, t) = (self.passwords.clone(), Rc::downgrade(tab));
        wv.connect_load_changed(move |wv, event| {
            let Some(tab) = t.upgrade() else { return };
            match event {
                LoadEvent::Committed => tab.logins.set_visible(false),
                LoadEvent::Finished => {
                    let Some(origin) = wv.uri().and_then(|u| permissions::secure_origin(&u)) else { return };
                    let (passwords, wv, t) = (passwords.clone(), wv.clone(), Rc::downgrade(&tab));
                    glib::spawn_future_local(async move {
                        let logins = passwords.logins(Some(&origin)).await;
                        let current = wv.uri().and_then(|u| permissions::secure_origin(&u));
                        if let Some(tab) = t.upgrade().filter(|_| current.as_deref() == Some(origin.as_str())) {
                            show_logins(&tab, &passwords, &wv, logins);
                        }
                    });
                }
                _ => {}
            }
        });
    }

    // ── Permissions ─────────────────────────────────────────────────────────────

    fn watch_permissions(&self, wv: &WebView, tab: &Rc<Tab>) {
        let (store, t) = (self.permissions.clone(), Rc::downgrade(tab));
        wv.connect_permission_request(move |wv, request| {
            let Some(tab) = t.upgrade() else { return false };
            let uri = wv.uri().unwrap_or_default();
            let (handled, asked) = tab.permissions.request(request, &uri, &store);
            // A question in a tab out of sight is pointed out in the tab bar.
            if let Some(page) = tab.page.borrow().as_ref().filter(|p| asked && !p.is_selected()) {
                page.set_needs_attention(true);
            }
            handled
        });
        let store = self.permissions.clone();
        wv.connect_query_permission_state(move |_, query| {
            let (Some(origin), Some(name)) = (query.security_origin(), query.name()) else { return false };
            query.finish(store.state(&origin.to_str(), &name));
            true
        });
        let t = Rc::downgrade(tab);
        wv.connect_load_changed(move |_, event| {
            if let (LoadEvent::Committed, Some(t)) = (event, t.upgrade()) {
                t.permissions.cancel();
            }
        });
    }

    /// Forgets what was answered to the site on screen and loads it again.
    pub fn forget_site_permissions(&self) {
        let Some(wv) = self.active_view().webview() else { return };
        let Some(origin) = wv.uri().and_then(|u| permissions::secure_origin(&u)) else { return };
        self.permissions.forget(&origin);
        wv.reload();
    }

    /// Detecta si la instancia elegida falla (error de red, TLS o HTTP) para probar otra.
    /// Una página de desafío servida con 200 no se distingue de unos resultados.
    fn watch_search(&self, wv: &WebView, tab: &Rc<Tab>) {
        let (m, t) = (self.weak.clone(), Rc::downgrade(tab));
        wv.connect_decide_policy(move |_, decision, kind| {
            if kind != PolicyDecisionType::Response {
                return false;
            }
            let Some(d) = decision.downcast_ref::<ResponsePolicyDecision>() else { return false };
            let Some(response) = d.response() else { return false };
            if !d.is_main_frame_main_resource() || response.status_code() < 400 {
                return false;
            }
            let (Some(m), Some(t)) = (m.upgrade(), t.upgrade()) else { return false };
            let uri = response.uri().unwrap_or_default();
            if !m.search_load_failed(&t, &uri) {
                return false;
            }
            decision.ignore();
            true
        });
        let (m, t) = (self.weak.clone(), Rc::downgrade(tab));
        wv.connect_load_failed(move |_, _, uri, error| {
            // Cancelar o ignorar una carga no es un fallo de la instancia.
            if error.matches(NetworkError::Cancelled)
                || error.matches(PolicyError::FrameLoadInterruptedByPolicyChange)
            {
                return false;
            }
            match (m.upgrade(), t.upgrade()) {
                (Some(m), Some(t)) => m.search_load_failed(&t, uri),
                _ => false,
            }
        });
        let (m, t) = (self.weak.clone(), Rc::downgrade(tab));
        wv.connect_load_failed_with_tls_errors(move |_, uri, _, _| {
            match (m.upgrade(), t.upgrade()) {
                (Some(m), Some(t)) => m.search_load_failed(&t, uri),
                _ => false,
            }
        });
        let (m, t) = (self.weak.clone(), Rc::downgrade(tab));
        wv.connect_load_changed(move |wv, event| {
            if event != LoadEvent::Finished {
                return;
            }
            if let (Some(m), Some(t)) = (m.upgrade(), t.upgrade()) {
                m.check_search_page(&t, wv, false);
            }
        });
    }

    /// Judges the page of the instance chosen for the search in course. `last_chance` is the
    /// second look at a page that was not showing results.
    fn check_search_page(&self, tab: &Rc<Tab>, wv: &WebView, last_chance: bool) {
        let pending = tab.search.borrow().as_ref().and_then(|s| Some((s.serial, s.instance.clone()?, s.query.clone())));
        let Some((serial, base, query)) = pending else { return };
        if !wv.uri().is_some_and(|uri| uri.starts_with(&base)) {
            return;
        }
        let (m, t, wv) = (self.weak.clone(), Rc::downgrade(tab), wv.clone());
        glib::spawn_future_local(async move {
            let json = wv
                .evaluate_javascript_future(search::EXTRACT_SCRIPT, Some(search::EXTRACT_WORLD), None)
                .await
                .map(|v| v.to_str().to_string())
                .unwrap_or_default();
            let (Some(m), Some(t)) = (m.upgrade(), t.upgrade()) else { return };
            // The person may have asked for something else, or the instance may be gone already.
            let current = |t: &Tab| t.search.borrow().as_ref().is_some_and(|s| s.serial == serial && s.instance.as_ref() == Some(&base));
            if !current(&t) {
                return;
            }
            match search::judge(&json, &query) {
                Verdict::Results | Verdict::Captcha => {
                    t.search.replace(None);
                }
                Verdict::Useless => m.skip_instance(&t),
                Verdict::Empty => m.empty_answer(&t),
                Verdict::NotResults if last_chance => m.skip_instance(&t),
                Verdict::NotResults => {
                    let (m, t, wv) = (m.weak.clone(), Rc::downgrade(&t), wv.downgrade());
                    glib::timeout_add_local_once(SEARCH_GRACE, move || {
                        let (Some(m), Some(t), Some(wv)) = (m.upgrade(), t.upgrade(), wv.upgrade()) else { return };
                        let same = t.search.borrow().as_ref().is_some_and(|s| s.serial == serial && s.instance.as_ref() == Some(&base));
                        // A load in course is judged when it ends.
                        if same && !wv.is_loading() {
                            m.check_search_page(&t, &wv, true);
                        }
                    });
                }
            }
        });
    }

    // ── Downloads ───────────────────────────────────────────────────────────────

    /// Saves responses that are attachments or that WebKit cannot show.
    fn watch_downloads(&self, wv: &WebView) {
        wv.connect_decide_policy(|_, decision, kind| {
            if kind != PolicyDecisionType::Response {
                return false;
            }
            let Some(d) = decision.downcast_ref::<ResponsePolicyDecision>() else { return false };
            let Some(response) = d.response() else { return false };
            let disposition = response.http_headers().and_then(|h| h.one("Content-Disposition"));
            if !downloads::policy::wants_download(
                response.status_code(),
                d.is_mime_type_supported(),
                disposition.as_deref(),
            ) {
                return false;
            }
            decision.download();
            true
        });
    }

    /// A tab whose only purpose was a download would stay blank: close it, or put it back to the hero.
    fn watch_download_tabs(&self) {
        let weak = self.weak.clone();
        self.shared.session.connect_download_started(move |_, download| {
            let Some(wv) = download.web_view() else { return };
            if wv.back_forward_list().is_some_and(|l| l.current_item().is_some()) {
                return;
            }
            let weak = weak.clone();
            // Outside WebKit's signal before dropping the view.
            glib::idle_add_local_once(move || {
                let Some(m) = weak.upgrade() else { return };
                let tab = m.tabs.borrow().iter().find(|t| t.webview().as_ref() == Some(&wv)).cloned();
                let Some(tab) = tab else { return };
                let Some(page) = tab.page.borrow().clone() else { return };
                if std::env::var_os("CETRO_DEBUG").is_some() {
                    eprintln!("[dl] retiring blank tab (opened by page: {})", tab.opened_by_page.get());
                }
                if tab.opened_by_page.get() {
                    m.tab_view.close_page(&page);
                } else {
                    tab.search.replace(None);
                    tab.set_dormant(Snapshot::default());
                    tab.set_address("");
                    page.set_title(&tr("New tab"));
                    page.set_loading(false);
                }
            });
        });
    }

    /// Construye un WebView con los recursos compartidos y lo conecta a su pestaña.
    fn build_webview(&self, tab: &Rc<Tab>, related: Option<&WebView>) -> WebView {
        // Its own: scripts and filters differ between tabs (blocker pauses).
        let content = UserContentManager::new();
        self.passwords.watch(&content);
        let b = WebView::builder()
            .user_content_manager(&content)
            .settings(&self.shared.settings);
        // A related view shares the other's network session and rejects being given one.
        let b = match related {
            Some(r) => b.related_view(r),
            None => b.network_session(&self.shared.session),
        };
        let wv = b.build();
        self.blocker.attach(&wv, &content, tab.id);
        {
            // The player asks for its captions with whatever proof the site wants: they are read from there.
            let t = Rc::downgrade(tab);
            wv.connect_resource_load_started(move |_, resource, _| {
                let Some(uri) = resource.uri().map(|u| u.to_string()).filter(|u| crate::ai::is_captions_url(u)) else {
                    return;
                };
                let t = t.clone();
                resource.connect_finished(move |resource| {
                    glib::spawn_future_local(capture_captions(resource.clone(), uri.clone(), t.clone()));
                });
            });
        }

        let (weak_m, weak_t) = (self.weak.clone(), Rc::downgrade(tab));

        {
            let (m, t) = (weak_m.clone(), weak_t.clone());
            wv.connect_uri_notify(move |wv| {
                if let (Some(m), Some(t), Some(uri)) = (m.upgrade(), t.upgrade(), wv.uri()) {
                    // En las páginas de estado la barra conserva la consulta; en el modo lectura, la URL original.
                    if uri != SEARCH_PAGE && uri != reader::PAGE {
                        t.set_address(&uri);
                    }
                    t.set_reading(uri == reader::PAGE);
                    t.show_bookmarked(m.places.is_bookmarked(&uri));
                    t.set_video_page(crate::ai::is_video_page(&uri));
                    // The summary is of one video: it closes when the tab goes to another page.
                    if t.side_view().is_some() && without_fragment(&uri) != without_fragment(&t.panel_page.borrow()) {
                        t.hide_side();
                    }
                    // Pages that change their address without loading (single-page apps).
                    if !wv.is_loading() {
                        m.record_visit(wv, &t);
                    }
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
                    let untitled = tr("Untitled");
                    p.set_title(if title.is_empty() { &untitled } else { &title });
                }
                if let Some(uri) = wv.uri().filter(|u| t.recorded.borrow().as_str() == u.as_str()) {
                    m.places.set_title(&uri, &title);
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
            let (m, t) = (weak_m.clone(), weak_t.clone());
            wv.connect_load_changed(move |wv, event| {
                // The history is complete once the page has loaded.
                if let (LoadEvent::Finished, Some(m)) = (event, m.upgrade()) {
                    m.session_changed();
                    if let Some(t) = t.upgrade() {
                        m.record_visit(wv, &t);
                    }
                }
                if let Some(t) = t.upgrade() {
                    t.back.set_sensitive(wv.can_go_back());
                    t.forward.set_sensitive(wv.can_go_forward());
                }
            });
        }
        self.watch_search(&wv, tab);
        self.watch_actions(&wv, tab);
        self.watch_downloads(&wv);
        self.watch_zoom(&wv, tab);
        self.watch_navigation(&wv, tab);
        watch_fullscreen(&wv, tab);
        // After the search: a failed instance is replaced instead of shown.
        watch_errors(&wv);
        tab.find.attach(&wv);
        self.watch_logins(&wv, tab);
        self.watch_permissions(&wv, tab);
        // Diagnóstico (CETRO_DEBUG=1): eventos de carga y caídas del proceso web.
        if std::env::var_os("CETRO_DEBUG").is_some() {
            wv.connect_load_changed(|wv, ev| {
                eprintln!("[wk] load_changed {ev:?} uri={:?}", wv.uri());
            });
            wv.connect_load_failed(|_, ev, uri, err| {
                eprintln!("[wk] load_failed {ev:?} {uri}: {err}");
                false
            });
            wv.connect_web_process_terminated(|_, r| eprintln!("[wk] web process terminated: {r:?}"));
            wv.connect_estimated_load_progress_notify(|wv| {
                eprintln!("[wk] progress {:.0}%", wv.estimated_load_progress() * 100.0);
            });
        }
        // target=_blank / window.open: nueva pestaña con vista relacionada (comparte proceso y opener).
        {
            let m = weak_m;
            wv.connect_create(move |parent, _nav| {
                let m = m.upgrade()?;
                let tab = m.open(None, true);
                tab.opened_by_page.set(true);
                let view = m.build_webview(&tab, Some(parent));
                tab.set_live(&view);
                Some(view.upcast())
            });
        }
        wv
    }
}

/// While a page is full screen only the page is shown. WebKit makes the window full screen.
fn watch_fullscreen(wv: &WebView, tab: &Rc<Tab>) {
    let full = Rc::new(Cell::new(false));
    let show_bars = {
        let tab = Rc::downgrade(tab);
        move |wv: &WebView, show: bool| {
            if let Some(toolbar) = wv.ancestor(adw::ToolbarView::static_type()).and_downcast::<adw::ToolbarView>() {
                toolbar.set_reveal_top_bars(show);
            }
            if let Some(t) = tab.upgrade() {
                t.show_inputs(show);
            }
        }
    };
    let (flag, bars) = (full.clone(), show_bars.clone());
    wv.connect_enter_fullscreen(move |wv| {
        flag.set(true);
        bars(wv, false);
        false
    });
    let (flag, bars) = (full.clone(), show_bars.clone());
    wv.connect_leave_fullscreen(move |wv| {
        flag.set(false);
        bars(wv, true);
        false
    });
    // Changing or closing the tab takes the page off screen without leaving full screen.
    wv.connect_unmap(move |wv| {
        if full.replace(false) {
            show_bars(wv, true);
            if let Some(window) = wv.root().and_downcast::<gtk::Window>() {
                window.unfullscreen();
            }
            wv.evaluate_javascript("document.exitFullscreen()", None, None, gio::Cancellable::NONE, |_| {});
        }
    });
}

fn reload_or_stop(wv: &WebView) {
    if wv.is_loading() {
        wv.stop_loading();
    } else {
        wv.reload();
    }
}

/// Shows our own page when a load fails or the web process dies.
fn watch_errors(wv: &WebView) {
    wv.connect_load_failed(|wv, _, uri, error| {
        // Cancelled, turned into a download or taken over by a media player: not failures.
        if error.matches(NetworkError::Cancelled)
            || error.matches(PolicyError::FrameLoadInterruptedByPolicyChange)
            || error.matches(MediaError::Load)
        {
            return false;
        }
        let page = ErrorPage { title: tr("Could not open the page"), detail: error.message().to_string() };
        wv.load_alternate_html(&errors::render(&page, uri), uri, None);
        true
    });
    wv.connect_load_failed_with_tls_errors(|wv, uri, _, flags| {
        let page = ErrorPage {
            title: tr("The connection is not secure"),
            detail: trf(
                "The site's certificate {problems}. Nothing has been sent.",
                &[("problems", &errors::certificate_problems(flags))],
            ),
        };
        wv.load_alternate_html(&errors::render(&page, uri), uri, None);
        true
    });
    wv.connect_web_process_terminated(|wv, reason| {
        let detail = match reason {
            WebProcessTerminationReason::TerminatedByApi => return,
            WebProcessTerminationReason::ExceededMemoryLimit => tr("The page was using too much memory."),
            _ => tr("The process showing the page has closed."),
        };
        let uri = wv.uri().map(|u| u.to_string()).unwrap_or_default();
        let page = ErrorPage { title: tr("The page has crashed"), detail };
        wv.load_alternate_html(&errors::render(&page, &uri), &uri, None);
    });
}

/// Tells each new web process what was already answered, so `Notification.permission` is right.
fn announce_notification_permissions(store: Rc<permissions::Store>) {
    let Some(context) = webkit6::WebContext::default() else { return };
    context.connect_initialize_notification_permissions(move |context| {
        let (allowed, blocked) = store.origins(permissions::Kind::Notifications);
        let parse = |origins: Vec<String>| -> Vec<SecurityOrigin> {
            origins.iter().map(|o| SecurityOrigin::for_uri(o)).collect()
        };
        let (allowed, blocked) = (parse(allowed), parse(blocked));
        context.initialize_notification_permissions(
            &allowed.iter().collect::<Vec<_>>(),
            &blocked.iter().collect::<Vec<_>>(),
        );
    });
}

fn item(place: Place) -> library::Item {
    let title = if place.title.is_empty() { place.url.clone() } else { place.title };
    library::Item { title, detail: place.url.clone(), key: place.url }
}

/// Draws what the AI writes on the tab, while it still shows its page: if the tab was closed,
/// put to sleep or went elsewhere, nobody wants it any more and the answer is `false`.
fn ai_page_sink(tab: Weak<Tab>) -> impl Fn(&str) -> bool {
    move |html: &str| {
        let wv = tab.upgrade().and_then(|t| t.webview());
        match wv.filter(|wv| wv.uri().is_some_and(|u| u == AI_PAGE)) {
            Some(wv) => {
                wv.load_html(html, Some(AI_PAGE));
                true
            }
            None => false,
        }
    }
}

/// Keeps the captions the player of `tab` asked for, if `resource` turns out to be some.
async fn capture_captions(resource: WebResource, uri: String, tab: Weak<Tab>) {
    // WebKit does not keep the body of what a script asked for (it hands over a single byte), so
    // the address, which carries the proof the player generated, is asked for again.
    let mut cues = match resource.data_future().await {
        Ok(body) => crate::ai::parse_captions(&body),
        Err(_) => Vec::new(),
    };
    if cues.is_empty() {
        if let Some(body) = crate::ai::download_captions(&uri).await {
            if std::env::var_os("CETRO_DEBUG").is_some() {
                eprintln!("[video] downloaded {} bytes", body.len());
            }
            cues = crate::ai::parse_captions(&body);
        }
    }
    let Some(tab) = tab.upgrade() else { return };
    let Some(page) = tab.webview().and_then(|wv| wv.uri()).map(|u| u.to_string()) else { return };
    if std::env::var_os("CETRO_DEBUG").is_some() {
        eprintln!("[video] {} cues from a caption request", cues.len());
    }
    // The summary page itself is not a video.
    if cues.is_empty() || page == AI_PAGE {
        return;
    }
    tab.captions.replace(Some(crate::ai::Captured { page, title: String::new(), cues }));
}

fn without_fragment(uri: &str) -> &str {
    uri.split('#').next().unwrap_or(uri)
}

/// Adds `tab` to those whose panel follows the summary.
fn watch_job(job: &Rc<RefCell<VideoJob>>, tab: &Rc<Tab>) {
    let mut job = job.borrow_mut();
    job.watchers.retain(|w| w.upgrade().is_some_and(|t| t.id != tab.id));
    job.watchers.push(Rc::downgrade(tab));
}

/// Keeps `html` as the page of the summary and shows it in the panels that are about this video.
fn show_job(job: &Rc<RefCell<VideoJob>>, key: &str, html: &str) {
    job.borrow_mut().html = html.to_string();
    for tab in job.borrow().watchers.iter().filter_map(Weak::upgrade) {
        let same = crate::ai::video_key(&tab.panel_page.borrow()).is_some_and(|k| k == key);
        if let (true, Some(view)) = (same, tab.side_view()) {
            view.load_html(html, Some(PANEL_PAGE));
        }
    }
}

/// Fills the key button of the tab with one entry per saved login.
fn show_logins(tab: &Tab, passwords: &Rc<Passwords>, wv: &WebView, logins: Vec<(String, String)>) {
    tab.logins.set_visible(!logins.is_empty());
    let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let popover = gtk::Popover::builder().child(&list).build();
    for (origin, username) in logins {
        let label = if username.is_empty() { "(sin usuario)" } else { &username };
        let button = gtk::Button::builder().label(label).css_classes(["flat"]).build();
        let (passwords, view, menu) = (passwords.clone(), wv.downgrade(), popover.downgrade());
        button.connect_clicked(move |_| {
            if let Some(menu) = menu.upgrade() {
                menu.popdown();
            }
            if let Some(wv) = view.upgrade() {
                passwords.fill(&wv, origin.clone(), username.clone());
            }
        });
        list.append(&button);
    }
    tab.logins.set_popover(Some(&popover));
}

/// Starts reading the page of `tab` aloud, or stops if something is being read.
fn toggle_speech(tab: &Rc<Tab>, button: &gtk::Button) {
    let speaker = crate::speech::speaker();
    if speaker.is_active() {
        speaker.stop();
        return;
    }
    let Some(wv) = tab.webview() else { return };
    let button = button.clone();
    glib::spawn_future_local(async move {
        let text = match wv
            .evaluate_javascript_future(crate::speech::EXTRACT_SCRIPT, Some(reader::WORLD), None)
            .await
        {
            Ok(v) => v.to_str().to_string(),
            Err(e) => {
                eprintln!("[speech] text extraction failed: {e}");
                String::new()
            }
        };
        speaker.start(&text, &button);
    });
}
