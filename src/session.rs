//! The saved session: open tabs and recently closed ones.
//!
//! Losing tabs is the failure to avoid: the file is replaced atomically, the session of the
//! previous run is kept as a backup and an unreadable file is set aside instead of overwritten.

use gtk::glib;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// Closed tabs that can be brought back.
pub const MAX_CLOSED: usize = 25;
const VERSION: i32 = 1;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SavedTab {
    pub uri: String,
    pub title: String,
    /// Serialized back/forward list of WebKit.
    pub history: Option<Vec<u8>>,
    /// Where a closed tab was.
    pub position: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    /// Whether tabs come back on the next start.
    pub restore: bool,
    /// Set while a restored session has not yet proved that it does not kill the app.
    pub starting: bool,
    pub selected: usize,
    pub tabs: Vec<SavedTab>,
    /// Oldest first.
    pub closed: Vec<SavedTab>,
}

impl Default for Session {
    fn default() -> Self {
        Self { restore: true, starting: false, selected: 0, tabs: Vec::new(), closed: Vec::new() }
    }
}

fn write_tab(file: &glib::KeyFile, group: &str, tab: &SavedTab) {
    file.set_string(group, "uri", &tab.uri);
    file.set_string(group, "title", &tab.title);
    file.set_integer(group, "position", tab.position);
    if let Some(history) = &tab.history {
        file.set_string(group, "history", &glib::base64_encode(history));
    }
}

fn read_tabs(file: &glib::KeyFile, prefix: &str) -> Vec<SavedTab> {
    (0..)
        .map(|i| format!("{prefix}{i}"))
        .take_while(|group| file.has_group(group))
        .filter_map(|group| {
            Some(SavedTab {
                uri: file.string(&group, "uri").ok()?.to_string(),
                title: file.string(&group, "title").map(|t| t.to_string()).unwrap_or_default(),
                position: file.integer(&group, "position").unwrap_or(0),
                history: file.string(&group, "history").ok().map(|h| glib::base64_decode(&h)),
            })
        })
        .collect()
}

pub fn serialize(session: &Session) -> String {
    let file = glib::KeyFile::new();
    file.set_integer("session", "version", VERSION);
    file.set_boolean("session", "restore", session.restore);
    file.set_boolean("session", "starting", session.starting);
    file.set_uint64("session", "selected", session.selected as u64);
    file.set_uint64("session", "tabs", session.tabs.len() as u64);
    for (i, tab) in session.tabs.iter().enumerate() {
        write_tab(&file, &format!("tab{i}"), tab);
    }
    for (i, tab) in session.closed.iter().enumerate() {
        write_tab(&file, &format!("closed{i}"), tab);
    }
    file.to_data().to_string()
}

/// `None` when the text is not a complete session of a known version.
pub fn parse(text: &str) -> Option<Session> {
    let file = glib::KeyFile::new();
    file.load_from_data(text, glib::KeyFileFlags::NONE).ok()?;
    if file.integer("session", "version").ok()? != VERSION {
        return None;
    }
    let tabs = read_tabs(&file, "tab");
    if file.uint64("session", "tabs").ok()? != tabs.len() as u64 {
        return None;
    }
    Some(Session {
        restore: file.boolean("session", "restore").unwrap_or(true),
        starting: file.boolean("session", "starting").unwrap_or(false),
        selected: file.uint64("session", "selected").unwrap_or(0) as usize,
        tabs,
        closed: read_tabs(&file, "closed"),
    })
}

fn backup(path: &Path) -> PathBuf {
    path.with_extension("bak")
}

/// Reads the saved session, falling back to the backup, and keeps a copy of what was read.
pub fn load(path: &Path) -> Session {
    let read = |p: &Path| std::fs::read_to_string(p).ok().and_then(|t| parse(&t));
    if let Some(session) = read(path) {
        if let Err(e) = std::fs::copy(path, backup(path)) {
            eprintln!("[session] cannot back up: {e}");
        }
        return session;
    }
    if path.exists() {
        eprintln!("[session] {} is unreadable, kept as .bad", path.display());
        let _ = std::fs::rename(path, path.with_extension("bad"));
    }
    read(&backup(path)).unwrap_or_default()
}

/// Replaces the file atomically; readable by the person only.
pub fn save(path: &Path, session: &Session) -> std::io::Result<()> {
    let temporary = path.with_extension("tmp");
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&temporary)?;
    file.write_all(serialize(session).as_bytes())?;
    file.sync_data()?;
    std::fs::rename(temporary, path)?;
    // Turning restoration off must not leave the old tabs lying around.
    if !session.restore {
        let _ = std::fs::remove_file(backup(path));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Session {
        let tab = |uri: &str| SavedTab {
            uri: uri.into(),
            title: "Título; con\nsaltos = [raros]".into(),
            history: Some(vec![0, 1, 255]),
            position: 2,
        };
        Session {
            restore: true,
            starting: true,
            selected: 1,
            tabs: vec![tab("https://a.org/?x=1;y"), tab("https://b.org/")],
            closed: vec![SavedTab { history: None, ..tab("https://c.org/") }],
        }
    }

    #[test]
    fn round_trip() {
        assert_eq!(parse(&serialize(&sample())), Some(sample()));
    }

    #[test]
    fn truncated_or_foreign_text_is_rejected() {
        let text = serialize(&sample());
        assert_eq!(parse(&text[..text.find("[tab1]").unwrap()]), None);
        assert_eq!(parse(""), None);
        assert_eq!(parse("[session]\nversion=9\n"), None);
    }

    #[test]
    fn a_broken_file_falls_back_to_the_backup() {
        let dir = std::env::temp_dir().join(format!("cetro-session-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session");
        save(&path, &sample()).unwrap();
        assert_eq!(load(&path), sample());
        std::fs::write(&path, "garbage").unwrap();
        assert_eq!(load(&path), sample());
        assert!(path.with_extension("bad").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
