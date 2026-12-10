//! Resultados de un buscador leídos con un `WebView` oculto (las instancias públicas de SearXNG
//! rechazan clientes HTTP).
//!
//! El WebView no se añade a ninguna ventana, usa una sesión efímera propia (sin las cookies del
//! usuario) y el User-Agent real de WebKit. No interactúa con la página: si hay un CAPTCHA, se
//! muestra en una ventana para que lo resuelva la persona.

use crate::i18n::trf;
use gtk::glib;
use gtk::prelude::*;
use serde_json::Value;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use webkit6::prelude::*;
use webkit6::{NetworkSession, PolicyDecisionType, ResponsePolicyDecision, Settings, WebView};

use super::{EXTRACT_SCRIPT, EXTRACT_WORLD as WORLD};

const ENGINES_SCRIPT: &str = include_str!("extract_engines.js");
const TIMEOUT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(500);
/// Sondeos seguidos sin cargar ni resultados antes de rendirse (6 s): da margen a desafíos con redirección.
const IDLE_POLLS: u32 = 12;
/// Tiempo máximo con la ventana del CAPTCHA abierta.
const SOLVE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Sondeos sin CAPTCHA ni resultados tras los que se vuelve a pedir la búsqueda (3 s).
const SOLVED_POLLS: u32 = 6;

thread_local! {
    /// Una sola sesión mientras la app esté abierta, para no perder las cookies de una verificación
    /// ya resuelta. Sigue separada de la navegación del usuario y no se guarda en disco.
    static SESSION: NetworkSession = NetworkSession::new_ephemeral();
}

#[derive(Default)]
pub struct Page {
    pub items: Vec<Value>,
    pub status: Option<u32>,
    pub title: String,
    /// Principio del texto visible; sirve para diagnosticar una página sin resultados.
    pub excerpt: String,
    /// Se llegó a una página de resultados de SearXNG completa, aunque esté vacía.
    pub done: bool,
    pub engine_errors: bool,
    /// La instancia pide una verificación humana; el WebView sigue en esa página.
    pub captcha: bool,
    pub elapsed: Duration,
}

pub struct HiddenSearch {
    webview: WebView,
    status: Rc<Cell<Option<u32>>>,
    /// What reads the results page.
    script: &'static str,
}

impl HiddenSearch {
    /// Al soltar el valor se libera el WebView y su proceso web.
    pub fn new() -> Self {
        Self::reading(EXTRACT_SCRIPT)
    }

    /// For the engines other than SearXNG.
    pub fn for_engines() -> Self {
        Self::reading(ENGINES_SCRIPT)
    }

    fn reading(script: &'static str) -> Self {
        let settings = Settings::new();
        // Solo hace falta el DOM.
        settings.set_auto_load_images(false);
        let webview = WebView::builder()
            .network_session(&SESSION.with(Clone::clone))
            .settings(&settings)
            .build();
        webview.set_is_muted(true);
        let status = Rc::new(Cell::new(None));
        let seen = status.clone();
        webview.connect_decide_policy(move |_, decision, kind| {
            if kind == PolicyDecisionType::Response {
                if let Some(d) = decision.downcast_ref::<ResponsePolicyDecision>() {
                    if d.is_main_frame_main_resource() {
                        seen.set(d.response().map(|r| r.status_code()));
                    }
                }
            }
            false
        });
        Self { webview, status, script }
    }

