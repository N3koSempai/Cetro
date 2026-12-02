//! Download manager (see docs/descargas.md). Engine: `WebKitDownload`, which can only cancel.
//! It tracks every download of the shared `NetworkSession`, applies the rules in `policy`
//! and keeps the list on disk.

pub mod policy;
pub mod ui;

use gtk::prelude::*;
use gtk::{gio, glib};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use webkit6::{Download, DownloadError, NetworkSession};

/// Finished entries kept in the list.
const MAX_STORED: usize = 200;
/// Bytes read to guess what a finished file really is.
const SNIFF_BYTES: u64 = 4096;

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Running,
    Done,
    Failed(String),
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub id: u64,
    pub url: String,
    pub name: String,
    /// `None` until a destination is decided.
    pub path: Option<PathBuf>,
    pub state: State,
    pub received: u64,
    /// 0 when unknown.
    pub total: u64,
    pub elapsed: f64,
    /// Shown next to the entry: the content does not match what the name promises.
    pub warning: Option<String>,
}

impl Item {
    /// Opening it can run code.
    pub fn is_risky(&self) -> bool {
        policy::is_executable_name(&self.name) || self.warning.is_some()
    }

    /// Only plain web addresses can be requested again.
    pub fn can_retry(&self) -> bool {
        self.url.starts_with("http://") || self.url.starts_with("https://")
    }
}

struct Entry {
    item: Item,
    handle: Option<Download>,
}

pub struct Downloads {
    session: NetworkSession,
    /// Newest first.
    entries: RefCell<Vec<Entry>>,
    next_id: Cell<u64>,
    ask_where: Cell<bool>,
    burst: RefCell<policy::Burst>,
    store: PathBuf,
    parent: RefCell<glib::WeakRef<gtk::Window>>,
    changed: RefCell<Option<Rc<dyn Fn()>>>,
    weak: Weak<Downloads>,
}

fn log(message: &str) {
    if std::env::var_os("CETRO_DEBUG").is_some() {
        eprintln!("[dl] {message}");
    }
}

/// The user's download folder (the only one the Flatpak can write without asking).
fn download_dir() -> PathBuf {
    glib::user_special_dir(glib::UserDirectory::Downloads).unwrap_or_else(|| glib::home_dir().join("Downloads"))
}

fn name_from_url(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let last = path.rsplit('/').next().unwrap_or_default();
    policy::safe_file_name(&glib::Uri::unescape_string(last, None).map_or_else(|| last.into(), |s| s.to_string()))
}

fn sniff(path: &Path) -> Option<String> {
    let mut head = Vec::new();
    std::fs::File::open(path).ok()?.take(SNIFF_BYTES).read_to_end(&mut head).ok()?;
    let (content_type, _) = gio::content_type_guess(None::<&Path>, head.as_slice());
    gio::content_type_get_mime_type(&content_type).map(|m| m.to_string())
}

impl Downloads {
    pub fn new(session: NetworkSession, data_dir: &Path) -> Rc<Self> {
        let store = data_dir.join("downloads.json");
        let stored: Value = std::fs::read(&store)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let entries: Vec<Entry> = stored["items"]
            .as_array()
            .map(|list| list.iter().filter_map(from_json).map(|item| Entry { item, handle: None }).collect())
            .unwrap_or_default();
        let next_id = entries.iter().map(|e| e.item.id).max().unwrap_or(0) + 1;
        let downloads = Rc::new_cyclic(|weak| Self {
            session: session.clone(),
            entries: RefCell::new(entries),
            next_id: Cell::new(next_id),
            ask_where: Cell::new(stored["ask_where"].as_bool().unwrap_or(false)),
            burst: Default::default(),
            store,
            parent: Default::default(),
            changed: Default::default(),
            weak: weak.clone(),
        });
        let weak = Rc::downgrade(&downloads);
        session.connect_download_started(move |_, download| {
            if let Some(d) = weak.upgrade() {
                d.track(download);
            }
        });
        downloads
    }

    /// Window used for dialogs.
    pub fn set_parent(&self, window: &impl IsA<gtk::Window>) {
        self.parent.borrow().set(Some(window.upcast_ref()));
    }

    pub fn parent(&self) -> Option<gtk::Window> {
        self.parent.borrow().upgrade()
    }

