//! Download manager (see docs/descargas.md). It tracks every download of the shared
//! `NetworkSession`, applies the rules in `policy` and keeps the list on disk.
//!
//! Two engines: `WebKitDownload` captures everything but can only cancel; when a response can be
//! resumed, the transfer is handed over to libcurl (`http`).

mod http;
pub mod integrity;
pub mod policy;
pub mod ui;

use crate::i18n::{tr, trf};
use gtk::prelude::*;
use gtk::{gio, glib};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use webkit6::prelude::*;
use webkit6::{Download, DownloadError, NetworkSession};

/// Finished entries kept in the list.
const MAX_STORED: usize = 200;
/// Bytes read to guess what a finished file really is.
const SNIFF_BYTES: u64 = 4096;
const POLL: Duration = Duration::from_millis(100);
/// Longest wait for libcurl to confirm it gets the same file before WebKit keeps the download.
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REDIRECTS: usize = 10;
const PART_SUFFIX: &str = ".cetropart";
/// WebKit's temporary file.
const WEBKIT_SUFFIX: &str = ".wkdownload";

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Running,
    Paused,
    Done,
    Failed(String),
    Cancelled,
}

/// What it takes to ask for the rest of a file, also after a restart.
#[derive(Clone, Debug, PartialEq)]
pub struct Resume {
    /// Address WebKit ended up requesting (it does not expose the one before its redirects).
    /// Redirects answered while resuming are followed.
    pub url: String,
    /// Strong validator of the partial file.
    pub etag: String,
    pub referer: Option<String>,
    pub user_agent: String,
    /// The person chose a name that already existed and agreed to replace it.
    pub overwrite: bool,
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
    /// Bytes that were there before `elapsed` started.
    pub base: u64,
    /// Shown next to the entry: the content does not match what was promised.
    pub warning: Option<String>,
    /// `Some` while handled by the resumable engine.
    pub resume: Option<Resume>,
    /// Digest declared by the server (RFC 9530).
    pub expected_sha256: Option<String>,
}

impl Item {
    /// Opening it can run code.
    pub fn is_risky(&self) -> bool {
        policy::is_executable_name(&self.name) || self.warning.is_some()
    }

    pub fn can_pause(&self) -> bool {
        self.state == State::Running && self.resume.is_some() && self.path.is_some()
    }

    /// There is a partial file to continue.
    pub fn can_resume(&self) -> bool {
        matches!(self.state, State::Paused | State::Failed(_))
            && self.resume.is_some()
            && self.partial().is_some_and(|p| p.exists())
    }

    pub fn partial(&self) -> Option<PathBuf> {
        self.path.as_deref().map(|p| with_suffix(p, PART_SUFFIX))
    }

    /// Only plain web addresses can be requested again.
    pub fn can_retry(&self) -> bool {
        self.url.starts_with("http://") || self.url.starts_with("https://")
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

#[derive(Clone, Copy, PartialEq)]
enum Stop {
    Pause,
    Cancel,
}

struct Entry {
    item: Item,
    /// Set while WebKit does the transfer.
    handle: Option<Download>,
    /// Set while libcurl does it.
    transfer: Option<(Arc<http::Progress>, Instant)>,
    /// A task is driving the libcurl transfer (it may be between requests).
    driven: bool,
    stop: Option<Stop>,
}

impl Entry {
    fn new(item: Item) -> Self {
        Self { item, handle: None, transfer: None, driven: false, stop: None }
    }
}

pub struct Downloads {
    session: NetworkSession,
    /// Newest first.
    entries: RefCell<Vec<Entry>>,
    next_id: Cell<u64>,
    ask_where: Cell<bool>,
    save_origin: Cell<bool>,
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
            .map(|list| list.iter().filter_map(load_entry).map(Entry::new).collect())
            .unwrap_or_default();
        let next_id = entries.iter().map(|e| e.item.id).max().unwrap_or(0) + 1;
        let downloads = Rc::new_cyclic(|weak| Self {
            session: session.clone(),
            entries: RefCell::new(entries),
            next_id: Cell::new(next_id),
            ask_where: Cell::new(stored["ask_where"].as_bool().unwrap_or(false)),
            save_origin: Cell::new(stored["save_origin"].as_bool().unwrap_or(false)),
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
        // Diagnostics: continue paused downloads without a click.
        if std::env::var_os("CETRO_RESUME").is_some() {
            for item in downloads.items().iter().filter(|i| i.can_resume()) {
                downloads.resume(item.id);
            }
        }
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
                    // After a hand-over the numbers come from the other engine.
                    if e.transfer.is_none() {
                        item.received = d.received_data_length();
                        item.elapsed = d.elapsed_time();
                    }
                }
                if let Some((progress, started)) = &e.transfer {
                    item.received = progress.received.load(Ordering::Relaxed);
                    item.base = progress.base.load(Ordering::Relaxed);
                    item.elapsed = started.elapsed().as_secs_f64();
                }
                item
            })
            .collect()
    }