    /// Carga `url` y espera a que aparezcan resultados. Sin resultados, `items` queda vacío.
    pub async fn load(&self, url: &str) -> Page {
        let started = Instant::now();
        self.status.set(None);
        self.webview.load_uri(url);
        let mut page = Page::default();
        let mut idle = 0;
        let mut empty = 0;
        let mut challenged = 0;
        while started.elapsed() < TIMEOUT && idle < IDLE_POLLS {
            glib::timeout_future(POLL).await;
            let loading = self.webview.is_loading();
            idle = if loading { 0 } else { idle + 1 };
            let Some(mut data) = self.extract().await else { continue };
            page.title = data["title"].as_str().unwrap_or_default().to_string();
            page.excerpt = data["excerpt"].as_str().unwrap_or_default().to_string();
            page.done = data["done"].as_bool() == Some(true);
            page.engine_errors = data["engineErrors"].as_bool() == Some(true);
            if data["count"].as_u64().unwrap_or(0) > 0 && !loading {
                if let Value::Array(items) = data["items"].take() {
                    page.items = items;
                }
                break;
            }
            // Dos sondeos seguidos para no reaccionar a una página de paso.
            challenged = if data["captcha"].as_bool() == Some(true) { challenged + 1 } else { 0 };
            if challenged >= 2 {
                page.captcha = true;
                break;
            }
            // Resultados vacíos ya pintados (motores de la instancia caídos): no esperar más.
            empty = if !loading && data["done"].as_bool() == Some(true) { empty + 1 } else { 0 };
            if empty >= 2 {
                break;
            }
        }
        if !page.captcha {
            self.webview.stop_loading();
        }
        page.status = self.status.get();
        page.elapsed = started.elapsed();
        page
    }

    /// Muestra el WebView para que la persona resuelva el CAPTCHA de `url`. Devuelve la página de
    /// resultados, o `None` si cierra la ventana o se agota el tiempo.
    pub async fn solve(&self, url: &str, parent: Option<&gtk::Window>) -> Option<Page> {
        let started = Instant::now();
        let host = glib::Uri::parse(url, glib::UriFlags::NONE)
            .ok()
            .and_then(|u| u.host())
            .unwrap_or_default();
        let window = gtk::Window::builder()
            .title(trf("Verification for {host}", &[("host", &host)]))
            .default_width(720)
            .default_height(640)
            .modal(true)
            .build();
        window.set_transient_for(parent);
        let closed = Rc::new(Cell::new(false));
        let flag = closed.clone();
        window.connect_close_request(move |_| {
            // La ventana se destruye abajo, tras soltar el WebView.
            flag.set(true);
            glib::Propagation::Stop
        });

        // Los CAPTCHA pueden necesitar imágenes: se activan y se recarga.
        let settings = WebViewExt::settings(&self.webview);
        if let Some(s) = &settings {
            s.set_auto_load_images(true);
        }
        self.webview.set_vexpand(true);
        window.set_child(Some(&self.webview));
        window.present();
        self.webview.reload();

        let mut solved = None;
        let mut cleared = 0;
        let mut retried = false;
        while !closed.get() && started.elapsed() < SOLVE_TIMEOUT {
            glib::timeout_future(POLL).await;
            if self.webview.is_loading() {
                continue;
            }
            let Some(mut data) = self.extract().await else { continue };
            if data["done"].as_bool() == Some(true) {
                let mut page = Page {
                    status: self.status.get(),
                    title: data["title"].as_str().unwrap_or_default().to_string(),
                    excerpt: data["excerpt"].as_str().unwrap_or_default().to_string(),
                    elapsed: started.elapsed(),
                    done: true,
                    engine_errors: data["engineErrors"].as_bool() == Some(true),
                    ..Page::default()
                };
                if let Value::Array(items) = data["items"].take() {
                    page.items = items;
                }
                solved = Some(page);
                break;
            }
            cleared = if data["captcha"].as_bool() == Some(false) { cleared + 1 } else { 0 };
            // Algunas verificaciones acaban en la portada: se repite la búsqueda una sola vez.
            if cleared >= SOLVED_POLLS && !retried {
                retried = true;
                cleared = 0;
                self.webview.load_uri(url);
            }
        }

        window.set_child(gtk::Widget::NONE);
        window.destroy();
        if let Some(s) = &settings {
            s.set_auto_load_images(false);
        }
        self.webview.stop_loading();
        solved
    }

    async fn extract(&self) -> Option<Value> {
        let value = self
            .webview
            .evaluate_javascript_future(self.script, Some(WORLD), None)
            .await
            .ok()?;
        serde_json::from_str(&value.to_str()).ok()
    }
}