    /// Called when entries are added, removed or change state (not on progress).
    pub fn on_changed(&self, f: impl Fn() + 'static) {
        *self.changed.borrow_mut() = Some(Rc::new(f));
    }

    /// Snapshot of the list, newest first, with up-to-date progress.
    pub fn items(&self) -> Vec<Item> {
        self.entries
            .borrow()
            .iter()
            .map(|e| {
                let mut item = e.item.clone();
                if let Some(d) = &e.handle {
                    item.received = d.received_data_length();
                    item.elapsed = d.elapsed_time();
                }
                item
            })
            .collect()
    }

    pub fn running(&self) -> usize {
        self.entries.borrow().iter().filter(|e| e.item.state == State::Running).count()
    }

    pub fn ask_where(&self) -> bool {
        self.ask_where.get()
    }

    pub fn set_ask_where(&self, ask: bool) {
        self.ask_where.set(ask);
        self.save();
    }

    fn track(&self, download: &Download) {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let url = download.request().and_then(|r| r.uri()).map(|u| u.to_string()).unwrap_or_default();
        log(&format!("{id} started {url}"));
        let item = Item {
            id,
            name: name_from_url(&url),
            url,
            path: None,
            state: State::Running,
            received: 0,
            total: 0,
            elapsed: 0.0,
            warning: None,
        };
        self.entries.borrow_mut().insert(0, Entry { item, handle: Some(download.clone()) });

        let weak = self.weak.clone();
        download.connect_decide_destination(move |download, suggested| {
            let Some(manager) = weak.upgrade() else { return false };
            let (download, suggested) = (download.clone(), suggested.to_string());
            // Handled asynchronously: nothing is written until a destination is set.
            glib::spawn_future_local(async move { manager.decide(id, download, suggested).await });
            true
        });
        let weak = self.weak.clone();
        download.connect_failed(move |_, error| {
            if let Some(d) = weak.upgrade() {
                let state = if error.matches(DownloadError::CancelledByUser) {
                    State::Cancelled
                } else {
                    State::Failed(error.message().to_string())
                };
                d.update(id, |item| item.state = state);
            }
        });
        let weak = self.weak.clone();
        download.connect_finished(move |_| {
            if let Some(d) = weak.upgrade() {
                d.finish(id);
            }
        });
        self.notify_changed();
    }

    /// Applies the rules, asks when needed and sets the destination (or cancels).
    async fn decide(&self, id: u64, download: Download, suggested: String) {
        let response = download.response();
        let url = response
            .as_ref()
            .and_then(|r| r.uri())
            .map(|u| u.to_string())
            .or_else(|| download.request().and_then(|r| r.uri()).map(|u| u.to_string()))
            .unwrap_or_default();
        let mime = response.as_ref().and_then(|r| r.mime_type()).unwrap_or_default();
        let total = response.as_ref().map_or(0, |r| r.content_length());
        let name = policy::safe_file_name(&suggested);
        self.update(id, |item| {
            item.name = name.clone();
            item.url = url.clone();
            item.total = total;
        });

        let mut reasons = Vec::new();
        if policy::is_executable_name(&name) || policy::is_executable_type(&mime) {
            reasons.push("Este tipo de archivo puede ejecutar código en tu equipo.");
        }
        if policy::is_insecure(&url) {
            reasons.push("Se envía sin cifrar: alguien en la red podría haberlo cambiado.");
        }
        let origin = policy::origin_label(&url);
        let now_ms = (glib::monotonic_time() / 1000) as u64;
        if self.burst.borrow_mut().register(&origin, now_ms) {
            reasons.push("Este sitio está iniciando muchas descargas seguidas.");
        }

        let mut choose = self.ask_where.get();
        if !reasons.is_empty() {
            log(&format!("{id} needs confirmation: {name}"));
            let dialog = gtk::AlertDialog::builder()
                .modal(true)
                .message(format!("¿Descargar «{name}»?"))
                .detail(format!("De: {origin}\n\n{}", reasons.join("\n")))
                .buttons(["Cancelar", "Guardar como…", "Guardar"])
                .cancel_button(0)
                .default_button(0)
                .build();
            match dialog.choose_future(self.parent().as_ref()).await {
                Ok(1) => choose = true,
                Ok(2) => {}
                _ => return download.cancel(),
            }
        }

        let dir = download_dir();
        let path = if choose {
            let dialog = gtk::FileDialog::builder()
                .title("Guardar como")
                .initial_name(name.as_str())
                .initial_folder(&gio::File::for_path(&dir))
                .build();
            let Some(path) = dialog.save_future(self.parent().as_ref()).await.ok().and_then(|f| f.path()) else {
                return download.cancel();
            };
            // The file dialog already asked before replacing.
            download.set_allow_overwrite(true);
            path
        } else {
            if let Err(e) = std::fs::create_dir_all(&dir) {
                log(&format!("{id} cannot create {}: {e}", dir.display()));
            }
            policy::unique_path(&dir, &name, |p| p.exists() || self.is_reserved(p))
        };
        // It may have been cancelled while a dialog was open.
        if !self.entries.borrow().iter().any(|e| e.item.id == id && e.item.state == State::Running) {
            return;
        }
        let Some(destination) = path.to_str() else { return download.cancel() };
        log(&format!("{id} saving to {destination}"));
        download.set_destination(destination);
        self.update(id, |item| {
            item.name = path.file_name().map_or_else(|| name.clone(), |n| n.to_string_lossy().into_owned());
            item.path = Some(path.clone());
        });
        // Stored as running: after a crash it comes back as interrupted.
        self.save();
    }

