//! Búsqueda web para la IA: reúne resultados pertinentes de una o varias instancias.
//!
//! Reglas: los pertinentes se suman entre instancias hasta reunir [`WANTED_RESULTS`]. Tras
//! [`FIRST_ROUND`] instancias: si hay algún resultado, se usa; si no hay ninguno y al menos
//! [`EMPTY_VERDICT`] buscaron sin encontrar nada, se da por hecho que no hay resultados; si no
//! (fallaron), se sigue hasta reunirlos o probar [`MAX_INSTANCES`]. Ante un CAPTCHA no se consulta ninguna otra hasta que la persona lo resuelva;
//! si lo abandona, la búsqueda termina.

use crate::i18n::{tr, trf, trn, user_language};
use super::engine::SearchEngine;
use super::hidden::{HiddenSearch, Page};
use super::SearchService;
use soup::prelude::*;
use crate::ai::Picture;
use gtk::glib;
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

const FIRST_ROUND: usize = 5;
const EMPTY_VERDICT: usize = 3;
const MAX_INSTANCES: usize = 20;
const WANTED_RESULTS: usize = 3;
/// Pausa entre peticiones: son servidores de voluntarios.
pub const PAUSE: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

pub struct Found {
    pub hits: Vec<Hit>,
    /// Instancia que más resultados aportó.
    pub instance: String,
    /// The person gave up on a verification: no further searches should be made.
    pub abandoned: bool,
}

pub struct Failure {
    pub message: String,
    /// Same meaning as [`Found::abandoned`].
    pub abandoned: bool,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self { message, abandoned: false }
    }
}

/// Búsqueda de imágenes en una instancia que ya respondió. Vacía si no hay o no se puede.
pub async fn images(base: &str, query: &str, parent: Option<gtk::Window>) -> Vec<Picture> {
    if base.is_empty() {
        return Vec::new();
    }
    glib::timeout_future(PAUSE).await;
    let hidden = HiddenSearch::new();
    let target = format!("{}&language={}&categories=images", super::search_url(base, query), user_language());
    let mut page = hidden.load(&target).await;
    if page.captcha {
        match hidden.solve(&target, parent.as_ref()).await {
            Some(solved) => page = solved,
            None => return Vec::new(),
        }
    }
    log(base, &page, page.items.len());
    page.items
        .iter()
        .map(|item| Picture {
            image: field(item, "image"),
            page: field(item, "url"),
            title: field(item, "title"),
        })
        .collect()
}

fn field(item: &Value, key: &str) -> String {
    item[key].as_str().unwrap_or_default().to_string()
}

/// Minúsculas y sin tildes, para comparar palabras.
pub fn fold(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' => 'a',
            'é' => 'e',
            'í' => 'i',
            'ó' => 'o',
            'ú' | 'ü' => 'u',
            c => c,
        })
        .collect()
}

/// Resultados cuyo título o extracto contienen al menos un término (de más de 3 letras) de la
/// consulta. Solo se aceptan enlaces web.
fn relevant(page: &Page, query: &str) -> Vec<Hit> {
    let folded = fold(query);
    let terms: Vec<&str> = folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.chars().count() > 3)
        .collect();
    page.items
        .iter()
        .map(|item| Hit {
            title: field(item, "title"),
            url: field(item, "url"),
            snippet: field(item, "snippet"),
        })
        .filter(|hit| hit.url.starts_with("https://") || hit.url.starts_with("http://"))
        .filter(|hit| {
            let text = fold(&format!("{} {}", hit.title, hit.snippet));
            // Sin términos que comparar (todos cortos) no se descarta nada.
            terms.is_empty() || terms.iter().any(|t| text.contains(*t))
        })
        .collect()
}

/// Qué pasó con una instancia que no aportó resultados pertinentes, o con una que sí.
#[derive(Debug, PartialEq)]
enum Outcome {
    Found,
    /// Buscó, pero no encontró nada sobre la consulta.
    NoMatch,
    /// No llegó a buscar: conexión, error HTTP, verificación o motores caídos.
    Failed,
}

fn outcome(page: &Page, hits: usize) -> Outcome {
    if hits > 0 {
        Outcome::Found
    } else if !page.items.is_empty() {
        Outcome::NoMatch
    } else if page.done && !page.engine_errors && page.status.is_none_or(|s| s < 400) {
        Outcome::NoMatch
    } else {
        // Una página vacía con motores caídos no demuestra que no haya resultados.
        Outcome::Failed
    }
}

