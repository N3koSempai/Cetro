//! Monitor de recursos (solo con `CETRO_SELFTEST=1`): escribe en stderr pestañas, procesos WebKit y RSS.

use crate::tabs::TabManager;
use gtk::glib;
use std::rc::Rc;
use std::time::Duration;

/// (nº de procesos WebKit, RSS total en MiB) entre los hijos de este proceso.
fn webkit_usage() -> (usize, f64) {
    let page = 4096.0;
    let (mut n, mut rss) = (0, 0.0);
    if let Ok(dir) = std::fs::read_dir("/proc") {
        for e in dir.flatten() {
            let p = e.path();
            let Ok(cmd) = std::fs::read(p.join("cmdline")) else { continue };
            let cmd = String::from_utf8_lossy(&cmd);
            if cmd.contains("WebKitWebProcess") || cmd.contains("WebKitNetworkProcess") || cmd.contains("WebKitGPUProcess") {
                if let Ok(st) = std::fs::read_to_string(p.join("statm")) {
                    if let Some(r) = st.split_whitespace().nth(1).and_then(|x| x.parse::<f64>().ok()) {
                        n += 1;
                        rss += r * page / 1048576.0;
                    }
                }
            }
        }
    }
    (n, rss)
}

/// Abre 6 pestañas cargadas (de forma escalonada) y deja un monitor que escribe una línea cada 5 s.
/// No cierra nada ni sale: se cierran a mano y se observa el efecto en el log.
pub fn run(mgr: Rc<TabManager>) {
    let urls = [
        "https://example.com",
        "https://www.wikipedia.org",
        "https://www.rust-lang.org",
        "https://news.ycombinator.com",
        "https://www.gnome.org",
        "https://www.mozilla.org",
    ];
    for (i, u) in urls.into_iter().enumerate() {
        let m = mgr.clone();
        glib::timeout_add_local_once(Duration::from_millis(800 * i as u64), move || {
            m.open(Some(u), true);
        });
    }
    let started = std::time::Instant::now();
    glib::timeout_add_seconds_local(5, move || {
        let (n, rss) = webkit_usage();
        eprintln!(
            "[monitor] t={:>4}s  pestañas={}  procesos WebKit={:<2}  RSS={:>7.1} MiB",
            started.elapsed().as_secs(),
            mgr.tab_count(),
            n,
            rss
        );
        glib::ControlFlow::Continue
    });
}