    /// A running download already owns this path, even if the file does not exist yet.
    fn is_reserved(&self, path: &Path) -> bool {
        self.entries
            .borrow()
            .iter()
            .any(|e| e.item.state == State::Running && e.item.path.as_deref() == Some(path))
    }

    fn finish(&self, id: u64) {
        let done = {
            let mut entries = self.entries.borrow_mut();
            let Some(e) = entries.iter_mut().find(|e| e.item.id == id) else { return };
            let mut encoding = None;
            if let Some(d) = e.handle.take() {
                e.item.received = d.received_data_length();
                e.item.elapsed = d.elapsed_time();
                encoding = d.response().and_then(|r| r.http_headers()).and_then(|h| h.one("Content-Encoding"));
            }
            if e.item.state == State::Running && policy::is_truncated(e.item.received, e.item.total, encoding.as_deref()) {
                e.item.state = State::Failed("La conexión se cortó antes de terminar".into());
                // A partial file under the final name would pass for the whole one.
                if let Some(path) = &e.item.path {
                    if let Err(error) = std::fs::remove_file(path) {
                        log(&format!("{id} cannot remove the partial file: {error}"));
                    }
                }
            }
            // A failure was already recorded by the `failed` signal, which comes first.
            if e.item.state == State::Running {
                e.item.state = State::Done;
                let sniffed = e.item.path.as_deref().and_then(sniff);
                if sniffed.is_some_and(|m| policy::is_disguised(&e.item.name, &m)) {
                    e.item.warning = Some("El contenido es un programa, aunque el nombre no lo indica.".into());
                }
            }
            log(&format!("{id} {:?} {} bytes warning={:?}", e.item.state, e.item.received, e.item.warning));
            (e.item.state == State::Done).then(|| e.item.name.clone())
        };
        if let Some(name) = done {
            self.notify_desktop(id, &name);
        }
        self.save();
        self.notify_changed();
    }

    fn notify_desktop(&self, id: u64, name: &str) {
        // Only when the person is looking elsewhere.
        if self.parent().is_some_and(|w| w.is_active()) {
            return;
        }
        if let Some(app) = gio::Application::default() {
            let notification = gio::Notification::new("Descarga completada");
            notification.set_body(Some(name));
            app.send_notification(Some(&format!("download-{id}")), &notification);
        }
    }

    fn update(&self, id: u64, f: impl FnOnce(&mut Item)) {
        if let Some(e) = self.entries.borrow_mut().iter_mut().find(|e| e.item.id == id) {
            f(&mut e.item);
        }
        self.notify_changed();
    }

    fn find(&self, id: u64) -> Option<Item> {
        self.items().into_iter().find(|i| i.id == id)
    }

    pub fn cancel(&self, id: u64) {
        let handle = self.entries.borrow().iter().find(|e| e.item.id == id).and_then(|e| e.handle.clone());
        if let Some(d) = handle {
            d.cancel();
        }
    }

