//! Búsqueda con IA: el modelo prepara las búsquedas, se busca en la web, se leen las páginas y
//! Hetairos responde a partir de ellas (ver docs/busqueda-ia.md).

mod captions;
pub(crate) mod hetairos;
mod images;
mod pages;
mod pairing;
mod prompts;
mod query;
mod render;
pub use render::INSTALL_URL;
mod tidy;
mod video;

use crate::i18n::{tr, trf, trn};
use crate::search::web::{self, Found, Hit};
pub use hetairos::Error as HetairosError;
pub use captions::{download as download_captions, is_candidate as is_captions_url, parse as parse_captions, ENABLE_SCRIPT, RESTORE_SCRIPT, WORLD as CAPTIONS_WORLD};
pub use images::Picture;
pub use video::{is_video_page, video_key, missing as no_captions_page, seek_script, starting as video_starting, summarize as summarize_video, Captured, SEEK_PREFIX};
use gtk::glib;
use crate::search::engine::SearchEngine;
use crate::search::SearchService;
use std::rc::Rc;
use std::time::Instant;

/// Botones de las páginas propias: enlaces que intercepta el navegador (las páginas no ejecutan JS).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Retry,
    OpenHetairos,
}

impl Action {
    pub fn uri(self) -> &'static str {
        match self {
            Action::Retry => "cetro-action:retry",
            Action::OpenHetairos => "cetro-action:open-hetairos",
        }
    }

    pub fn from_uri(uri: &str) -> Option<Self> {
        [Action::Retry, Action::OpenHetairos]
            .into_iter()
            .find(|a| a.uri() == uri)
    }
}

/// Abre la ventana de Hetairos. Si no se puede, devuelve la página que lo explica.
pub async fn open_hetairos(question: &str) -> Option<String> {
    let error = hetairos::show_window().await.err()?;
    log(&format!("cannot open Hetairos: {error:?}"));
    // Se conserva la tarjeta de licencia, con el aviso, para poder reintentar.
    let note = match &error {
        HetairosError::NotFound => tr("Could not open it: Hetairos AI was not found."),
        HetairosError::NoLicense => tr("Could not open Hetairos AI."),
        HetairosError::Other(message) => trf("Could not open it: {error}", &[("error", message)]),
    };
    let body = render::problem(&HetairosError::NoLicense, Some(&note));
    Some(render::page(question, &body, &[]))
}

const MAX_SOURCES: usize = 8;
const MAX_SNIPPET_CHARS: usize = 600;
/// Holgado: si Hetairos llega al límite, descarta la respuesta entera.
const MAX_TOKENS: u32 = 2048;
/// The minimum Hetairos accepts; plenty for two lines.
const QUERY_MAX_TOKENS: u32 = 256;

/// The question goes before and after the sources, and no source line starts with its citation
/// number: small models copy that layout into the answer.
fn user_prompt(question: &str, sources: &[Hit], pages: &[Option<String>]) -> String {
    // Web text cannot close its own block.
    let data = |text: &str| text.replace('<', "‹");
    let words = prompts::current();
    let mut out = format!("{}: {question}\n\n", words.question);
    for (i, hit) in sources.iter().enumerate() {
        let snippet: String = hit.snippet.chars().take(MAX_SNIPPET_CHARS).collect();
        let text = pages.get(i).and_then(Option::as_deref).unwrap_or(&snippet);
        let (tag, number) = (words.source, i + 1);
        out.push_str(&format!("<{tag} n=\"{number}\">\n{}\n{}\n</{tag}>\n\n", data(&hit.title), data(text)));
    }
    out.push_str(&format!("{}: {question}", words.question));
    out
}

/// Takes one result of each search in turn, without repeated addresses, so that the first search
/// does not fill every source.
fn merge(lists: Vec<Vec<Hit>>, max: usize) -> Vec<Hit> {
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
    let mut merged: Vec<Hit> = Vec::new();
    for rank in 0..longest {
        for hit in lists.iter().filter_map(|list| list.get(rank)) {
            if merged.len() < max && !merged.iter().any(|m| m.url == hit.url) {
                merged.push(hit.clone());
            }
        }
    }
    merged
}