#[derive(Debug, PartialEq)]
enum Next {
    Continue,
    Stop,
    NoResults,
}

/// Decisión tras probar `tried` instancias (`exhausted`: no quedan más por probar).
fn next_step(tried: usize, results: usize, no_match: usize, exhausted: bool) -> Next {
    if results >= WANTED_RESULTS {
        return Next::Stop;
    }
    // El veredicto de la primera ronda; si la lista se acaba antes, se aplica entonces.
    if tried == FIRST_ROUND || (exhausted && tried < FIRST_ROUND) {
        if results > 0 {
            return Next::Stop;
        }
        if no_match >= EMPTY_VERDICT {
            return Next::NoResults;
        }
    }
    if exhausted || tried >= MAX_INSTANCES {
        Next::Stop
    } else {
        Next::Continue
    }
}

/// `when_ready` como futuro.
async fn ready(service: &Rc<SearchService>) -> Result<(), String> {
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    service.when_ready(move |r| *out.borrow_mut() = Some(r));
    loop {
        if let Some(r) = slot.take() {
            return r;
        }
        glib::timeout_future(Duration::from_millis(100)).await;
    }
}

fn log(base: &str, page: &Page, hits: usize) {
    if std::env::var_os("CETRO_DEBUG").is_none() && std::env::var_os("CETRO_ASK").is_none() {
        return;
    }
    eprintln!(
        "[web] {base} → {} results, {hits} relevant, {:.1} s (HTTP {})",
        page.items.len(),
        page.elapsed.as_secs_f32(),
        page.status.map_or("?".into(), |s| s.to_string()),
    );
    if page.items.is_empty() {
        eprintln!("[web]   engines with errors: {} “{}” {}", page.engine_errors, page.title, page.excerpt);
    }
}

/// Results of Google that go through its own redirect, at most.
const MAX_REDIRECTS: usize = 10;

/// Whether `url` is one of Google's redirects, which hide the address of the result.
fn is_redirect(url: &str) -> bool {
    let Ok(uri) = glib::Uri::parse(url, glib::UriFlags::NONE) else { return false };
    uri.host().is_some_and(|h| h.starts_with("www.google.")) && matches!(uri.path().as_str(), "/goto" | "/url")
}

/// Where a redirect points to, asked without following it and without cookies.
async fn destination(session: &soup::Session, url: &str) -> Option<String> {
    let message = soup::Message::new("GET", url).ok()?;
    message.add_flags(soup::MessageFlags::NO_REDIRECT);
    session.send_future(&message, glib::Priority::DEFAULT).await.ok()?;
    let location = message.response_headers()?.one("Location")?.to_string();
    (location.starts_with("https://") || location.starts_with("http://")).then_some(location)
}

/// Replaces the redirects with their destination, dropping those that do not give one.
async fn resolve(hits: Vec<Hit>) -> Vec<Hit> {
    let session = soup::Session::new();
    session.set_timeout(8);
    let pending: Vec<_> = hits
        .into_iter()
        .take(MAX_REDIRECTS)
        .map(|mut hit| {
            let session = session.clone();
            glib::spawn_future_local(async move {
                if is_redirect(&hit.url) {
                    hit.url = destination(&session, &hit.url).await?;
                }
                Some(hit)
            })
        })
        .collect();
    let mut out = Vec::new();
    for task in pending {
        if let Ok(Some(hit)) = task.await {
            out.push(hit);
        }
    }
    out
}

/// One search in an engine other than SearXNG. A check is shown to the person. `None` when it gives
/// nothing usable (check not completed, no results, or a page that could not be read).
pub async fn direct(engine: SearchEngine, query: &str, parent: Option<gtk::Window>) -> Option<Vec<Hit>> {
    let mut target = engine.url(query)?;
    if engine == SearchEngine::Google {
        target.push_str(&format!("&hl={}", user_language()));
    }
    let hidden = HiddenSearch::for_engines();
    let mut page = hidden.load(&target).await;
    if page.captcha {
        page = hidden.solve(&target, parent.as_ref()).await?;
    }
    let hits = relevant(&page, query);
    log(engine.name(), &page, hits.len());
    let hits = resolve(hits).await;
    (!hits.is_empty()).then_some(hits)
}