    pub fn cancel_all(&self) {
        let ids: Vec<u64> = self.entries.borrow().iter().map(|e| e.item.id).collect();
        for id in ids {
            self.cancel(id);
        }
    }

    /// Requests the same address again, replacing the entry.
    pub fn retry(&self, id: u64) {
        let Some(item) = self.find(id).filter(Item::can_retry) else { return };
        self.remove(id);
        self.session.download_uri(&item.url);
    }

    /// Removes a finished entry from the list; the file stays.
    pub fn remove(&self, id: u64) {
        self.entries.borrow_mut().retain(|e| e.item.id != id || e.item.state == State::Running);
        self.save();
        self.notify_changed();
    }

    pub fn clear(&self) {
        self.entries.borrow_mut().retain(|e| e.item.state == State::Running);
        self.save();
        self.notify_changed();
    }

    /// Moves the downloaded file to the trash and forgets the entry.
    pub fn trash(&self, id: u64) -> Result<(), String> {
        let Some(path) = self.find(id).and_then(|i| i.path) else { return Ok(()) };
        gio::File::for_path(path)
            .trash(None::<&gio::Cancellable>)
            .map_err(|e| e.to_string())?;
        self.remove(id);
        Ok(())
    }

    fn notify_changed(&self) {
        let changed = self.changed.borrow().clone();
        if let Some(f) = changed {
            f();
        }
    }

    /// Atomic write, readable only by the user: addresses can carry private tokens.
    fn save(&self) {
        let items: Vec<Value> = self.items().iter().take(MAX_STORED).map(to_json).collect();
        let body = json!({ "ask_where": self.ask_where.get(), "items": items }).to_string();
        let tmp = self.store.with_extension("json.tmp");
        let result = (|| {
            if let Some(dir) = self.store.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let _ = std::fs::remove_file(&tmp);
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?
                .write_all(body.as_bytes())?;
            std::fs::rename(&tmp, &self.store)
        })();
        if let Err(e) = result {
            eprintln!("[dl] cannot save the list: {e}");
        }
    }
}

fn to_json(item: &Item) -> Value {
    let (state, error) = match &item.state {
        State::Running => ("running", None),
        State::Done => ("done", None),
        State::Cancelled => ("cancelled", None),
        State::Failed(e) => ("failed", Some(e)),
    };
    json!({
        "id": item.id, "url": item.url, "name": item.name,
        "path": item.path.as_ref().and_then(|p| p.to_str()),
        "state": state, "error": error, "received": item.received, "total": item.total,
        "warning": item.warning,
    })
}

fn from_json(v: &Value) -> Option<Item> {
    let state = match v["state"].as_str()? {
        "done" => State::Done,
        "cancelled" => State::Cancelled,
        "failed" => State::Failed(v["error"].as_str().unwrap_or_default().into()),
        // Still running when it was saved: the app closed before it ended.
        _ => State::Failed("Interrumpida al cerrar el navegador".into()),
    };
    Some(Item {
        id: v["id"].as_u64()?,
        url: v["url"].as_str()?.into(),
        name: policy::safe_file_name(v["name"].as_str()?),
        path: v["path"].as_str().map(PathBuf::from),
        state,
        received: v["received"].as_u64().unwrap_or(0),
        total: v["total"].as_u64().unwrap_or(0),
        elapsed: 0.0,
        warning: v["warning"].as_str().map(String::from),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(state: State) -> Item {
        Item {
            id: 7,
            url: "https://example.org/a.zip".into(),
            name: "a.zip".into(),
            path: Some("/d/a.zip".into()),
            state,
            received: 5,
            total: 9,
            elapsed: 0.0,
            warning: None,
        }
    }

    #[test]
    fn stored_entries_round_trip_and_running_ones_come_back_as_interrupted() {
        let back = from_json(&to_json(&item(State::Done))).unwrap();
        assert_eq!((back.id, back.state, back.path), (7, State::Done, Some("/d/a.zip".into())));
        let back = from_json(&to_json(&item(State::Running))).unwrap();
        assert!(matches!(back.state, State::Failed(_)));
    }

    #[test]
    fn name_from_address_is_decoded_and_safe() {
        assert_eq!(name_from_url("https://a.b/x/Informe%20final.pdf?token=1"), "Informe final.pdf");
        assert_eq!(name_from_url("https://a.b/%2E%2E%2Fetc"), "etc");
    }
}
