//! Saved logins.
//!
//! Passwords live in the system keyring (inside Flatpak, through the secret portal). They are
//! offered for saving after the person submits them, and filled only when the person asks, only
//! on the exact secure origin they were saved on. Nothing is ever filled on load.

use crate::i18n::{tr, trf};
use crate::permissions::secure_origin;
use gtk::prelude::*;
use gtk::{gio, glib};
use libsecret::prelude::*;
use libsecret::{Schema, SchemaAttributeType, SchemaFlags, SearchFlags};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use webkit6::prelude::*;
use webkit6::{UserContentInjectedFrames, UserContentManager, UserScript, UserScriptInjectionTime, WebView};

const SCHEMA: &str = "io.github.N3koSempai.Cetro.Login";
const WORLD: &str = "cetro-logins";
const HANDLER: &str = "cetroLogin";
const CAPTURE: &str = include_str!("capture.js");
const FILL: &str = include_str!("fill.js");
const MAX_USERNAME: usize = 320;
const MAX_PASSWORD: usize = 4096;

#[derive(PartialEq)]
struct Login {
    origin: String,
    username: String,
    password: String,
}

/// Validates what the capture script sent.
fn parse_login(message: &str) -> Option<Login> {
    let value: serde_json::Value = serde_json::from_str(message).ok()?;
    let field = |name: &str| value.get(name)?.as_str().map(String::from);
    let login = Login { origin: field("origin")?, username: field("username")?, password: field("password")? };
    let valid = secure_origin(&login.origin).as_deref() == Some(login.origin.as_str())
        && !login.password.is_empty()
        && login.password.len() <= MAX_PASSWORD
        && login.username.len() <= MAX_USERNAME;
    valid.then_some(login)
}

#[derive(Default, Debug, PartialEq)]
struct Preferences {
    disabled: bool,
    /// Origins whose logins are never offered for saving.
    never: BTreeSet<String>,
}

fn parse_preferences(text: &str) -> Preferences {
    let mut preferences = Preferences::default();
    for line in text.lines() {
        if line == "disabled" {
            preferences.disabled = true;
        } else if let Some(origin) = line.strip_prefix("never ") {
            preferences.never.insert(origin.to_string());
        }
    }
    preferences
}

fn serialize_preferences(preferences: &Preferences) -> String {
    let mut text: String = preferences.never.iter().map(|o| format!("never {o}\n")).collect();
    if preferences.disabled {
        text.push_str("disabled\n");
    }
    text
}

fn attributes<'a>(origin: &'a str, username: &'a str) -> HashMap<&'a str, &'a str> {
    HashMap::from([("origin", origin), ("username", username)])
}

pub struct Passwords {
    schema: Schema,
    file: PathBuf,
    preferences: RefCell<Preferences>,
    /// The bar that offers to save.
    pub bar: gtk::Box,
    question: gtk::Label,
    save: gtk::Button,
    offered: RefCell<Option<Login>>,
    /// Only the latest submitted login is offered.
    serial: Cell<u64>,
}