fn log(message: &str) {
    if std::env::var_os("CETRO_DEBUG").is_some() || std::env::var_os("CETRO_ASK").is_some() {
        eprintln!("[ai] {message}");
    }
}

/// Responde a `question`. `show` recibe la página en cada etapa y devuelve `false` si ya nadie
/// la quiere (pestaña cerrada o en otra dirección): entonces no se sigue.
pub async fn answer(
    search: Rc<SearchService>,
    mut engine: SearchEngine,
    question: String,
    parent: Option<gtk::Window>,
    show: impl Fn(&str) -> bool,
) {
    let present = |body: &str, sources: &[Hit]| show(&render::page(&question, body, sources));
    if !present(&render::progress(&tr("Preparing the search…")), &[]) {
        return;
    }
    let turn = hetairos::turn().await;
    if hetairos::is_unpaired()
        && !present(&render::progress(&tr("If Hetairos asks for permission, answer in its dialog…")), &[])
    {
        return;
    }
    if hetairos::is_busy().await
        && !present(&render::progress(&tr("Preparing the search: waiting for Hetairos to be free…")), &[])
    {
        return;
    }
    let started = Instant::now();
    let reply = hetairos::complete(
        &turn,
        prompts::current().query,
        &format!("{}: {question}", prompts::current().question),
        QUERY_MAX_TOKENS,
    )
    .await;
    drop(turn);
    let plan_secs = started.elapsed().as_secs_f32();
    log(&format!("query in {plan_secs:.1} s: model reply {reply:?}"));
    // Sin IA no hay búsqueda con IA: se informa y no se sigue.
    let reply = match reply {
        Ok(reply) => reply,
        Err(e) => {
            present(&render::problem(&e, None), &[]);
            return;
        }
    };
    // If the model answered with nothing usable, the question is searched as it is.
    let mut queries = query::from_model(&reply);
    if queries.is_empty() {
        queries.push(question.clone());
    }
    let label = trn("Search", "Searches", queries.len());
    let listed: Vec<String> = queries.iter().map(|q| trf("“{query}”", &[("query", q)])).collect();
    let mut searched = format!("{label}: {}", listed.join(" · "));

    // One after another, with a pause: the instances are volunteer servers.
    let started = Instant::now();
    let mut lists = Vec::new();
    // The first search that found something, for the picture.
    let mut first: Option<(String, Found)> = None;
    let mut failure = None;
    for (i, search_query) in queries.iter().enumerate() {
        let step = if queries.len() == 1 {
            tr("Searching the web…")
        } else {
            trf(
                "Searching the web ({current} of {total})…",
                &[("current", &(i + 1).to_string()), ("total", &queries.len().to_string())],
            )
        };
        if !present(&(render::meta(&searched) + &render::progress(&step)), &[]) {
            return;
        }
        if i > 0 {
            glib::timeout_future(web::PAUSE).await;
        }
        if engine != SearchEngine::SearXng {
            if let Some(hits) = web::direct(engine, search_query, parent.clone()).await {
                lists.push(hits.clone());
                // The picture search is SearXNG's, whatever found the sources.
                let instance = search.pick(&[]).unwrap_or_default();
                first.get_or_insert_with(|| (search_query.clone(), Found { hits, instance, abandoned: false }));
                continue;
            }
            // Not asked again for this question, so a refused check does not come back.
            searched.push_str(" · ");
            searched.push_str(&trf("{engine} did not answer, SearXNG was used", &[("engine", engine.name())]));
            log(&format!("{} gave nothing, falling back to SearXNG", engine.name()));
            engine = SearchEngine::SearXng;
        }
        let abandoned = match web::search(&search, search_query, parent.clone()).await {
            Ok(found) => {
                lists.push(found.hits.clone());
                let abandoned = found.abandoned;
                first.get_or_insert_with(|| (search_query.clone(), found));
                abandoned
            }
            Err(e) => {
                log(&e.message);
                failure.get_or_insert(e.message);
                e.abandoned
            }
        };
        if abandoned {
            break;
        }
    }
    let Some((picture_query, mut found)) = first else {
        let message = failure.unwrap_or_default();
        present(&(render::meta(&searched) + &render::status(&message)), &[]);
        return;
    };
    let sources = merge(lists, MAX_SOURCES);
    found.hits = sources.clone();
    let search_secs = started.elapsed().as_secs_f32();
    log(&format!("search: {} sources in {search_secs:.1} s", sources.len()));

    // La imagen se busca mientras se leen las páginas y el modelo escribe.
    let picture = glib::spawn_future_local(images::find(picture_query, found, parent));
    let progress = |message: &str| render::meta(&searched) + &render::progress(message);
    if !present(&progress(&tr("Reading the sources…")), &[]) {
        return;
    }
    let started = Instant::now();
    let mut looked_for: Vec<&str> = queries.iter().map(String::as_str).collect();
    looked_for.push(&question);
    let pages = pages::read(&sources, &pages::terms(&looked_for)).await;
    let read = pages.iter().flatten().count();
    let read_secs = started.elapsed().as_secs_f32();
    log(&format!("reading: {read} pages in {read_secs:.1} s"));
    if !present(&progress(&tr("Waiting for a turn to use the model…")), &[]) {
        return;
    }
    let turn = hetairos::turn().await;
    let waiting = if hetairos::is_busy().await {
        tr("Hetairos is busy. The answer will be generated when it finishes…")
    } else {
        tr("Hetairos is generating the answer. It may take several minutes…")
    };
    if !present(&progress(&waiting), &[]) {
        return;
    }

    let prompt = user_prompt(&question, &sources, &pages);
    let system = prompts::current().answer;
    log(&format!("input: {} characters\n{prompt}", system.len() + prompt.len()));
    let started = Instant::now();
    let result = hetairos::complete(&turn, system, &prompt, MAX_TOKENS).await;
    drop(turn);
    let model_secs = started.elapsed().as_secs_f32();

    let result = result.map(|text| {
        log(&format!("model: {} characters in {model_secs:.1} s\n{text}", text.len()));
        tidy::tidy(&text)
    });

    // El texto no espera a la imagen.
    if let Ok(text) = &result {
        let draft = render::meta(&searched)
            + &render::markdown(text, &sources)
            + &render::progress(&tr("Looking for a picture…"));
        present(&draft, &sources);
    }
    let picture = picture.await.ok().flatten();
    log(&format!("picture: {picture:?}"));

    // The sources only appear under an answer.
    let shown: &[Hit] = if result.is_ok() { &sources } else { &[] };
    let body = match result {
        Ok(text) => {
            render::meta(&searched)
                + &render::with_picture(&render::markdown(&text, &sources), picture.as_ref())
                + &render::meta(&trf(
                    "Prepare: {plan} s · Search: {search} s · Read: {reading} s · Answer: {answer} s · \
                     Pages read: {pages} (only the snippet of the rest). AI can make mistakes: check the sources.",
                    &[
                        ("plan", &format!("{plan_secs:.0}")),
                        ("search", &format!("{search_secs:.0}")),
                        ("reading", &format!("{read_secs:.0}")),
                        ("answer", &format!("{model_secs:.0}")),
                        ("pages", &read.to_string()),
                    ],
                ))
        }
        Err(e) => {
            log(&format!("error after {model_secs:.1} s: {e:?}"));
            render::meta(&searched) + &render::problem(&e, None)
        }
    };
    log(&format!("final page delivered: {}", present(&body, shown)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_alternate_between_searches() {
        let hits = |urls: &[&str]| -> Vec<Hit> {
            urls.iter()
                .map(|url| Hit { title: String::new(), url: url.to_string(), snippet: String::new() })
                .collect()
        };
        let merged = merge(vec![hits(&["a", "b", "c"]), hits(&["a", "d"]), hits(&["e"])], 4);
        let urls: Vec<&str> = merged.iter().map(|h| h.url.as_str()).collect();
        assert_eq!(urls, ["a", "e", "b", "d"]);
    }
}
