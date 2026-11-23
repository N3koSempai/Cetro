use gtk::prelude::*;
use gtk::{gio, glib};
use webkit6::prelude::*;
use webkit6::{LoadEvent, WebView};

const APP_ID: &str = "dev.cetro.Browser";
const HOME: &str = "https://www.wikipedia.org";

/// Convierte lo que escribe el usuario en una URL navegable.
/// - Con esquema (http://, https://, file://, about:) se usa tal cual.
/// - Algo que parece dominio ("ejemplo.com", "localhost:3000") recibe https://.
/// - Cualquier otra cosa se envía como búsqueda a DuckDuckGo.
fn normalize_url(input: &str) -> String {
    let s = input.trim();
    if s.contains("://") || s.starts_with("about:") {
        return s.to_string();
    }
    let looks_like_host = !s.contains(' ') && (s.contains('.') || s.starts_with("localhost"));
    if looks_like_host {
        format!("https://{s}")
    } else {
        let q: String = s
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect();
        format!("https://duckduckgo.com/?q={q}")
    }
}

fn build_ui(app: &gtk::Application, start: Option<String>) {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Cetro Browser")
        .default_width(1200)
        .default_height(800)
        .build();

    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 0);

    // Barra de navegación
    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    toolbar.set_margin_top(4);
    toolbar.set_margin_bottom(4);
    toolbar.set_margin_start(4);
    toolbar.set_margin_end(4);
    let back = gtk::Button::from_icon_name("go-previous-symbolic");
    let forward = gtk::Button::from_icon_name("go-next-symbolic");
    let reload = gtk::Button::from_icon_name("view-refresh-symbolic");
    back.set_sensitive(false);
    forward.set_sensitive(false);
    let entry = gtk::Entry::new();
    entry.set_hexpand(true);
    entry.set_placeholder_text(Some("Busca o escribe una URL"));
    toolbar.append(&back);
    toolbar.append(&forward);
    toolbar.append(&reload);
    toolbar.append(&entry);

    let webview = WebView::new();
    webview.set_vexpand(true);

    vbox.append(&toolbar);
    vbox.append(&webview);
    window.set_child(Some(&vbox));

    // Acciones
    {
        let wv = webview.clone();
        back.connect_clicked(move |_| wv.go_back());
        let wv = webview.clone();
        forward.connect_clicked(move |_| wv.go_forward());
        let wv = webview.clone();
        reload.connect_clicked(move |_| wv.reload());
        let wv = webview.clone();
        entry.connect_activate(move |e| wv.load_uri(&normalize_url(&e.text())));
    }

    // Mantener la barra de URL y el título sincronizados con la página
    {
        let e = entry.clone();
        webview.connect_uri_notify(move |wv| {
            if let Some(uri) = wv.uri() {
                e.set_text(&uri);
            }
        });
        let w = window.clone();
        webview.connect_title_notify(move |wv| {
            let t = wv.title().map(|t| t.to_string()).unwrap_or_default();
            w.set_title(Some(&if t.is_empty() {
                "Cetro Browser".to_string()
            } else {
                format!("{t} — Cetro Browser")
            }));
        });
        let (b, f) = (back.clone(), forward.clone());
        webview.connect_load_changed(move |wv, ev| {
            if ev == LoadEvent::Committed || ev == LoadEvent::Finished {
                b.set_sensitive(wv.can_go_back());
                f.set_sensitive(wv.can_go_forward());
            }
        });
    }

    webview.load_uri(start.as_deref().unwrap_or(HOME));
    window.present();
}

fn main() -> glib::ExitCode {
    // URL inicial: primer argumento que no sea una opción
    let start = std::env::args()
        .skip(1)
        .find(|a| !a.starts_with('-'))
        .map(|a| normalize_url(&a));

    // HANDLES_COMMAND_LINE no se usa: gestionamos el argumento nosotros mismos
    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(move |app| build_ui(app, start.clone()));
    app.run_with_args::<&str>(&[])
}
