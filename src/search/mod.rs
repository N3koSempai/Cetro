//! Buscador común: instancias SearXNG descubiertas en searx.space.
//!
//! Mantiene la lista (caché en disco, refresco cada 24 h, *stale-if-error*) y elige instancia,
//! apartando temporalmente las que fallan. No depende de la UI.

pub mod engine;
mod hidden;
mod instances;
pub mod web;

use crate::i18n::{tr, trf};
use gtk::glib;
use instances::List;
use soup::prelude::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SOURCE_URL: &str = "https://searx.space/data/instances.json";
const MAX_BYTES: usize = 10 * 1024 * 1024;
const TIMEOUT_SECS: u32 = 20;
const COOLDOWN_BASE: Duration = Duration::from_secs(5 * 60);
const COOLDOWN_MAX: Duration = Duration::from_secs(24 * 60 * 60);

/// Lee la página de resultados de SearXNG (mundo JS aislado). Lo usan el WebView oculto y las pestañas.
pub const EXTRACT_SCRIPT: &str = include_str!("extract.js");
pub const EXTRACT_WORLD: &str = "cetro-extract";

/// ¿La salida de `EXTRACT_SCRIPT` es una página de resultados completa y vacía porque algún motor falló?
/// Sin motores caídos, una página vacía es una búsqueda sin hallazgos y se respeta tal cual.
pub fn failed_empty(json: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return false };
    v["done"].as_bool() == Some(true)
        && v["count"].as_u64() == Some(0)
        && v["engineErrors"].as_bool() == Some(true)
}

/// What the common search makes of the page an instance served.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    Results,
    /// A results page with nothing and no engine failure: true only if other instances agree,
    /// since some answer every query like this.
    Empty,
    /// A results page that is no use: empty because engines failed, or about something else.
    Useless,
    /// A check that needs the person: the page stays for them to solve it.
    Captcha,
    /// Not a results page (yet): an automatic anti-bot check, an error page of the instance...
    NotResults,
}

/// Judges the output of `EXTRACT_SCRIPT` for `query`.
pub fn judge(json: &str, query: &str) -> Verdict {
    let v = serde_json::from_str::<serde_json::Value>(json).unwrap_or_default();
    if v["captcha"].as_bool() == Some(true) {
        Verdict::Captcha
    } else if v["done"].as_bool() != Some(true) {
        Verdict::NotResults
    } else if failed_empty(json) || off_topic(&v, query) {
        Verdict::Useless
    } else if v["count"].as_u64() == Some(0) {
        Verdict::Empty
    } else {
        Verdict::Results
    }
}

/// Whether no result at all mentions any word (of more than 3 letters) of the query, as happens
/// when an instance's engines answer with unrelated pages.
fn off_topic(page: &serde_json::Value, query: &str) -> bool {
    let query = web::fold(query);
    let terms: Vec<&str> = query.split(|c: char| !c.is_alphanumeric()).filter(|t| t.chars().count() > 3).collect();
    let Some(items) = page["items"].as_array() else { return false };
    !terms.is_empty()
        && !items.is_empty()
        && !items.iter().any(|item| {
            let text: Vec<&str> = ["title", "snippet", "url"].iter().filter_map(|k| item[*k].as_str()).collect();
            let text = web::fold(&text.join(" "));
            terms.iter().any(|t| text.contains(t))
        })
}

type Waiter = Box<dyn FnOnce(Result<(), String>)>;

struct Cooldown {
    failures: u32,
    until: Instant,
}

#[derive(Default)]
struct State {
    list: Option<List>,
    /// Solo en memoria: al reiniciar la app todas vuelven a tener oportunidad.
    cooldowns: HashMap<String, Cooldown>,
    refreshing: bool,
    waiters: Vec<Waiter>,
}

#[derive(Default)]
pub struct SearchService {
    state: RefCell<State>,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn cache_path() -> PathBuf {
    glib::user_cache_dir().join("instances.json")
}

/// URL de resultados de `query` en la instancia `base`.
pub fn search_url(base: &str, query: &str) -> String {
    format!("{base}search?q={}", crate::url::encode_query(query))
}

async fn download() -> Result<List, String> {
    let session = soup::Session::new();
    session.set_timeout(TIMEOUT_SECS);
    session.set_user_agent(concat!("CetroBrowser/", env!("CARGO_PKG_VERSION")));
    let msg = soup::Message::new("GET", SOURCE_URL).map_err(|e| e.to_string())?;
    let body = session
        .send_and_read_future(&msg, glib::Priority::DEFAULT)
        .await
        .map_err(|e| e.to_string())?;
    if msg.status() != soup::Status::Ok {
        return Err(trf("searx.space answered {status}", &[("status", &format!("{:?}", msg.status()))]));
    }
    if body.len() > MAX_BYTES {
        return Err(tr("response too large"));
    }
    instances::parse_source(&body, now_secs())
}

fn save(list: &List) -> std::io::Result<()> {
    let path = cache_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Escritura atómica: nunca queda una caché a medias.
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, instances::to_cache(list))?;
    std::fs::rename(tmp, path)
}