    pub fn running(&self) -> usize {
        self.entries.borrow().iter().filter(|e| e.item.state == State::Running).count()
    }

    /// Running downloads that closing the app would lose (the resumable ones stay on disk).
    pub fn unresumable(&self) -> usize {
        self.entries
            .borrow()
            .iter()
            .filter(|e| e.item.state == State::Running && e.item.resume.is_none())
            .count()
    }

    pub fn save_origin(&self) -> bool {
        self.save_origin.get()
    }

    /// Record the source address (without secrets) in each file's extended attributes.
    pub fn set_save_origin(&self, save: bool) {
        self.save_origin.set(save);
        self.save();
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
            base: 0,
            warning: None,
            resume: None,
            expected_sha256: None,
        };
        let mut entry = Entry::new(item);
        entry.handle = Some(download.clone());
        self.entries.borrow_mut().insert(0, entry);

        let weak = self.weak.clone();
        download.connect_decide_destination(move |download, suggested| {
            let Some(manager) = weak.upgrade() else { return false };
            let (download, suggested) = (download.clone(), suggested.to_string());
            // Handled asynchronously: nothing is written until a destination is set.
            glib::spawn_future_local(async move { manager.decide(id, download, suggested).await });
            true
        });
        let weak = self.weak.clone();
        download.connect_failed(move |download, error| {
            // Cancelled on purpose after the hand-over: not this entry's end.
            if let Some(d) = weak.upgrade().filter(|d| d.owns(id, download)) {
                let state = if error.matches(DownloadError::CancelledByUser) {
                    State::Cancelled
                } else {
                    State::Failed(error.message().to_string())
                };
                d.update(id, |item| item.state = state);
            }
        });
        let weak = self.weak.clone();
        download.connect_finished(move |download| {
            if let Some(d) = weak.upgrade().filter(|d| d.owns(id, download)) {
                d.finish(id);
            }
        });
        self.notify_changed();
    }

    /// Is WebKit's `download` still the one doing the entry's transfer?
    fn owns(&self, id: u64, download: &Download) -> bool {
        self.entries.borrow().iter().any(|e| e.item.id == id && e.handle.as_ref() == Some(download))
    }

    fn is_running(&self, id: u64) -> bool {
        self.entries.borrow().iter().any(|e| e.item.id == id && e.item.state == State::Running)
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
        let headers = response.as_ref().and_then(|r| r.http_headers());
        let header = |name: &str| headers.as_ref().and_then(|h| h.one(name));
        let encoding = header("Content-Encoding");
        // The digest covers the encoded bytes, which are not the ones saved.
        let expected = header("Repr-Digest")
            .filter(|_| encoding.is_none())
            .and_then(|v| integrity::from_repr_digest(&v));
        self.update(id, |item| {
            item.name = name.clone();
            item.url = url.clone();
            item.total = total;
            item.expected_sha256 = expected.clone();
        });

        let mut reasons = Vec::new();
        if policy::is_executable_name(&name) || policy::is_executable_type(&mime) {
            reasons.push(tr("This kind of file can run code on your computer."));
        }
        if policy::is_insecure(&url) {
            reasons.push(tr("It is sent unencrypted: someone on the network could have changed it."));
        }
        let origin = policy::origin_label(&url);
        let now_ms = (glib::monotonic_time() / 1000) as u64;
        if self.burst.borrow_mut().register(&origin, now_ms) {
            reasons.push(tr("This site is starting many downloads in a row."));
        }

        let mut choose = self.ask_where.get();
        if !reasons.is_empty() {
            log(&format!("{id} needs confirmation: {name}"));
            let dialog = gtk::AlertDialog::builder()
                .modal(true)
                .message(trf("Download “{name}”?", &[("name", &name)]))
                .detail(format!("{}\n\n{}", trf("From: {origin}", &[("origin", &origin)]), reasons.join("\n")))
                .buttons([tr("Cancel"), tr("Save as…"), tr("Save")])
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
                .title(tr("Save as"))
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
        if !self.is_running(id) {
            return;
        }
        let Some(destination) = path.to_str().map(String::from) else { return download.cancel() };
        log(&format!("{id} saving to {destination}"));
        self.update(id, |item| {
            item.name = path.file_name().map_or_else(|| name.clone(), |n| n.to_string_lossy().into_owned());
            item.path = Some(path.clone());
        });

        let request = download.request();
        let method = request.as_ref().and_then(|r| r.http_method()).unwrap_or_default();
        let (accept_ranges, etag) = (header("Accept-Ranges"), header("ETag"));
        let validator = policy::resumable_etag(&policy::ResponseFacts {
            method: &method,
            url: &url,
            status: response.as_ref().map_or(0, |r| r.status_code()),
            total,
            accept_ranges: accept_ranges.as_deref(),
            etag: etag.as_deref(),
            content_encoding: encoding.as_deref(),
        });
        if let Some(etag) = validator {
            let resume = Resume {
                url: request.as_ref().and_then(|r| r.uri()).map_or_else(|| url.clone(), |u| u.to_string()),
                etag: etag.to_string(),
                referer: request
                    .as_ref()
                    .and_then(|r| r.http_headers())
                    .and_then(|h| h.one("Referer"))
                    .map(|v| v.to_string()),
                user_agent: download
                    .web_view()
                    .and_then(|wv| WebViewExt::settings(&wv))
                    .or_else(|| Some(webkit6::Settings::new()))
                    .and_then(|s| s.user_agent())
                    .map_or_else(String::new, |a| a.to_string()),
                overwrite: choose,
            };
            if self.hand_over(id, &download, &url, resume).await {
                return;
            }
        }
        if !self.is_running(id) {
            return;
        }
        download.set_destination(&destination);
        // Stored as running: after a crash it comes back as interrupted.
        self.save();
    }

    /// Builds the libcurl request for `url`, with the cookies and proxy that apply to it.
    async fn job(&self, id: u64, url: &str, probe: bool) -> Option<http::Job> {
        let cookies = match self.session.cookie_manager() {
            Some(manager) => manager.cookies_future(url).await.unwrap_or_default(),
            None => Vec::new(),
        };
        let cookies = cookies
            .into_iter()
            .filter_map(|mut c| Some(format!("{}={}", c.name()?, c.value()?)))
            .collect::<Vec<_>>()
            .join("; ");
        let proxy = gio::ProxyResolver::default()
            .lookup_future(url)
            .await
            .ok()
            .and_then(|list| list.into_iter().next())
            .map(|p| p.to_string())
            .unwrap_or_default();
        let proxy = match proxy.as_str() {
            "direct://" => String::new(),
            // libcurl has no generic SOCKS scheme; resolve names at the proxy.
            p => p.strip_prefix("socks://").map_or_else(|| p.to_string(), |rest| format!("socks5h://{rest}")),
        };
        let item = self.find(id)?;
        let (resume, partial) = (item.resume.clone()?, item.partial()?);
        let mut headers = Vec::new();
        if !cookies.is_empty() {
            headers.push(format!("Cookie: {cookies}"));
        }
        if let Some(referer) = &resume.referer {
            headers.push(format!("Referer: {referer}"));
        }
        Some(http::Job {
            url: url.to_string(),
            headers,
            user_agent: resume.user_agent,
            proxy,
            partial,
            etag: resume.etag,
            total: item.total,
            probe,
        })
    }

    /// Tries to move a download to libcurl while WebKit still waits for a destination.
    /// `false` leaves everything as it was, so WebKit goes on.
    async fn hand_over(&self, id: u64, download: &Download, url: &str, resume: Resume) -> bool {
        let Some(partial) = self.find(id).and_then(|i| i.partial()) else { return false };
        if partial.exists() {
            return false;
        }
        self.update(id, |item| item.resume = Some(resume));
        let progress = match self.job(id, url, true).await {
            Some(job) => http::start(job),
            None => return false,
        };
        let started = Instant::now();
        while !progress.accepted.load(Ordering::Relaxed) && progress.outcome().is_none() {
            if started.elapsed() > PROBE_TIMEOUT || !self.is_running(id) {
                break;
            }
            glib::timeout_future(POLL).await;
        }
        if !self.is_running(id) || !progress.accepted.load(Ordering::Relaxed) {
            log(&format!("{id} stays with WebKit: {:?}", progress.outcome()));
            progress.request_stop();
            let _ = std::fs::remove_file(&partial);
            self.update(id, |item| item.resume = None);
            return false;
        }
        log(&format!("{id} resumable: handed over to libcurl"));
        if let Some(e) = self.entries.borrow_mut().iter_mut().find(|e| e.item.id == id) {
            e.handle = None;
            e.transfer = Some((progress, started));
            e.driven = true;
        }
        download.cancel();
        self.save();
        let Some(manager) = self.weak.upgrade() else { return true };
        glib::spawn_future_local(async move { manager.drive(id).await });
        true
    }

    /// Follows the libcurl transfer of an entry until it ends, redirects included.
    async fn drive(&self, id: u64) {
        let mut hops = 0;
        loop {
            let Some((progress, stop)) = self
                .entries
                .borrow()
                .iter()
                .find(|e| e.item.id == id)
                .and_then(|e| Some((e.transfer.as_ref()?.0.clone(), e.stop)))
            else {
                return;
            };
            if stop.is_some() {
                progress.request_stop();
            }
            if let Some((etag, total)) = progress.take_restart() {
                log(&format!("{id} the file changed on the server: starting over"));
                self.update(id, |item| {
                    item.total = total;
                    item.expected_sha256 = None;
                    match etag {
                        Some(etag) => {
                            if let Some(r) = item.resume.as_mut() {
                                r.etag = etag;
                            }
                        }
                        // No validator for the new file: an empty one never matches, so it restarts again.
                        None => {
                            if let Some(r) = item.resume.as_mut() {
                                r.etag.clear();
                            }
                        }
                    }
                });
                self.save();
            }
            let Some(outcome) = progress.outcome() else {
                glib::timeout_future(POLL).await;
                continue;
            };
            log(&format!("{id} libcurl: {outcome:?}"));
            match outcome {
                http::Outcome::Redirect(next) => {
                    hops += 1;
                    let downgrade = self.find(id).and_then(|i| i.resume).is_some_and(|r| {
                        r.url.starts_with("https://") && !next.starts_with("https://")
                    });
                    if hops > MAX_REDIRECTS || downgrade {
                        return self.end(id, State::Failed(tr("redirect not allowed")));
                    }
                    let Some(job) = self.job(id, &next, false).await else { return };
                    if let Some(e) = self.entries.borrow_mut().iter_mut().find(|e| e.item.id == id) {
                        e.transfer = Some((http::start(job), Instant::now()));
                    }
                }
                http::Outcome::Complete => return self.complete(id),
                // What was asked wins over what the thread saw.
                _ if stop == Some(Stop::Cancel) => return self.end(id, State::Cancelled),
                http::Outcome::Stopped => return self.end(id, State::Paused),
                http::Outcome::Failed(reason) => return self.end(id, State::Failed(reason)),
            }
        }
    }

    /// Ends a libcurl transfer without a finished file.
    fn end(&self, id: u64, state: State) {
        if let Some(e) = self.entries.borrow_mut().iter_mut().find(|e| e.item.id == id) {
            if let Some((progress, _)) = e.transfer.take() {
                e.item.received = progress.received.load(Ordering::Relaxed);
            }
            e.driven = false;
            e.stop = None;
            if state == State::Cancelled {
                if let Some(partial) = e.item.partial() {
                    let _ = std::fs::remove_file(partial);
                }
                e.item.resume = None;
            }
            e.item.state = state;
        }
        self.save();
        self.notify_changed();
    }

    /// Gives the finished partial file its real name.
    fn complete(&self, id: u64) {
        let Some(item) = self.find(id) else { return };
        let (Some(path), Some(partial)) = (item.path.clone(), item.partial()) else { return };
        let overwrite = item.resume.as_ref().is_some_and(|r| r.overwrite);
        // Something else may have taken the name meanwhile.
        let target = match path.parent().filter(|_| !overwrite && path.exists()) {
            Some(dir) => policy::unique_path(dir, &item.name, |p| p.exists()),
            None => path,
        };
        if let Err(e) = std::fs::rename(&partial, &target) {
            return self.end(id, State::Failed(trf("could not save: {error}", &[("error", &e.to_string())])));
        }
        if let Some(e) = self.entries.borrow_mut().iter_mut().find(|e| e.item.id == id) {
            if let Some((progress, _)) = e.transfer.take() {
                e.item.received = progress.received.load(Ordering::Relaxed);
            }
            e.driven = false;
            e.stop = None;
            e.item.resume = None;
            e.item.name = target.file_name().map_or_else(|| e.item.name.clone(), |n| n.to_string_lossy().into_owned());
            e.item.path = Some(target);
            e.item.state = State::Done;
        }
        self.succeeded(id);
        self.save();
        self.notify_changed();
    }

    /// Checks and announces a file that arrived complete.
    fn succeeded(&self, id: u64) {
        let Some(item) = self.find(id) else { return };
        log(&format!("{id} {:?} {} bytes", item.state, item.received));
        let Some(path) = item.path.clone() else { return };
        if sniff(&path).is_some_and(|m| policy::is_disguised(&item.name, &m)) {
            self.warn(id, &tr("The content is a program, although the name does not say so."));
        }
        if self.save_origin.get() {
            if let Some(origin) = integrity::public_url(&item.url) {
                // GIO's `xattr::` namespace is the `user.` one.
                let written = gio::File::for_path(&path).set_attribute_string(
                    "xattr::xdg.origin.url",
                    &origin,
                    gio::FileQueryInfoFlags::NONE,
                    None::<&gio::Cancellable>,
                );
                if let Err(e) = written {
                    log(&format!("{id} cannot record the origin: {e}"));
                }
            }
        }
        if let (Some(expected), Some(manager)) = (item.expected_sha256.clone(), self.weak.upgrade()) {
            glib::spawn_future_local(async move {
                let Some(actual) = manager.sha256(id).await else { return };
                if actual == expected {
                    log(&format!("{id} digest matches the server's"));
                } else {
                    manager.warn(id, &tr("The file does not match the digest the server declared."));
                    manager.save();
                }
            });
        }
        self.notify_desktop(id, &item.name);
    }

    fn warn(&self, id: u64, warning: &str) {
        log(&format!("{id} warning: {warning}"));
        self.update(id, |item| item.warning = Some(warning.into()));
    }

    /// SHA-256 of a finished download, computed off the main thread.
    pub async fn sha256(&self, id: u64) -> Option<String> {
        let path = self.find(id)?.path?;
        gio::spawn_blocking(move || integrity::sha256_file(&path)).await.ok()?.ok()
    }

    /// A running download already owns this path, even if the file does not exist yet.
    fn is_reserved(&self, path: &Path) -> bool {
        self.entries
            .borrow()
            .iter()
            .any(|e| {
                matches!(e.item.state, State::Running | State::Paused) && e.item.path.as_deref() == Some(path)
            })
            || with_suffix(path, PART_SUFFIX).exists()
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
                e.item.state = State::Failed(tr("The connection dropped before finishing"));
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
            }
            if e.item.state != State::Done {
                log(&format!("{id} {:?} {} bytes", e.item.state, e.item.received));
            }
            e.item.state == State::Done
        };
        if done {
            self.succeeded(id);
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
            let notification = gio::Notification::new(&tr("Download complete"));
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
        let (handle, idle) = {
            let mut entries = self.entries.borrow_mut();
            let Some(e) = entries.iter_mut().find(|e| e.item.id == id) else { return };
            e.stop = Some(Stop::Cancel);
            if let Some((progress, _)) = &e.transfer {
                progress.request_stop();
            }
            (e.handle.clone(), !e.driven && e.handle.is_none())
        };
        if let Some(d) = handle {
            d.cancel();
        } else if idle {
            // Paused or failed: nobody is working on it, drop the partial file.
            self.end(id, State::Cancelled);
        }
    }

    pub fn pause(&self, id: u64) {
        if let Some(e) = self.entries.borrow_mut().iter_mut().find(|e| e.item.id == id && e.driven) {
            e.stop = Some(Stop::Pause);
            if let Some((progress, _)) = &e.transfer {
                progress.request_stop();
            }
        }
    }

    pub fn resume(&self, id: u64) {
        let Some(item) = self.find(id).filter(Item::can_resume) else { return };
        let Some(url) = item.resume.map(|r| r.url) else { return };
        if let Some(e) = self.entries.borrow_mut().iter_mut().find(|e| e.item.id == id && !e.driven) {
            e.driven = true;
            e.stop = None;
            e.item.state = State::Running;
        } else {
            return;
        }
        self.notify_changed();
        let Some(manager) = self.weak.upgrade() else { return };
        glib::spawn_future_local(async move {
            let Some(job) = manager.job(id, &url, false).await else { return };
            if let Some(e) = manager.entries.borrow_mut().iter_mut().find(|e| e.item.id == id) {
                e.transfer = Some((http::start(job), Instant::now()));
            }
            manager.drive(id).await;
        });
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

    /// Removes a finished entry from the list; a complete file stays, a partial one goes.
    pub fn remove(&self, id: u64) {
        if let Some(partial) = self.find(id).filter(|i| i.state != State::Running).and_then(|i| i.partial()) {
            let _ = std::fs::remove_file(partial);
        }
        self.entries.borrow_mut().retain(|e| e.item.id != id || e.item.state == State::Running);
        self.save();
        self.notify_changed();
    }

    pub fn clear(&self) {
        // Paused ones stay too: clearing would throw their partial files away.
        self.entries
            .borrow_mut()
            .retain(|e| matches!(e.item.state, State::Running | State::Paused));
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
        let body = json!({
            "ask_where": self.ask_where.get(),
            "save_origin": self.save_origin.get(),
            "items": items,
        })
        .to_string();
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
        State::Paused => ("paused", None),
        State::Done => ("done", None),
        State::Cancelled => ("cancelled", None),
        State::Failed(e) => ("failed", Some(e)),
    };
    json!({
        "id": item.id, "url": item.url, "name": item.name,
        "path": item.path.as_ref().and_then(|p| p.to_str()),
        "state": state, "error": error, "received": item.received, "total": item.total,
        "warning": item.warning, "sha256": item.expected_sha256,
        "resume": item.resume.as_ref().map(|r| json!({
            "url": r.url, "etag": r.etag, "referer": r.referer,
            "user_agent": r.user_agent, "overwrite": r.overwrite,
        })),
    })
}

