//! Ad and tracker blocker. See docs/bloqueador.md.
//!
//! Two layers: WebKit's own content filters (compiled from public lists with `adblock-rust`) block
//! requests and hide elements; for what those cannot express, the page gets the scriptlets its
//! address calls for. Each tab has its own `UserContentManager`, so it can be paused on its own.

mod compile;
mod lists;
mod scriptlets;
pub mod ui;

use crate::i18n::{tr, trf};
use crate::tabs::TabId;
use adblock::resources::Resource;
use adblock::Engine;
use gtk::{gio, glib};
use lists::{Fetched, Meta, CATALOGUE};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use webkit6::prelude::*;
use webkit6::{
    LoadEvent, UserContentFilter, UserContentFilterStore, UserContentInjectedFrames, UserContentManager,
    UserScript, UserScriptInjectionTime, WebView,
};

pub const PAUSE_MINUTES: u64 = 15;
/// How often expired lists are looked for while the browser is open.
const CHECK_EVERY_SECS: u32 = 3 * 60 * 60;
const SCRIPTLETS_EXPIRY_SECS: u64 = 24 * 60 * 60;
/// Bump to rebuild what is compiled when the way of compiling changes.
const FORMAT: u32 = 2;

#[derive(Debug, Default, PartialEq)]
struct Settings {
    disabled: bool,
    /// Lists the person turned on or off; the rest follow their default.
    lists: BTreeMap<String, bool>,
    paused_sites: BTreeSet<String>,
}

impl Settings {
    fn parse(text: &str) -> Self {
        let v: Value = serde_json::from_str(text).unwrap_or_default();
        Self {
            disabled: v["disabled"].as_bool() == Some(true),
            lists: v["lists"]
                .as_object()
                .map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_bool()?))).collect())
                .unwrap_or_default(),
            paused_sites: v["paused_sites"]
                .as_array()
                .map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect())
                .unwrap_or_default(),
        }
    }

    fn serialize(&self) -> String {
        json!({ "disabled": self.disabled, "lists": self.lists, "paused_sites": self.paused_sites }).to_string()
    }
}

/// The site of an address, as pauses know it. `None` for what is not a web page.
pub fn site(url: &str) -> Option<String> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    let host = glib::Uri::parse(url, glib::UriFlags::NONE).ok()?.host()?.to_lowercase();
    Some(host.strip_prefix("www.").unwrap_or(&host).to_string())
}

struct View {
    tab: TabId,
    wv: glib::WeakRef<WebView>,
    content: UserContentManager,
    /// Generation of the filters now added.
    filters: Cell<Option<u64>>,
    script: RefCell<Option<(String, UserScript)>>,
}

#[derive(Default, Clone)]
pub struct Status {
    pub rules: usize,
    pub updating: bool,
    /// Seconds since the epoch of the last successful compilation; 0 if there is none.
    pub updated_at: u64,
    pub error: Option<String>,
}

