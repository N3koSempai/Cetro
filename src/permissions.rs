//! Site permissions: a bar in the tab that asks, and the answers remembered per origin.
//!
//! The bar does not block the page and denies by default: leaving the page, closing the tab or
//! dismissing the bar all say no. Only secure origins may ask.

use crate::i18n::{n_, tr, trf};
use gtk::glib;
use gtk::prelude::*;
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use webkit6::prelude::*;
use webkit6::{
    DeviceInfoPermissionRequest, GeolocationPermissionRequest, MediaKeySystemPermissionRequest,
    NotificationPermissionRequest, PermissionRequest, PermissionState, PointerLockPermissionRequest,
    UserMediaPermissionRequest, WebsiteDataAccessPermissionRequest,
};

/// Before this, the allow buttons ignore clicks: a bar popping up under the pointer must not be
/// accepted by a click meant for the page.
const ARM_DELAY: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Location,
    Notifications,
    Camera,
    Microphone,
    Screen,
    ProtectedMedia,
    StorageAccess,
}

const KINDS: [(Kind, &str, &str); 7] = [
    (Kind::Location, "location", n_("know your location")),
    (Kind::Notifications, "notifications", n_("send you notifications")),
    (Kind::Camera, "camera", n_("use your camera")),
    (Kind::Microphone, "microphone", n_("use your microphone")),
    (Kind::Screen, "screen", n_("see your screen")),
    (Kind::ProtectedMedia, "protected-media", n_("play protected content (DRM)")),
    (Kind::StorageAccess, "storage-access", n_("use your cookies from another site")),
];

impl Kind {
    fn entry(self) -> &'static (Kind, &'static str, &'static str) {
        KINDS.iter().find(|k| k.0 == self).expect("every kind is listed")
    }

    /// The name used in the file and by `navigator.permissions`.
    fn name(self) -> &'static str {
        self.entry().1
    }

    fn from_name(name: &str) -> Option<Kind> {
        let name = if name == "geolocation" { "location" } else { name };
        KINDS.iter().find(|k| k.1 == name).map(|k| k.0)
    }

    /// Sharing the screen is asked every time.
    fn can_be_remembered(self) -> bool {
        self != Kind::Screen
    }
}

/// `scheme://host[:port]` of a web address that is secure: HTTPS or this machine.
pub fn secure_origin(uri: &str) -> Option<String> {
    let uri = glib::Uri::parse(uri, glib::UriFlags::NONE).ok()?;
    let host = uri.host().filter(|h| !h.is_empty())?.to_ascii_lowercase();
    let scheme = uri.scheme().to_ascii_lowercase();
    let local = host == "localhost" || host.ends_with(".localhost") || host == "127.0.0.1" || host == "::1";
    if !(scheme == "https" || (scheme == "http" && local)) {
        return None;
    }
    let host = if host.contains(':') { format!("[{host}]") } else { host };
    let default = if scheme == "https" { 443 } else { 80 };
    Some(match uri.port() {
        p if p < 0 || p == default => format!("{scheme}://{host}"),
        p => format!("{scheme}://{host}:{p}"),
    })
}

type Decisions = BTreeMap<(String, Kind), bool>;

fn parse(text: &str) -> Decisions {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split(' ');
            let origin = fields.next()?.to_string();
            let kind = Kind::from_name(fields.next()?)?;
            let allowed = match fields.next()? {
                "allow" => true,
                "block" => false,
                _ => return None,
            };
            Some(((origin, kind), allowed))
        })
        .collect()
}

fn serialize(decisions: &Decisions) -> String {
    decisions
        .iter()
        .map(|((origin, kind), allowed)| {
            format!("{origin} {} {}\n", kind.name(), if *allowed { "allow" } else { "block" })
        })
        .collect()
}

pub struct Store {
    file: PathBuf,
    decisions: RefCell<Decisions>,
}

impl Store {
    pub fn load(file: PathBuf) -> Self {
        let decisions = std::fs::read_to_string(&file).map(|t| parse(&t)).unwrap_or_default();
        Self { file, decisions: RefCell::new(decisions) }
    }

    pub fn get(&self, origin: &str, kind: Kind) -> Option<bool> {
        self.decisions.borrow().get(&(origin.to_string(), kind)).copied()
    }

    /// Blocked if any of `kinds` is, allowed if all of them are, unknown otherwise.
    fn all(&self, origin: &str, kinds: &[Kind]) -> Option<bool> {
        let answers: Vec<Option<bool>> = kinds.iter().map(|k| self.get(origin, *k)).collect();
        if answers.contains(&Some(false)) {
            Some(false)
        } else {
            answers.iter().all(|a| *a == Some(true)).then_some(true)
        }
    }