/// A stored entry as it comes back when the app starts.
fn load_entry(v: &Value) -> Option<Item> {
    let mut item = from_json(v)?;
    // Still running when saved: the app closed or died before it ended.
    if item.state == State::Running {
        match item.partial().filter(|_| item.resume.is_some()).and_then(|p| std::fs::metadata(p).ok()) {
            Some(partial) => {
                item.state = State::Paused;
                item.received = partial.len();
            }
            None => {
                item.state = State::Failed(tr("Interrupted when the browser was closed"));
                // Only one process owns the profile, so what WebKit left behind is dead.
                if let Some(path) = &item.path {
                    let temporary = with_suffix(path, WEBKIT_SUFFIX);
                    if temporary.exists() {
                        let _ = std::fs::remove_file(temporary);
                        if std::fs::metadata(path).is_ok_and(|m| m.len() == 0) {
                            let _ = std::fs::remove_file(path);
                        }
                    }
                }
            }
        }
    }
    Some(item)
}

fn from_json(v: &Value) -> Option<Item> {
    let state = match v["state"].as_str()? {
        "done" => State::Done,
        "cancelled" => State::Cancelled,
        "failed" => State::Failed(v["error"].as_str().unwrap_or_default().into()),
        "paused" => State::Paused,
        _ => State::Running,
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
        base: 0,
        warning: v["warning"].as_str().map(String::from),
        expected_sha256: v["sha256"].as_str().map(String::from),
        resume: v["resume"].as_object().and_then(|r| {
            let text = |key: &str| r.get(key).and_then(Value::as_str).map(String::from);
            Some(Resume {
                url: text("url")?,
                etag: text("etag")?,
                referer: text("referer"),
                user_agent: text("user_agent")?,
                overwrite: r.get("overwrite").and_then(Value::as_bool).unwrap_or(false),
            })
        }),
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
            base: 0,
            warning: None,
            resume: None,
            expected_sha256: None,
        }
    }

    #[test]
    fn stored_entries_round_trip_and_running_ones_come_back_as_interrupted() {
        let back = load_entry(&to_json(&item(State::Done))).unwrap();
        assert_eq!((back.id, back.state, back.path), (7, State::Done, Some("/d/a.zip".into())));
        let back = load_entry(&to_json(&item(State::Running))).unwrap();
        assert!(matches!(back.state, State::Failed(_)));
    }

    #[test]
    fn a_running_download_with_a_partial_file_comes_back_paused() {
        let path = std::env::temp_dir().join(format!("cetro-load-{}.bin", std::process::id()));
        std::fs::write(with_suffix(&path, PART_SUFFIX), b"abc").unwrap();
        let mut running = item(State::Running);
        running.path = Some(path.clone());
        running.resume = Some(Resume {
            url: running.url.clone(),
            etag: "\"v1\"".into(),
            referer: None,
            user_agent: "ua".into(),
            overwrite: false,
        });
        let back = load_entry(&to_json(&running)).unwrap();
        assert_eq!((back.state.clone(), back.received, back.resume.clone()), (State::Paused, 3, running.resume));
        assert!(back.can_resume());
        std::fs::remove_file(with_suffix(&path, PART_SUFFIX)).unwrap();
    }

    #[test]
    fn name_from_address_is_decoded_and_safe() {
        assert_eq!(name_from_url("https://a.b/x/Informe%20final.pdf?token=1"), "Informe final.pdf");
        assert_eq!(name_from_url("https://a.b/%2E%2E%2Fetc"), "etc");
    }
}
