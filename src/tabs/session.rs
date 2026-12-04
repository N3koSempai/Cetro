//! Saving and restoring tabs, and bringing back closed ones.

use super::event::TabEvent;
use super::manager::TabManager;
use super::tab::{Snapshot, Tab};
use crate::reader;
use crate::session::{self, SavedTab, Session};
use crate::url::is_restorable;
use gtk::glib::translate::{from_glib_full, ToGlibPtr};
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use adw::prelude::*;
use webkit6::prelude::*;
use webkit6::WebViewSessionState;

/// Changes within this time are written together.
const SAVE_DELAY: Duration = Duration::from_secs(1);
/// A restored session that survives this long is considered safe.
const SETTLED: Duration = Duration::from_secs(20);

#[derive(Default)]
pub struct SessionState {
    /// `None` until the session is enabled: diagnostic runs never touch it.
    pub file: RefCell<Option<PathBuf>>,
    pub restore: Cell<bool>,
    pub closed: RefCell<Vec<SavedTab>>,
    starting: Cell<bool>,
    pending: Cell<bool>,
    pub restoring: Cell<bool>,
}

/// WebKit returns null for data it does not understand, which the safe binding does not allow for.
fn session_state(data: &[u8]) -> Option<WebViewSessionState> {
    let bytes = glib::Bytes::from(data);
    // SAFETY: the function accepts any bytes and returns an owned reference or null.
    unsafe {
        let state = webkit6::ffi::webkit_web_view_session_state_new(bytes.to_glib_none().0);
        (!state.is_null()).then(|| from_glib_full(state))
    }
}

fn snapshot(saved: &SavedTab) -> Snapshot {
    Snapshot {
        uri: Some(saved.uri.clone()),
        title: saved.title.clone(),
        session: saved.history.as_deref().and_then(session_state),
    }
}

/// What can be saved of a tab; `None` for blank tabs and pages generated in memory.
pub fn record(tab: &Tab) -> Option<SavedTab> {
    let serialize = |s: &WebViewSessionState| s.serialize().map(|b| b.to_vec());
    let (uri, title, history) = match tab.webview() {
        Some(wv) => {
            let uri = wv.uri()?.to_string();
            let title = wv.title().map(|t| t.to_string()).unwrap_or_default();
            if uri == reader::PAGE {
                // The address bar keeps the page being read.
                (tab.url_entry.text().to_string(), title, None)
            } else {
                (uri, title, wv.session_state().as_ref().and_then(serialize))
            }
        }
        None => tab.with_snapshot(|s| {
            Some((s.uri.clone()?, s.title.clone(), s.session.as_ref().and_then(serialize)))
        })?,
    };
    is_restorable(&uri).then_some(SavedTab { uri, title, history, position: 0 })
}

impl TabManager {
    /// Loads the saved session, brings its tabs back and keeps it up to date from now on.
    /// Returns whether any tab was restored.
    pub fn start_session(&self, file: PathBuf) -> bool {
        let saved = session::load(&file);
        let state = &self.session_state;
        state.restore.set(saved.restore);
        state.closed.replace(saved.closed);
        state.file.replace(Some(file));

        let weak = self.weak();
        self.bus.subscribe(move |_: &TabEvent| {
            if let Some(m) = weak.upgrade() {
                m.schedule_save();
            }
        });
        let weak = self.weak();
        self.tab_view().connect_page_reordered(move |_, _, _| {
            if let Some(m) = weak.upgrade() {
                m.schedule_save();
            }
        });

        if !saved.restore || saved.tabs.is_empty() {
            return false;
        }
        // Died while starting last time: bring the tabs back without loading any.
        let crashed = saved.starting;
        state.restoring.set(true);
        let tabs: Vec<Rc<Tab>> = saved
            .tabs
            .iter()
            .map(|saved| {
                let tab = self.open(None, false);
                tab.set_dormant(snapshot(saved));
                if let Some(page) = tab.page.borrow().as_ref() {
                    page.set_title(if saved.title.is_empty() { &saved.uri } else { &saved.title });
                }
                tab
            })
            .collect();
        state.starting.set(true);
        state.restoring.set(false);
        // Written before anything loads, so that dying now is noticed next time.
        self.save_session();
        let weak = self.weak();
        glib::timeout_add_local_once(SETTLED, move || {
            if let Some(m) = weak.upgrade() {
                m.session_state.starting.set(false);
                m.save_session();
            }
        });
        if crashed {
            eprintln!("[session] the last start did not finish: tabs restored without loading");
            self.open(None, true);
        } else if let Some(tab) = tabs.get(saved.selected).or_else(|| tabs.last()) {
            self.show(tab);
        }
        true
    }

