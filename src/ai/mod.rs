//! Búsqueda con IA, primera versión: el modelo prepara la búsqueda, se busca en la web y Hetairos
//! resume los extractos.
//! Todavía no lee las páginas ni añade imágenes (ver docs/busqueda-ia.md §10).

mod hetairos;
mod images;
mod query;
mod render;

use crate::search::web::{self, Hit};
pub use images::Picture;
use gtk::glib;
use crate::search::SearchService;
use std::rc::Rc;
use std::time::Instant;

const SYSTEM_PROMPT: &str = include_str!("prompt_resumen.txt");
const MAX_SOURCES: usize = 8;
const MAX_SNIPPET_CHARS: usize = 600;
/// Holgado: si Hetairos llega al límite, descarta la respuesta entera.
const MAX_TOKENS: u32 = 2048;
/// Mínimo que admite Hetairos; la búsqueda es una sola línea.
const QUERY_MAX_TOKENS: u32 = 256;

fn user_prompt(question: &str, sources: &[Hit]) -> String {
    let mut out = String::from("Fuentes:\n");
    for (i, hit) in sources.iter().enumerate() {
        let snippet: String = hit.snippet.chars().take(MAX_SNIPPET_CHARS).collect();
        out.push_str(&format!("[{}] {}\n{}\n\n", i + 1, hit.title, snippet));
    }
    out.push_str(&format!("Pregunta: {question}"));
    out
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
    question: String,
    parent: Option<gtk::Window>,
    show: impl Fn(&str) -> bool,
) {
    let present = |body: &str, sources: &[Hit]| show(&render::page(&question, body, sources));
    if !present(&render::progress("Preparando la búsqueda…"), &[]) {
        return;
    }
    let turn = hetairos::turn().await;
    if hetairos::is_busy().await
        && !present(&render::progress("Preparando la búsqueda: esperando a que Hetairos quede libre…"), &[])
    {
        return;
    }
    let started = Instant::now();
    let reply = hetairos::complete(
        &turn,
        query::PROMPT,
        &format!("Pregunta: {question}"),
        QUERY_MAX_TOKENS,
    )
    .await;
    drop(turn);
    let plan_secs = started.elapsed().as_secs_f32();
    let planned = match &reply {
        Ok(text) => query::from_model(text, &question),
        Err(_) => None,
    };
    let note = if planned.is_some() { "" } else { " (preparada sin IA)" };
    let search_query = planned.unwrap_or_else(|| query::without_filler(&question));
    log(&format!("consulta en {plan_secs:.1} s: respuesta del modelo {reply:?} → «{search_query}»{note}"));
    let searched = format!("Búsqueda: «{search_query}»{note}");

    if !present(
        &(render::meta(&searched) + &render::progress("Buscando en internet…")),
        &[],
    ) {
        return;
    }

    let started = Instant::now();
    let mut found = match web::search(&search, &search_query, parent.clone()).await {
        Ok(found) => found,
        Err(e) => {
            log(&e);
            present(&(render::meta(&searched) + &render::status(&e)), &[]);
            return;
        }
    };
    found.hits.truncate(MAX_SOURCES);
    let sources = found.hits.clone();
    let search_secs = started.elapsed().as_secs_f32();
    log(&format!("búsqueda: {} fuentes en {search_secs:.1} s", sources.len()));

    // La imagen se busca mientras el modelo escribe.
    let picture = glib::spawn_future_local(images::find(search_query.clone(), found, parent));
    let progress = |message: &str| render::meta(&searched) + &render::progress(message);
    if !present(&progress("Esperando turno para usar el modelo…"), &sources) {
        return;
    }
    let turn = hetairos::turn().await;
    let waiting = if hetairos::is_busy().await {
        "Hetairos está ocupado. La respuesta se generará cuando termine…"
    } else {
        "Hetairos está generando la respuesta. Puede tardar varios minutos…"
    };
    if !present(&progress(waiting), &sources) {
        return;
    }

    let prompt = user_prompt(&question, &sources);
    log(&format!("entrada: {} caracteres", SYSTEM_PROMPT.len() + prompt.len()));
    let started = Instant::now();
    let result = hetairos::complete(&turn, SYSTEM_PROMPT, &prompt, MAX_TOKENS).await;
    drop(turn);
    let model_secs = started.elapsed().as_secs_f32();

    // El texto no espera a la imagen.
    if let Ok(text) = &result {
        let draft = render::meta(&searched)
            + &render::markdown(text, &sources)
            + &render::progress("Buscando una imagen…");
        present(&draft, &sources);
    }
    let picture = picture.await.ok().flatten();
    log(&format!("imagen: {picture:?}"));

    let body = match result {
        Ok(text) => {
            log(&format!("modelo: {} caracteres en {model_secs:.1} s\n{text}", text.len()));
            render::meta(&searched)
                + &render::with_picture(&render::markdown(&text, &sources), picture.as_ref())
                + &render::meta(&format!(
                    "Preparar: {plan_secs:.0} s · Buscar: {search_secs:.0} s · Responder: {model_secs:.0} s · \
                     Basado solo en los extractos del buscador. La IA puede equivocarse: comprueba las fuentes."
                ))
        }
        Err(e) => {
            log(&format!("error a los {model_secs:.1} s: {e}"));
            render::meta(&searched) + &render::status(&e)
        }
    };
    log(&format!("página final entregada: {}", present(&body, &sources)));
}