pub async fn search(
    service: &Rc<SearchService>,
    query: &str,
    parent: Option<gtk::Window>,
) -> Result<Found, Failure> {
    ready(service)
        .await
        .map_err(|e| trf("Could not get the list of instances: {error}", &[("error", &e)]))?;

    let hidden = HiddenSearch::new();
    let mut tried = Vec::new();
    let mut results: Vec<Hit> = Vec::new();
    let mut no_match = 0;
    let mut abandoned = false;
    let mut best: Option<(String, usize)> = None;
    let mut next = service.pick(&tried);
    while let Some(base) = next.take() {
        if !tried.is_empty() {
            glib::timeout_future(PAUSE).await;
        }
        tried.push(base.clone());
        let target = format!("{}&language={}", super::search_url(&base, query), user_language());
        let mut page = hidden.load(&target).await;
        if page.captcha {
            match hidden.solve(&target, parent.as_ref()).await {
                Some(solved) => page = solved,
                None => {
                    service.penalize(&base);
                    if results.is_empty() {
                        return Err(Failure {
                            message: tr("The verification the search engine asked for was not completed."),
                            abandoned: true,
                        });
                    }
                    abandoned = true;
                    break;
                }
            }
        }
        let hits = relevant(&page, query);
        log(&base, &page, hits.len());
        let outcome = outcome(&page, hits.len());
        // Una instancia que buscó bien y no encontró nada no se aparta.
        if outcome == Outcome::Failed || (outcome == Outcome::NoMatch && !page.items.is_empty()) {
            service.penalize(&base);
        }
        if outcome == Outcome::NoMatch {
            no_match += 1;
        }
        let before = results.len();
        for hit in hits {
            if !results.iter().any(|r| r.url == hit.url) {
                results.push(hit);
            }
        }
        let added = results.len() - before;
        if added > best.as_ref().map_or(0, |b| b.1) {
            best = Some((base, added));
        }
        let candidate = service.pick(&tried);
        match next_step(tried.len(), results.len(), no_match, candidate.is_none()) {
            Next::Continue => next = candidate,
            Next::Stop => break,
            Next::NoResults => return Err(tr("There are no results about that.").into()),
        }
    }

    if results.is_empty() {
        Err(trn(
            "The search could not be completed: {n} instance was tried and gave no results. Try again later.",
            "The search could not be completed: {n} instances were tried and gave no results. Try again later.",
            tried.len(),
        )
        .into())
    } else {
        let instance = best.map(|b| b.0).unwrap_or_default();
        Ok(Found { hits: results, instance, abandoned })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_googles_redirects_are_resolved() {
        assert!(is_redirect("https://www.google.com/goto?url=abc"));
        assert!(is_redirect("https://www.google.es/url?q=abc"));
        assert!(!is_redirect("https://example.org/goto?url=abc"));
        assert!(!is_redirect("https://www.google.com/maps"));
    }

    #[test]
    fn pagina_vacia_con_motores_caidos_es_fallo() {
        let mut page = Page { done: true, status: Some(200), ..Page::default() };
        assert_eq!(outcome(&page, 0), Outcome::NoMatch);
        page.engine_errors = true;
        assert_eq!(outcome(&page, 0), Outcome::Failed);
        assert_eq!(outcome(&Page::default(), 0), Outcome::Failed);
    }

    #[test]
    fn tres_busquedas_vacias_de_cinco_es_sin_resultados() {
        assert_eq!(next_step(3, 0, 3, false), Next::Continue);
        assert_eq!(next_step(5, 0, 3, false), Next::NoResults);
        assert_eq!(next_step(3, 0, 3, true), Next::NoResults);
    }

    #[test]
    fn con_fallos_se_sigue_hasta_reunir_resultados_o_veinte() {
        assert_eq!(next_step(5, 0, 2, false), Next::Continue);
        assert_eq!(next_step(6, 1, 2, false), Next::Continue);
        // Pasada la primera ronda ya no se aplica el veredicto de vacío.
        assert_eq!(next_step(9, 0, 6, false), Next::Continue);
        assert_eq!(next_step(7, 3, 2, false), Next::Stop);
        assert_eq!(next_step(20, 0, 0, false), Next::Stop);
        assert_eq!(next_step(12, 0, 0, true), Next::Stop);
    }

    #[test]
    fn en_la_primera_ronda_los_resultados_parciales_bastan() {
        assert_eq!(next_step(4, 1, 3, false), Next::Continue);
        assert_eq!(next_step(5, 1, 3, false), Next::Stop);
        assert_eq!(next_step(1, 3, 0, false), Next::Stop);
    }
}
