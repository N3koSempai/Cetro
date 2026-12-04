//! Places the person has been to or kept: history, bookmarks and what was picked in the address bar.
//!
//! Ranking is *frecency* with exponential decay. Instead of ageing every row, each one stores
//! `rank = λ·t + ln(score)`: ranks compare correctly at any later time without being rewritten.
//! On top of it, the address bar learns which page was picked after typing something.

use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// A visit counts half after this long.
const HALF_LIFE_SECS: f64 = 30.0 * 86_400.0;
/// Matches ranked before sorting them by relevance to what was typed.
const CANDIDATES: usize = 200;

#[derive(Clone, Copy)]
pub enum Visit {
    /// The person typed or picked the address.
    Typed,
    /// Reached by a link, a redirect or a script.
    Followed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub url: String,
    pub title: String,
    pub bookmarked: bool,
}

/// A match with what it is ordered by.
struct Candidate {
    uses: i64,
    starts: bool,
    rank: f64,
    place: Place,
}

pub struct Places {
    db: Connection,
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn new_rank(old: Option<f64>, now: i64, weight: f64) -> f64 {
    let age = std::f64::consts::LN_2 / HALF_LIFE_SECS * now as f64;
    let score = old.map_or(0.0, |rank| (rank - age).exp());
    age + (score + weight).ln()
}

/// What is searched in: lowercased here because SQLite only folds ASCII.
fn haystack(url: &str, title: &str) -> String {
    format!("{url} {title}").to_lowercase()
}

/// A `LIKE` pattern matching `text` literally.
fn pattern(text: &str) -> String {
    text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

/// The address without scheme and `www.`, as people type it.
pub fn bare(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.strip_prefix("www.").unwrap_or(rest)
}

fn log<T: Default>(result: rusqlite::Result<T>) -> T {
    result.unwrap_or_else(|e| {
        eprintln!("[places] {e}");
        T::default()
    })
}

impl Places {
    /// Opens the database, readable by the person only. Without a usable file the history lasts
    /// as long as the process: the browser must still work.
    pub fn open(file: &Path) -> Self {
        let on_disk = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(file)
            .map_err(|e| e.to_string())
            .and_then(|_| Connection::open(file).map_err(|e| e.to_string()))
            .and_then(|db| Self::prepare(db).map_err(|e| e.to_string()));
        on_disk.unwrap_or_else(|e| {
            eprintln!("[places] cannot use {}: {e}", file.display());
            Self::in_memory()
        })
    }

    pub fn in_memory() -> Self {
        Connection::open_in_memory()
            .and_then(Self::prepare)
            .expect("an in-memory database can always be created")
    }

    fn prepare(db: Connection) -> rusqlite::Result<Self> {
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        // Deleted addresses must not stay readable in the file.
        db.pragma_update(None, "secure_delete", "ON")?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS pages(
                 url TEXT PRIMARY KEY, title TEXT NOT NULL, search TEXT NOT NULL,
                 last_visit INTEGER NOT NULL, rank REAL NOT NULL);
             CREATE INDEX IF NOT EXISTS pages_rank ON pages(rank);
             CREATE TABLE IF NOT EXISTS inputs(
                 input TEXT NOT NULL, url TEXT NOT NULL, uses INTEGER NOT NULL,
                 PRIMARY KEY(input, url));
             CREATE TABLE IF NOT EXISTS bookmarks(
                 url TEXT PRIMARY KEY, title TEXT NOT NULL, search TEXT NOT NULL, added INTEGER NOT NULL);",
        )?;
        Ok(Self { db })
    }

    pub fn record(&self, url: &str, title: &str, visit: Visit, now: i64) {
        let weight = match visit {
            Visit::Typed => 2.0,
            Visit::Followed => 1.0,
        };
        let old: Option<(String, f64)> = log(self
            .db
            .query_row("SELECT title, rank FROM pages WHERE url = ?1", [url], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional());
        let (old_title, old_rank) = old.map_or((String::new(), None), |(t, r)| (t, Some(r)));
        let title = if title.is_empty() { old_title.as_str() } else { title };
        log(self.db.execute(
            "INSERT INTO pages(url, title, search, last_visit, rank) VALUES(?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(url) DO UPDATE SET title = ?2, search = ?3, last_visit = ?4, rank = ?5",
            params![url, title, haystack(url, title), now, new_rank(old_rank, now, weight)],
        ));
    }

    /// Titles often arrive after the visit.
    pub fn set_title(&self, url: &str, title: &str) {
        if title.is_empty() {
            return;
        }
        log(self.db.execute(
            "UPDATE pages SET title = ?2, search = ?3 WHERE url = ?1",
            params![url, title, haystack(url, title)],
        ));
    }

    /// Remembers that `url` was picked after typing `input`.
    pub fn learn(&self, input: &str, url: &str) {
        let input = input.trim().to_lowercase();
        if input.is_empty() {
            return;
        }
        log(self.db.execute(
            "INSERT INTO inputs(input, url, uses) VALUES(?1, ?2, 1)
             ON CONFLICT(input, url) DO UPDATE SET uses = uses + 1",
            params![input, url],
        ));
    }

    /// Best matches for what is being typed: first what was picked before for it, then addresses
    /// that start with it, then bookmarks, then the rest, each group by frecency.
    pub fn suggest(&self, text: &str, limit: usize) -> Vec<Place> {
        let typed = text.trim().to_lowercase();
        if typed.is_empty() {
            return Vec::new();
        }
        let terms: Vec<String> = typed.split_whitespace().map(|t| format!("%{}%", pattern(t))).collect();
        let filter = vec!["search LIKE ? ESCAPE '\\'"; terms.len()].join(" AND ");
        let starts = |url: &str| bare(url).to_lowercase().starts_with(bare(&typed));
        let sql = format!("SELECT url, title, rank FROM pages WHERE {filter} ORDER BY rank DESC LIMIT {CANDIDATES}");
        let mut found: Vec<Candidate> = log(self.db.prepare(&sql).and_then(|mut query| {
            let rows = query
                .query_map(params_from_iter(terms.iter()), |r| {
                    let url: String = r.get(0)?;
                    Ok(Candidate {
                        uses: 0,
                        starts: starts(&url),
                        rank: r.get(2)?,
                        place: Place { url, title: r.get(1)?, bookmarked: false },
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>();
            rows
        }));
        let sql = format!("SELECT url, title FROM bookmarks WHERE {filter} LIMIT {CANDIDATES}");
        let bookmarks: Vec<Place> = log(self.db.prepare(&sql).and_then(|mut query| {
            let rows = query
                .query_map(params_from_iter(terms.iter()), |r| {
                    Ok(Place { url: r.get(0)?, title: r.get(1)?, bookmarked: true })
                })?
                .collect::<rusqlite::Result<Vec<_>>>();
            rows
        }));
        for place in bookmarks {
            match found.iter_mut().find(|f| f.place.url == place.url) {
                Some(known) => known.place.bookmarked = true,
                // Never visited, or its history was deleted.
                None => found.push(Candidate { uses: 0, starts: starts(&place.url), rank: 0.0, place }),
            }
        }
        let learned: Vec<Candidate> = log(self
            .db
            .prepare(
                "SELECT p.url, p.title, p.rank, SUM(i.uses) FROM inputs i JOIN pages p ON p.url = i.url
                 WHERE i.input LIKE ?1 ESCAPE '\\' GROUP BY p.url",
            )
            .and_then(|mut query| {
                let rows = query
                    .query_map([format!("{}%", pattern(&typed))], |r| {
                        Ok(Candidate {
                            uses: r.get(3)?,
                            starts: false,
                            rank: r.get(2)?,
                            place: Place { url: r.get(0)?, title: r.get(1)?, bookmarked: false },
                        })
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>();
                rows
            }));
        for entry in learned {
            match found.iter_mut().find(|f| f.place.url == entry.place.url) {
                Some(known) => known.uses = entry.uses,
                None => {
                    let mut entry = entry;
                    entry.place.bookmarked = self.is_bookmarked(&entry.place.url);
                    found.push(entry);
                }
            }
        }
        found.sort_by(|a, b| {
            b.uses
                .cmp(&a.uses)
                .then(b.starts.cmp(&a.starts))
                .then(b.place.bookmarked.cmp(&a.place.bookmarked))
                .then(b.rank.total_cmp(&a.rank))
        });
        found.into_iter().take(limit).map(|f| f.place).collect()
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        log(self
            .db
            .query_row("SELECT 1 FROM bookmarks WHERE url = ?1", [url], |_| Ok(true))
            .optional()
            .map(|found| found.unwrap_or(false)))
    }

    pub fn add_bookmark(&self, url: &str, title: &str, now: i64) {
        log(self.db.execute(
            "INSERT OR IGNORE INTO bookmarks(url, title, search, added) VALUES(?1, ?2, ?3, ?4)",
            params![url, title, haystack(url, title), now],
        ));
    }

    pub fn remove_bookmark(&self, url: &str) {
        log(self.db.execute("DELETE FROM bookmarks WHERE url = ?1", [url]));
    }

    /// Newest first, optionally only those containing `filter`.
    pub fn bookmarks(&self, filter: &str) -> Vec<Place> {
        let like = format!("%{}%", pattern(&filter.trim().to_lowercase()));
        log(self
            .db
            .prepare("SELECT url, title FROM bookmarks WHERE search LIKE ?1 ESCAPE '\\' ORDER BY added DESC, rowid DESC")
            .and_then(|mut query| {
                let rows = query
                    .query_map([like], |r| Ok(Place { url: r.get(0)?, title: r.get(1)?, bookmarked: true }))?
                    .collect::<rusqlite::Result<Vec<_>>>();
                rows
            }))
    }

    /// Latest visits first, optionally only those containing `filter`.
    pub fn recent(&self, filter: &str, limit: usize) -> Vec<Place> {
        let like = format!("%{}%", pattern(&filter.trim().to_lowercase()));
        log(self
            .db
            .prepare("SELECT url, title FROM pages WHERE search LIKE ?1 ESCAPE '\\' ORDER BY last_visit DESC LIMIT ?2")
            .and_then(|mut query| {
                let rows = query
                    .query_map(params![like, limit as i64], |r| Ok(Place { url: r.get(0)?, title: r.get(1)?, bookmarked: false }))?
                    .collect::<rusqlite::Result<Vec<_>>>();
                rows
            }))
    }

    pub fn forget(&self, url: &str) {
        log(self.db.execute("DELETE FROM pages WHERE url = ?1", [url]));
        log(self.db.execute("DELETE FROM inputs WHERE url = ?1", [url]));
    }

    pub fn clear(&self) {
        log(self.db.execute_batch("DELETE FROM pages; DELETE FROM inputs; PRAGMA wal_checkpoint(TRUNCATE);"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400;

    fn urls(places: Vec<Place>) -> Vec<String> {
        places.into_iter().map(|p| p.url).collect()
    }

    #[test]
    fn old_visits_weigh_less() {
        let p = Places::in_memory();
        let start = 1_800_000_000;
        for _ in 0..3 {
            p.record("https://old.org/", "page", Visit::Followed, start);
        }
        p.record("https://new.org/", "page", Visit::Followed, start + 90 * DAY);
        assert_eq!(urls(p.suggest("page", 5)), ["https://new.org/", "https://old.org/"]);
    }

    #[test]
    fn the_start_of_the_address_and_past_choices_come_first() {
        let p = Places::in_memory();
        for _ in 0..5 {
            p.record("https://other.org/rust", "Rust", Visit::Typed, 1000);
        }
        p.record("https://www.rust-lang.org/", "Language", Visit::Followed, 1000);
        assert_eq!(urls(p.suggest("rust", 5))[0], "https://www.rust-lang.org/");
        p.learn("rus", "https://other.org/rust");
        assert_eq!(urls(p.suggest("ru", 5))[0], "https://other.org/rust");
    }

    #[test]
    fn typed_text_is_literal_and_every_word_must_match() {
        let p = Places::in_memory();
        p.record("https://a.org/", "Árbol 100%", Visit::Typed, 1000);
        assert_eq!(p.suggest("árbol a.org", 5).len(), 1);
        assert_eq!(p.suggest("100%", 5).len(), 1);
        assert!(p.suggest("_", 5).is_empty());
        assert!(p.suggest("árbol b.org", 5).is_empty());
        assert!(p.suggest("  ", 5).is_empty());
    }

    #[test]
    fn bookmarks_are_suggested_and_outlive_the_history() {
        let p = Places::in_memory();
        p.record("https://a.org/page", "Page", Visit::Typed, 1000);
        p.add_bookmark("https://b.org/page", "Page", 1000);
        assert_eq!(urls(p.suggest("page", 5)), ["https://b.org/page", "https://a.org/page"]);
        p.clear();
        assert!(p.is_bookmarked("https://b.org/page"));
        assert_eq!(p.suggest("page", 5).len(), 1);
        p.remove_bookmark("https://b.org/page");
        assert!(p.bookmarks("").is_empty());
    }

    #[test]
    fn forgotten_pages_are_gone() {
        let p = Places::in_memory();
        p.record("https://a.org/", "", Visit::Typed, 1000);
        p.set_title("https://a.org/", "Title");
        assert_eq!(p.recent("title", 5).len(), 1);
        p.forget("https://a.org/");
        assert!(p.recent("", 5).is_empty());
    }
}