    fn set(&self, origin: &str, kinds: &[Kind], allowed: bool) {
        for kind in kinds.iter().filter(|k| k.can_be_remembered()) {
            self.decisions.borrow_mut().insert((origin.to_string(), *kind), allowed);
        }
        self.save();
    }

    pub fn forget(&self, origin: &str) {
        self.decisions.borrow_mut().retain(|(o, _), _| o != origin);
        self.save();
    }

    /// Origins with an answer for `kind`: allowed and blocked.
    pub fn origins(&self, kind: Kind) -> (Vec<String>, Vec<String>) {
        let decisions = self.decisions.borrow();
        let pick = |allowed: bool| {
            decisions
                .iter()
                .filter(|((_, k), a)| *k == kind && **a == allowed)
                .map(|((o, _), _)| o.clone())
                .collect()
        };
        (pick(true), pick(false))
    }

    fn save(&self) {
        let text = serialize(&self.decisions.borrow());
        if let Err(e) = std::fs::write(&self.file, text) {
            eprintln!("[permissions] cannot save {}: {e}", self.file.display());
        }
    }

    /// What `navigator.permissions` is told.
    pub fn state(&self, origin: &str, name: &str) -> PermissionState {
        match Kind::from_name(name).and_then(|k| self.get(origin, k)) {
            Some(true) => PermissionState::Granted,
            Some(false) => PermissionState::Denied,
            None => PermissionState::Prompt,
        }
    }
}

/// What a request is about; `None` for those that are not asked about.
fn kinds(request: &PermissionRequest) -> Option<Vec<Kind>> {
    if request.is::<GeolocationPermissionRequest>() {
        Some(vec![Kind::Location])
    } else if request.is::<NotificationPermissionRequest>() {
        Some(vec![Kind::Notifications])
    } else if let Some(media) = request.downcast_ref::<UserMediaPermissionRequest>() {
        if webkit6::functions::user_media_permission_is_for_display_device(media) {
            return Some(vec![Kind::Screen]);
        }
        let mut wanted = Vec::new();
        if media.is_for_video_device() {
            wanted.push(Kind::Camera);
        }
        if media.is_for_audio_device() {
            wanted.push(Kind::Microphone);
        }
        (!wanted.is_empty()).then_some(wanted)
    } else if request.is::<MediaKeySystemPermissionRequest>() {
        Some(vec![Kind::ProtectedMedia])
    } else if request.is::<WebsiteDataAccessPermissionRequest>() {
        Some(vec![Kind::StorageAccess])
    } else {
        None
    }
}

struct Pending {
    request: PermissionRequest,
    origin: String,
    kinds: Vec<Kind>,
    store: Rc<Store>,
}

#[derive(Clone, Copy)]
enum Answer {
    Block,
    Dismiss,
    Once,
    Always,
}

pub struct PermissionBar {
    pub root: gtk::Box,
    label: gtk::Label,
    once: gtk::Button,
    always: gtk::Button,
    queue: RefCell<VecDeque<Pending>>,
}