impl SearchService {
    /// Carga la caché y, si falta o está caducada, la refresca en segundo plano.
    pub fn new() -> Rc<Self> {
        let service = Rc::new(Self::default());
        service.state.borrow_mut().list = std::fs::read(cache_path())
            .ok()
            .and_then(|b| instances::from_cache(&b));
        service.refresh_if_stale();
        service
    }

    pub fn has_list(&self) -> bool {
        self.state.borrow().list.is_some()
    }

    /// Sin bloquear: si la lista falta o caducó, la descarga. La anterior sigue en uso mientras tanto.
    pub fn refresh_if_stale(self: &Rc<Self>) {
        let stale = self.state.borrow().list.as_ref().is_none_or(|l| l.is_stale(now_secs()));
        if stale {
            self.refresh();
        }
    }

    /// Llama a `done` cuando haya una lista utilizable, o con el error si no se pudo obtener.
    pub fn when_ready(self: &Rc<Self>, done: impl FnOnce(Result<(), String>) + 'static) {
        if self.has_list() {
            done(Ok(()));
            return;
        }
        self.state.borrow_mut().waiters.push(Box::new(done));
        self.refresh();
    }

    fn refresh(self: &Rc<Self>) {
        if std::mem::replace(&mut self.state.borrow_mut().refreshing, true) {
            return;
        }
        let service = self.clone();
        glib::spawn_future_local(async move {
            let result = download().await;
            let (waiters, outcome) = {
                let mut s = service.state.borrow_mut();
                s.refreshing = false;
                let outcome = match result {
                    Ok(list) => {
                        if let Err(e) = save(&list) {
                            eprintln!("[search] cannot save the list: {e}");
                        }
                        s.list = Some(list);
                        Ok(())
                    }
                    Err(e) => {
                        eprintln!("[search] cannot update the list of instances: {e}");
                        // Si hay una lista anterior, se conserva y se sigue usando.
                        if s.list.is_some() { Ok(()) } else { Err(e) }
                    }
                };
                (std::mem::take(&mut s.waiters), outcome)
            };
            // Fuera del préstamo: los oyentes vuelven a consultar el servicio.
            for w in waiters {
                w(outcome.clone());
            }
        });
    }

    /// La mejor instancia que no esté apartada ni en `exclude`.
    pub fn pick(&self, exclude: &[String]) -> Option<String> {
        let s = self.state.borrow();
        let now = Instant::now();
        s.list
            .as_ref()?
            .instances
            .iter()
            .map(|i| &i.url)
            .find(|u| !exclude.contains(u) && s.cooldowns.get(*u).is_none_or(|c| c.until <= now))
            .cloned()
    }

    /// Aparta una instancia que ha fallado, con espera exponencial.
    pub fn penalize(&self, url: &str) {
        let mut s = self.state.borrow_mut();
        let c = s
            .cooldowns
            .entry(url.to_string())
            .or_insert(Cooldown { failures: 0, until: Instant::now() });
        c.failures += 1;
        let wait = COOLDOWN_BASE.saturating_mul(1 << (c.failures - 1).min(16)).min(COOLDOWN_MAX);
        c.until = Instant::now() + wait;
    }
}

#[cfg(test)]
mod tests {
    use super::{failed_empty, judge, Verdict};

    #[test]
    fn served_pages_are_judged() {
        let page = r#"{"done":true,"count":1,"items":[{"title":"Google Chrome","url":"https://g.co/chrome","snippet":"A browser"}]}"#;
        assert_eq!(judge(page, "flatpak sandbox"), Verdict::Useless);
        assert_eq!(judge(page, "chrome download"), Verdict::Results);
        // Nothing to compare with: the page is taken as it comes.
        assert_eq!(judge(page, "c ++"), Verdict::Results);
        assert_eq!(judge(r#"{"done":true,"count":0,"items":[]}"#, "flatpak"), Verdict::Empty);
        assert_eq!(judge(r#"{"done":false,"captcha":false}"#, "flatpak"), Verdict::NotResults);
        assert_eq!(judge(r#"{"done":false,"captcha":true}"#, "flatpak"), Verdict::Captcha);
        assert_eq!(judge("", "flatpak"), Verdict::NotResults);
    }

    #[test]
    fn vacia_con_motores_caidos_cuenta_como_fallo() {
        assert!(failed_empty(r#"{"done":true,"count":0,"engineErrors":true}"#));
        // Sin fallos de motores es una búsqueda sin hallazgos; con resultados o sin terminar, tampoco.
        assert!(!failed_empty(r#"{"done":true,"count":0,"engineErrors":false}"#));
        assert!(!failed_empty(r#"{"done":true,"count":4,"engineErrors":true}"#));
        assert!(!failed_empty(r#"{"done":false,"count":0,"engineErrors":true}"#));
        assert!(!failed_empty("no es json"));
    }
}