impl Passwords {
    pub fn new(file: PathBuf) -> Rc<Self> {
        let schema = Schema::new(
            SCHEMA,
            SchemaFlags::NONE,
            HashMap::from([("origin", SchemaAttributeType::String), ("username", SchemaAttributeType::String)]),
        );
        let preferences = std::fs::read_to_string(&file).map(|t| parse_preferences(&t)).unwrap_or_default();

        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        bar.add_css_class("toolbar");
        bar.set_visible(false);
        let question = gtk::Label::builder().hexpand(true).xalign(0.0).wrap(true).build();
        let never = gtk::Button::with_label(&tr("Never for this site"));
        let later = gtk::Button::with_label(&tr("Not now"));
        let save = gtk::Button::with_label(&tr("Save"));
        save.add_css_class("suggested-action");
        bar.append(&question);
        for button in [&never, &later, &save] {
            bar.append(button);
        }

        let this = Rc::new(Self {
            schema,
            file,
            preferences: RefCell::new(preferences),
            bar,
            question,
            save,
            offered: Default::default(),
            serial: Cell::new(0),
        });
        let weak = Rc::downgrade(&this);
        never.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                if let Some(login) = p.dismiss() {
                    p.preferences.borrow_mut().never.insert(login.origin);
                    p.write_preferences();
                }
            }
        });
        let weak = Rc::downgrade(&this);
        later.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.dismiss();
            }
        });
        let weak = Rc::downgrade(&this);
        this.save.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.store_offered();
            }
        });
        this
    }

    /// Starts watching the forms of the pages of the view that uses `content`.
    pub fn watch(self: &Rc<Self>, content: &UserContentManager) {
        let weak = Rc::downgrade(self);
        content.connect_script_message_received(Some(HANDLER), move |_, value| {
            if let (Some(p), Some(login)) = (weak.upgrade(), parse_login(&value.to_str())) {
                p.offer(login);
            }
        });
        content.register_script_message_handler(HANDLER, Some(WORLD));
        content.add_script(&UserScript::for_world(
            CAPTURE,
            UserContentInjectedFrames::TopFrame,
            UserScriptInjectionTime::Start,
            WORLD,
            &["https://*/*", "http://localhost/*", "http://127.0.0.1/*"],
            &[],
        ));
    }

    pub fn offers_to_save(&self) -> bool {
        !self.preferences.borrow().disabled
    }

    pub fn set_offers_to_save(&self, offer: bool) {
        self.preferences.borrow_mut().disabled = !offer;
        self.write_preferences();
        if !offer {
            self.dismiss();
        }
    }

    pub fn never_saved(&self) -> Vec<String> {
        self.preferences.borrow().never.iter().cloned().collect()
    }

    pub fn offer_again(&self, origin: &str) {
        self.preferences.borrow_mut().never.remove(origin);
        self.write_preferences();
    }

    fn write_preferences(&self) {
        let text = serialize_preferences(&self.preferences.borrow());
        if let Err(e) = std::fs::write(&self.file, text) {
            eprintln!("[passwords] cannot save {}: {e}", self.file.display());
        }
    }

    /// Asks whether to save, unless it is already saved like this.
    fn offer(self: &Rc<Self>, login: Login) {
        {
            let preferences = self.preferences.borrow();
            if preferences.disabled || preferences.never.contains(&login.origin) {
                return;
            }
        }
        let serial = self.serial.get() + 1;
        self.serial.set(serial);
        let this = self.clone();
        glib::spawn_future_local(async move {
            let saved = this.password(&login.origin, &login.username).await;
            if this.serial.get() != serial {
                return;
            }
            let update = match saved {
                Ok(Some(password)) if password == login.password => return,
                Ok(saved) => saved.is_some(),
                Err(e) => {
                    eprintln!("[passwords] keyring: {e}");
                    return;
                }
            };
            // Whole sentences: other languages cannot be assembled from parts.
            let values = [("site", login.origin.as_str()), ("user", login.username.as_str())];
            let question = match (update, login.username.is_empty()) {
                (true, true) => trf("Update the password on {site}?", &values),
                (true, false) => trf("Update the password of {user} on {site}?", &values),
                (false, true) => trf("Save the password on {site}?", &values),
                (false, false) => trf("Save the password of {user} on {site}?", &values),
            };
            this.question.set_text(&question);
            this.save.set_label(&if update { tr("Update") } else { tr("Save") });
            this.offered.replace(Some(login));
            this.bar.set_visible(true);
        });
    }

    fn dismiss(&self) -> Option<Login> {
        self.bar.set_visible(false);
        self.offered.take()
    }

    fn store_offered(self: &Rc<Self>) {
        let Some(login) = self.dismiss() else { return };
        let this = self.clone();
        glib::spawn_future_local(async move {
            let label = format!("Cetro: {}", login.origin);
            let stored = libsecret::password_store_future(
                Some(&this.schema),
                attributes(&login.origin, &login.username),
                Some(libsecret::COLLECTION_DEFAULT.as_str()),
                &label,
                &login.password,
            )
            .await;
            if let Err(e) = stored {
                // Said where the person was looking: they think it was saved.
                this.question.set_text(&trf("Could not save the password: {error}", &[("error", &e.to_string())]));
                this.offered.replace(Some(login));
                this.bar.set_visible(true);
            }
        });
    }

    async fn password(&self, origin: &str, username: &str) -> Result<Option<glib::GString>, glib::Error> {
        libsecret::password_lookup_future(Some(&self.schema), attributes(origin, username)).await
    }

    /// Saved `(origin, username)` pairs, of one origin or of all. Secrets are not read.
    pub async fn logins(&self, origin: Option<&str>) -> Vec<(String, String)> {
        let wanted: HashMap<&str, &str> = origin.map(|o| HashMap::from([("origin", o)])).unwrap_or_default();
        let found = libsecret::password_search_future(Some(&self.schema), wanted, SearchFlags::ALL).await;
        let mut logins: Vec<(String, String)> = match found {
            Ok(items) => items
                .iter()
                .filter_map(|item| {
                    let mut attributes = item.attributes();
                    Some((attributes.remove("origin")?, attributes.remove("username")?))
                })
                .collect(),
            Err(e) => {
                eprintln!("[passwords] keyring: {e}");
                Vec::new()
            }
        };
        logins.sort();
        logins
    }

    /// Types a saved login into the page, if it is still on its origin.
    pub fn fill(self: &Rc<Self>, wv: &WebView, origin: String, username: String) {
        let (this, wv) = (self.clone(), wv.clone());
        glib::spawn_future_local(async move {
            let Ok(Some(password)) = this.password(&origin, &username).await else { return };
            // The page may have changed while the keyring was being unlocked.
            if wv.uri().and_then(|u| secure_origin(&u)).as_deref() != Some(origin.as_str()) {
                return;
            }
            let arguments = glib::VariantDict::new(None);
            arguments.insert_value("origin", &origin.to_variant());
            arguments.insert_value("username", &username.to_variant());
            arguments.insert_value("password", &password.as_str().to_variant());
            if let Err(e) = wv.call_async_javascript_function_future(FILL, Some(&arguments.end()), Some(WORLD), None).await {
                eprintln!("[passwords] cannot fill: {e}");
            }
        });
    }

    /// Copies a saved password to the clipboard.
    pub fn copy(self: &Rc<Self>, origin: String, username: String) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            if let (Ok(Some(password)), Some(display)) =
                (this.password(&origin, &username).await, gtk::gdk::Display::default())
            {
                display.clipboard().set_text(&password);
            }
        });
    }

    pub fn forget(&self, origin: &str, username: &str) {
        let removed = libsecret::password_clear_sync(
            Some(&self.schema),
            attributes(origin, username),
            gio::Cancellable::NONE,
        );
        if let Err(e) = removed {
            eprintln!("[passwords] cannot delete: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(origin: &str, password: &str) -> String {
        serde_json::json!({ "origin": origin, "username": "u", "password": password }).to_string()
    }

    #[test]
    fn only_secure_origins_with_a_password_are_accepted() {
        assert!(parse_login(&message("https://a.org", "p")).is_some());
        assert!(parse_login(&message("http://a.org", "p")).is_none());
        assert!(parse_login(&message("https://a.org/path", "p")).is_none());
        assert!(parse_login(&message("https://a.org", "")).is_none());
        assert!(parse_login("{}").is_none());
    }

    #[test]
    fn preferences_survive_a_round_trip() {
        let preferences = Preferences { disabled: true, never: BTreeSet::from(["https://a.org".to_string()]) };
        assert_eq!(parse_preferences(&serialize_preferences(&preferences)), preferences);
    }
}