impl PermissionBar {
    pub fn new() -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        root.set_visible(false);
        root.add_css_class("toolbar");
        let label = gtk::Label::builder().hexpand(true).xalign(0.0).wrap(true).build();
        let block = gtk::Button::with_label(&tr("Block"));
        let once = gtk::Button::with_label(&tr("Allow this time"));
        let always = gtk::Button::with_label(&tr("Always allow"));
        let dismiss = gtk::Button::from_icon_name("window-close-symbolic");
        dismiss.set_tooltip_text(Some(&tr("Not now")));
        root.append(&label);
        for button in [&block, &once, &always, &dismiss] {
            root.append(button);
        }
        let bar = Rc::new(Self { root, label, once, always, queue: Default::default() });
        for (button, answer) in [
            (block, Answer::Block),
            (dismiss, Answer::Dismiss),
            (bar.once.clone(), Answer::Once),
            (bar.always.clone(), Answer::Always),
        ] {
            let weak = Rc::downgrade(&bar);
            button.connect_clicked(move |_| {
                if let Some(bar) = weak.upgrade() {
                    bar.answer(answer);
                }
            });
        }
        bar
    }

    /// Handles a request of the page at `uri`. Returns false to leave WebKit's default, which denies.
    /// `true` in the second place means the person has to be asked.
    pub fn request(&self, request: &PermissionRequest, uri: &str, store: &Rc<Store>) -> (bool, bool) {
        // Releasing the pointer is always one Esc away.
        if request.is::<PointerLockPermissionRequest>() {
            request.allow();
            return (true, false);
        }
        let origin = secure_origin(uri);
        // Device names are only revealed to sites already trusted with a device.
        if request.is::<DeviceInfoPermissionRequest>() {
            let trusted = origin.is_some_and(|o| {
                [Kind::Camera, Kind::Microphone].iter().any(|k| store.get(&o, *k) == Some(true))
            });
            if trusted {
                request.allow();
            } else {
                request.deny();
            }
            return (true, false);
        }
        let Some(kinds) = kinds(request) else { return (false, false) };
        let Some(origin) = origin else {
            request.deny();
            return (true, false);
        };
        match store.all(&origin, &kinds) {
            Some(true) => request.allow(),
            Some(false) => request.deny(),
            None => {
                let pending = Pending { request: request.clone(), origin, kinds, store: store.clone() };
                self.queue.borrow_mut().push_back(pending);
                if self.queue.borrow().len() == 1 {
                    self.show_next();
                }
                return (true, true);
            }
        }
        (true, false)
    }

    fn show_next(&self) {
        let queue = self.queue.borrow();
        let Some(pending) = queue.front() else {
            self.root.set_visible(false);
            return;
        };
        let actions = pending
            .kinds
            .iter()
            .map(|k| tr(k.entry().2))
            .reduce(|first, second| trf("{first} and {second}", &[("first", &first), ("second", &second)]))
            .unwrap_or_default();
        self.label.set_text(&trf("{site} wants to {actions}.", &[("site", &pending.origin), ("actions", &actions)]));
        self.always.set_visible(pending.kinds.iter().all(|k| k.can_be_remembered()));
        for button in [self.once.clone(), self.always.clone()] {
            button.set_sensitive(false);
            glib::timeout_add_local_once(ARM_DELAY, move || button.set_sensitive(true));
        }
        self.root.set_visible(true);
    }

    fn answer(&self, answer: Answer) {
        let Some(first) = self.queue.borrow_mut().pop_front() else { return };
        let allowed = matches!(answer, Answer::Once | Answer::Always);
        if matches!(answer, Answer::Block | Answer::Always) {
            first.store.set(&first.origin, &first.kinds, allowed);
        }
        // Repeated requests for the same thing get the same answer.
        let (same, rest): (VecDeque<Pending>, VecDeque<Pending>) = self
            .queue
            .take()
            .into_iter()
            .partition(|p| p.origin == first.origin && p.kinds == first.kinds);
        self.queue.replace(rest);
        for pending in std::iter::once(first).chain(same) {
            if allowed {
                pending.request.allow();
            } else {
                pending.request.deny();
            }
        }
        self.show_next();
    }

    /// Denies everything pending: the page that asked is gone.
    pub fn cancel(&self) {
        for pending in self.queue.take() {
            pending.request.deny();
        }
        self.root.set_visible(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_secure_origins_may_ask() {
        assert_eq!(secure_origin("https://A.org:443/x?y").as_deref(), Some("https://a.org"));
        assert_eq!(secure_origin("https://a.org:8443/").as_deref(), Some("https://a.org:8443"));
        assert_eq!(secure_origin("http://localhost:3000/").as_deref(), Some("http://localhost:3000"));
        assert_eq!(secure_origin("http://[::1]/").as_deref(), Some("http://[::1]"));
        assert_eq!(secure_origin("http://a.org/"), None);
        assert_eq!(secure_origin("file:///tmp/a"), None);
    }

    #[test]
    fn decisions_survive_a_round_trip_and_junk_is_ignored() {
        let decisions = parse("https://a.org camera allow\nbad\nhttps://a.org x allow\nhttps://b.org location block\n");
        assert_eq!(decisions.len(), 2);
        assert_eq!(parse(&serialize(&decisions)), decisions);
    }

    #[test]
    fn combined_requests_need_every_permission() {
        let store = Store { file: "/dev/null".into(), decisions: Default::default() };
        let both = [Kind::Camera, Kind::Microphone];
        store.set("o", &[Kind::Camera], true);
        assert_eq!(store.all("o", &both), None);
        store.set("o", &[Kind::Microphone], false);
        assert_eq!(store.all("o", &both), Some(false));
        store.set("o", &[Kind::Screen], true);
        assert_eq!(store.get("o", Kind::Screen), None);
    }
}