pub struct Blocker {
    settings_file: PathBuf,
    custom_file: PathBuf,
    dir: PathBuf,
    store: UserContentFilterStore,
    settings: RefCell<Settings>,
    filters: RefCell<Vec<UserContentFilter>>,
    generation: Cell<u64>,
    engine: RefCell<Option<Engine>>,
    views: RefCell<Vec<Rc<View>>>,
    paused_tabs: RefCell<HashSet<TabId>>,
    paused_until: Cell<Option<Instant>>,
    status: RefCell<Status>,
    /// An update was asked for while one was running.
    again: Cell<bool>,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn log(message: &str) {
    if std::env::var_os("CETRO_DEBUG").is_some() {
        eprintln!("[blocker] {message}");
    }
}

fn read_json(path: PathBuf) -> Value {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

impl Blocker {
    pub fn new(data_dir: PathBuf) -> Rc<Self> {
        let dir = glib::user_cache_dir().join("cetro-browser").join("blocker");
        let compiled = dir.join("compiled");
        if let Err(e) = std::fs::create_dir_all(&compiled).and_then(|()| std::fs::create_dir_all(&data_dir)) {
            eprintln!("[blocker] cannot create its folders: {e}");
        }
        let settings_file = data_dir.join("blocker.json");
        let settings = std::fs::read_to_string(&settings_file).map(|t| Settings::parse(&t)).unwrap_or_default();
        let blocker = Rc::new(Self {
            settings_file,
            custom_file: data_dir.join("blocker-filters.txt"),
            store: UserContentFilterStore::new(&compiled.to_string_lossy()),
            dir,
            settings: RefCell::new(settings),
            filters: Default::default(),
            generation: Cell::new(0),
            engine: Default::default(),
            views: Default::default(),
            paused_tabs: Default::default(),
            paused_until: Cell::new(None),
            status: Default::default(),
            again: Cell::new(false),
        });
        let this = blocker.clone();
        glib::spawn_future_local(async move {
            this.load_compiled().await;
            this.update(false);
        });
        let weak = Rc::downgrade(&blocker);
        glib::timeout_add_seconds_local(CHECK_EVERY_SECS, move || match weak.upgrade() {
            Some(b) => {
                b.update(false);
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        blocker
    }

    // ── Views ────────────────────────────────────────────────────────────────────

    /// Blocks in `wv`, whose content manager is its own.
    pub fn attach(self: &Rc<Self>, wv: &WebView, content: &UserContentManager, tab: TabId) {
        let view = Rc::new(View {
            tab,
            wv: wv.downgrade(),
            content: content.clone(),
            filters: Cell::new(None),
            script: Default::default(),
        });
        {
            let mut views = self.views.borrow_mut();
            views.retain(|v| v.wv.upgrade().is_some());
            views.push(view.clone());
        }
        self.apply(&view, wv.uri().as_deref().unwrap_or_default());
        let (this, view) = (Rc::downgrade(self), Rc::downgrade(&view));
        // Before the response arrives: the filters and the scriptlets of the new page are in place
        // when its document starts.
        wv.connect_load_changed(move |wv, event| {
            if matches!(event, LoadEvent::Started | LoadEvent::Redirected) {
                if let (Some(this), Some(view)) = (this.upgrade(), view.upgrade()) {
                    this.apply(&view, wv.uri().as_deref().unwrap_or_default());
                }
            }
        });
    }

    pub fn is_paused(&self, tab: TabId, url: &str) -> bool {
        !self.enabled()
            || self.paused_for_a_while()
            || self.tab_paused(tab)
            || site(url).is_some_and(|s| self.site_paused(&s))
    }

    fn apply(&self, view: &View, url: &str) {
        let paused = self.is_paused(view.tab, url);
        let wanted = (!paused && !self.filters.borrow().is_empty()).then(|| self.generation.get());
        if view.filters.get() != wanted {
            view.content.remove_all_filters();
            if wanted.is_some() {
                for filter in self.filters.borrow().iter() {
                    view.content.add_filter(filter);
                }
            }
            view.filters.set(wanted);
        }
        let source = if paused { None } else { self.script_for(url) };
        let current = view.script.borrow().as_ref().map(|(s, _)| s.clone());
        if source != current {
            if let Some((_, old)) = view.script.take() {
                view.content.remove_script(&old);
            }
            if let (Some(source), Some(host)) = (source, host(url)) {
                // Limited to the host it was chosen for.
                let allowed = [format!("http://{host}/*"), format!("https://{host}/*")];
                let allowed: Vec<&str> = allowed.iter().map(String::as_str).collect();
                let script = UserScript::new(
                    &source,
                    UserContentInjectedFrames::TopFrame,
                    UserScriptInjectionTime::Start,
                    &allowed,
                    &[],
                );
                view.content.add_script(&script);
                view.script.replace(Some((source, script)));
            }
        }
    }

    fn script_for(&self, url: &str) -> Option<String> {
        site(url)?;
        let script = self.engine.borrow().as_ref()?.url_cosmetic_resources(url).injected_script;
        (!script.is_empty()).then(|| format!("(() => {{\nconst scriptletGlobals = {{}};\n{script}\n}})();"))
    }

    fn apply_all(&self) {
        let views = self.views.borrow().clone();
        for view in views {
            if let Some(wv) = view.wv.upgrade() {
                self.apply(&view, wv.uri().as_deref().unwrap_or_default());
            }
        }
    }

    // ── Pauses and settings ──────────────────────────────────────────────────────

    pub fn enabled(&self) -> bool {
        !self.settings.borrow().disabled
    }

    pub fn set_enabled(self: &Rc<Self>, enabled: bool) {
        self.settings.borrow_mut().disabled = !enabled;
        self.save_settings();
        self.apply_all();
        if enabled {
            self.update(false);
        }
    }

    pub fn site_paused(&self, site: &str) -> bool {
        self.settings.borrow().paused_sites.contains(site)
    }

    pub fn set_site_paused(&self, site: &str, paused: bool) {
        {
            let sites = &mut self.settings.borrow_mut().paused_sites;
            if paused {
                sites.insert(site.to_string());
            } else {
                sites.remove(site);
            }
        }
        self.save_settings();
        self.apply_all();
    }

    pub fn tab_paused(&self, tab: TabId) -> bool {
        self.paused_tabs.borrow().contains(&tab)
    }

    pub fn set_tab_paused(&self, tab: TabId, paused: bool) {
        if paused {
            self.paused_tabs.borrow_mut().insert(tab);
        } else {
            self.paused_tabs.borrow_mut().remove(&tab);
        }
        self.apply_all();
    }

    pub fn paused_for_a_while(&self) -> bool {
        self.paused_until.get().is_some_and(|until| Instant::now() < until)
    }

    pub fn set_paused_for_a_while(self: &Rc<Self>, paused: bool) {
        let wait = Duration::from_secs(PAUSE_MINUTES * 60);
        self.paused_until.set(paused.then(|| Instant::now() + wait));
        self.apply_all();
        if paused {
            let weak = Rc::downgrade(self);
            // A later pause moves the deadline: this one then finds it still running.
            glib::timeout_add_local_once(wait + Duration::from_secs(1), move || {
                if let Some(b) = weak.upgrade() {
                    b.apply_all();
                }
            });
        }
    }

    fn save_settings(&self) {
        if let Err(e) = lists::write_atomic(&self.settings_file, self.settings.borrow().serialize().as_bytes()) {
            eprintln!("[blocker] cannot save the settings: {e}");
        }
    }

    pub fn list_enabled(&self, id: &str) -> bool {
        if let Some(chosen) = self.settings.borrow().lists.get(id) {
            return *chosen;
        }
        let languages: Vec<String> = glib::language_names().iter().map(|l| l.to_string()).collect();
        CATALOGUE.iter().any(|l| l.id == id && l.on_by_default(&languages))
    }

    pub fn custom_filters(&self) -> String {
        std::fs::read_to_string(&self.custom_file).unwrap_or_default()
    }

    /// Saves the chosen lists and the person's own filters, and rebuilds.
    pub fn configure(self: &Rc<Self>, chosen: Vec<(&'static str, bool)>, custom: &str) {
        self.settings.borrow_mut().lists = chosen.into_iter().map(|(id, on)| (id.to_string(), on)).collect();
        self.save_settings();
        if let Err(e) = lists::write_atomic(&self.custom_file, custom.as_bytes()) {
            eprintln!("[blocker] cannot save the filters: {e}");
        }
        self.update(false);
    }

    pub fn status(&self) -> Status {
        self.status.borrow().clone()
    }

    // ── Lists ────────────────────────────────────────────────────────────────────

    async fn load_compiled(&self) {
        let manifest = read_json(self.dir.join("manifest.json"));
        let ids: Vec<String> = manifest["ids"]
            .as_array()
            .map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect())
            .unwrap_or_default();
        let mut filters = Vec::new();
        for id in &ids {
            match self.store.load_future(id).await {
                Ok(filter) => filters.push(filter),
                Err(e) => {
                    log(&format!("cannot load {id}: {e}"));
                    return;
                }
            }
        }
        if filters.is_empty() {
            return;
        }
        let engine = std::fs::read(self.dir.join("engine.bin")).ok().and_then(|bytes| {
            let mut engine = Engine::default();
            engine.deserialize(&bytes).ok().map(|()| engine)
        });
        self.use_compiled(filters, engine);
        let mut status = self.status.borrow_mut();
        status.rules = manifest["rules"].as_u64().unwrap_or(0) as usize;
        status.updated_at = manifest["updated_at"].as_u64().unwrap_or(0);
    }

    fn use_compiled(&self, filters: Vec<UserContentFilter>, mut engine: Option<Engine>) {
        if let Some(engine) = engine.as_mut() {
            let resources: Vec<Resource> = std::fs::read(self.dir.join("resources.json"))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();
            log(&format!("{} scriptlets", resources.len()));
            engine.use_resources(resources);
        }
        self.filters.replace(filters);
        self.engine.replace(engine);
        self.generation.set(self.generation.get() + 1);
        self.apply_all();
    }

    /// Downloads what expired (everything with `force`) and rebuilds if anything changed.
    pub fn update(self: &Rc<Self>, force: bool) {
        if !self.enabled() {
            return;
        }
        if std::mem::replace(&mut self.status.borrow_mut().updating, true) {
            self.again.set(true);
            return;
        }
        let this = self.clone();
        glib::spawn_future_local(async move {
            let mut force = force;
            loop {
                this.again.set(false);
                let result = this.refresh(force).await;
                if let Err(e) = &result {
                    eprintln!("[blocker] {e}");
                }
                this.status.borrow_mut().error = result.err();
                if !this.again.get() {
                    break;
                }
                force = false;
            }
            this.status.borrow_mut().updating = false;
        });
    }

    /// Downloads one list if it is due. A failure keeps the copy there was.
    async fn refresh_list(&self, list: &lists::List, force: bool, metas: &mut Value) -> Result<(), String> {
        let path = self.dir.join("lists").join(format!("{}.txt", list.id));
        let known = path.exists().then(|| Meta::from_json(&metas[list.id]));
        if !force && known.as_ref().is_some_and(|m| !m.expired(now_secs())) {
            return Ok(());
        }
        let fail = |e: String| format!("{}: {e}", list.title);
        let conditional = known.as_ref().filter(|m| !force && !m.includes);
        let meta = match lists::fetch(list.url, conditional).await.map_err(fail)? {
            Fetched::NotModified => Meta { checked_at: now_secs(), ..known.unwrap_or_default() },
            Fetched::New { body, etag, last_modified } => {
                if !lists::looks_like_list(&body) {
                    return Err(fail(tr("the response is not a filter list")));
                }
                let expires_secs = lists::expiry_secs(&body);
                let includes = body.lines().any(|l| l.starts_with("!#include "));
                let body = lists::fetch_includes(list.url, body).await.map_err(fail)?;
                lists::write_atomic(&path, body.as_bytes()).map_err(|e| fail(e.to_string()))?;
                Meta { etag, last_modified, checked_at: now_secs(), expires_secs, includes }
            }
        };
        metas[list.id] = meta.to_json();
        Ok(())
    }

    async fn refresh(&self, force: bool) -> Result<(), String> {
        let meta_file = self.dir.join("meta.json");
        let mut metas = read_json(meta_file.clone());
        if !metas.is_object() {
            metas = json!({});
        }
        let enabled: Vec<&lists::List> = CATALOGUE.iter().filter(|l| self.list_enabled(l.id)).collect();
        let mut errors = Vec::new();
        for list in &enabled {
            if let Err(e) = self.refresh_list(list, force, &mut metas).await {
                errors.push(e);
            }
        }

        let resources = self.dir.join("resources.json");
        let known = Meta::from_json(&metas["scriptlets"]);
        let mut new_resources = false;
        if force || !resources.exists() || now_secs().saturating_sub(known.checked_at) >= SCRIPTLETS_EXPIRY_SECS {
            match scriptlets::load(scriptlets::ENTRY).await {
                Ok(json) => {
                    new_resources = std::fs::read_to_string(&resources).ok().as_deref() != Some(json.as_str());
                    lists::write_atomic(&resources, json.as_bytes()).map_err(|e| e.to_string())?;
                    metas["scriptlets"] = Meta { checked_at: now_secs(), ..Meta::default() }.to_json();
                }
                Err(e) => errors.push(format!("Scriptlets: {e}")),
            }
        }
        lists::write_atomic(&meta_file, metas.to_string().as_bytes()).map_err(|e| e.to_string())?;

        self.rebuild(&enabled, new_resources).await?;
        match errors.is_empty() {
            true => Ok(()),
            false => Err(errors.join("; ")),
        }
    }

    /// Compiles the downloaded lists, unless nothing changed since the last time. The previous
    /// filters stay in use until the new ones are ready.
    async fn rebuild(&self, enabled: &[&lists::List], new_resources: bool) -> Result<(), String> {
        let mut sources = Vec::new();
        for list in enabled {
            if let Ok(text) = std::fs::read_to_string(self.dir.join("lists").join(format!("{}.txt", list.id))) {
                sources.push(compile::Source { text: lists::preprocess(&text), trusted: list.trusted });
            }
        }
        let custom = self.custom_filters();
        if !custom.trim().is_empty() {
            sources.push(compile::Source { text: custom, trusted: true });
        }

        let mut hasher = DefaultHasher::new();
        FORMAT.hash(&mut hasher);
        for source in &sources {
            (&source.text, source.trusted).hash(&mut hasher);
        }
        let fingerprint = hasher.finish();
        let manifest = read_json(self.dir.join("manifest.json"));
        if manifest["fingerprint"].as_u64() == Some(fingerprint) && !self.filters.borrow().is_empty() {
            if new_resources {
                let filters = self.filters.borrow().clone();
                let engine = self.engine.take();
                self.use_compiled(filters, engine);
            }
            return Ok(());
        }
        if sources.is_empty() {
            self.use_compiled(Vec::new(), None);
            self.status.borrow_mut().rules = 0;
            let _ = std::fs::remove_file(self.dir.join("manifest.json"));
            return Ok(());
        }

        let started = Instant::now();
        let compiled = gio::spawn_blocking(move || compile::compile(&sources))
            .await
            .map_err(|_| tr("converting the lists failed"))??;

        let serial = manifest["serial"].as_u64().unwrap_or(0) + 1;
        let mut filters = Vec::new();
        let mut ids = Vec::new();
        for (i, group) in compiled.groups.iter().enumerate() {
            let id = format!("cetro-{serial}-{i}");
            let data = glib::Bytes::from(group.as_bytes());
            let filter = self.store.save_future(&id, &data).await.map_err(|e| trf("WebKit could not compile the filters: {error}", &[("error", &e.to_string())]))?;
            filters.push(filter);
            ids.push(id);
        }

        let updated_at = now_secs();
        let new_manifest = json!({ "ids": ids, "rules": compiled.rules, "fingerprint": fingerprint,
                                   "serial": serial, "updated_at": updated_at });
        lists::write_atomic(&self.dir.join("engine.bin"), &compiled.engine).map_err(|e| e.to_string())?;
        lists::write_atomic(&self.dir.join("manifest.json"), new_manifest.to_string().as_bytes())
            .map_err(|e| e.to_string())?;
        for old in manifest["ids"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let _ = self.store.remove_future(old).await;
        }

        let mut engine = Engine::default();
        let engine = engine.deserialize(&compiled.engine).ok().map(|()| engine);
        self.use_compiled(filters, engine);
        {
            let mut status = self.status.borrow_mut();
            status.rules = compiled.rules;
            status.updated_at = updated_at;
        }
        log(&format!(
            "{} rules in {} groups, ready in {:.1} s",
            compiled.rules,
            ids.len(),
            started.elapsed().as_secs_f32()
        ));
        Ok(())
    }
}

/// The host as written in the address, for URL patterns.
fn host(url: &str) -> Option<String> {
    glib::Uri::parse(url, glib::UriFlags::NONE).ok()?.host().map(|h| h.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip_and_junk_is_ignored() {
        let mut settings = Settings { disabled: true, ..Settings::default() };
        settings.lists.insert("cookies".into(), true);
        settings.paused_sites.insert("example.org".into());
        assert_eq!(Settings::parse(&settings.serialize()), settings);
        assert_eq!(Settings::parse("not json"), Settings::default());
    }

    #[test]
    fn a_site_is_the_host_of_a_web_address() {
        assert_eq!(site("https://WWW.Example.org/a?b").as_deref(), Some("example.org"));
        assert_eq!(site("http://sub.example.org:8080/").as_deref(), Some("sub.example.org"));
        assert_eq!(site("cetro://ai/"), None);
        assert_eq!(site("about:blank"), None);
    }
}