    fn schedule_save(&self) {
        let state = &self.session_state;
        if state.file.borrow().is_none() || state.restoring.get() || state.pending.replace(true) {
            return;
        }
        let weak = self.weak();
        glib::timeout_add_local_once(SAVE_DELAY, move || {
            if let Some(m) = weak.upgrade() {
                if m.session_state.pending.get() {
                    m.save_session();
                }
            }
        });
    }

    pub fn session_changed(&self) {
        self.schedule_save();
    }

    pub fn save_session(&self) {
        let state = &self.session_state;
        state.pending.set(false);
        let Some(file) = state.file.borrow().clone() else { return };
        let restore = state.restore.get();
        let mut saved = Session { restore, starting: state.starting.get(), ..Default::default() };
        if restore {
            let current = self.current_tab().map(|t| t.id);
            for tab in self.tabs_in_order() {
                let Some(record) = record(&tab) else { continue };
                if current == Some(tab.id) {
                    saved.selected = saved.tabs.len();
                }
                saved.tabs.push(record);
            }
            saved.closed = state.closed.borrow().clone();
        }
        if let Err(e) = session::save(&file, &saved) {
            eprintln!("[session] cannot save: {e}");
        }
    }

    /// Last write before the window goes away; leaving normally also ends the start-up watch.
    pub fn close_session(&self) {
        self.session_state.starting.set(false);
        self.save_session();
    }

    pub fn restores_session(&self) -> bool {
        self.session_state.restore.get()
    }

    pub fn set_restores_session(&self, restore: bool) {
        self.session_state.restore.set(restore);
        self.save_session();
    }

    pub fn remember_closed(&self, tab: &Tab, position: i32) {
        let Some(mut record) = record(tab) else { return };
        record.position = position;
        let mut closed = self.session_state.closed.borrow_mut();
        closed.push(record);
        let excess = closed.len().saturating_sub(session::MAX_CLOSED);
        closed.drain(..excess);
    }

    /// Brings back the last closed tab where it was.
    pub fn reopen_closed(&self) {
        let Some(saved) = self.session_state.closed.borrow_mut().pop() else { return };
        let tab = self.open(None, false);
        tab.set_dormant(snapshot(&saved));
        if let Some(page) = tab.page.borrow().as_ref() {
            page.set_title(&saved.title);
            self.tab_view().reorder_page(page, saved.position.clamp(0, self.tab_view().n_pages() - 1));
        }
        self.show(&tab);
        self.session_changed();
    }

    /// Menu entries of the session: reopening and the restore switch.
    pub fn session_actions(self: &Rc<Self>, window: &adw::ApplicationWindow) {
        let reopen = gio::SimpleAction::new("reopen-tab", None);
        let m = self.clone();
        reopen.connect_activate(move |_, _| m.reopen_closed());
        window.add_action(&reopen);

        let restore = gio::SimpleAction::new_stateful("restore-session", None, &self.restores_session().to_variant());
        let m = self.clone();
        restore.connect_activate(move |action, _| {
            let on = !m.restores_session();
            m.set_restores_session(on);
            action.set_state(&on.to_variant());
        });
        window.add_action(&restore);
    }
}
