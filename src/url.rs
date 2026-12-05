//! Conversión de lo que escribe el usuario en una URL navegable.

/// Qué quiso decir el usuario en el input común.
#[derive(Debug, PartialEq)]
pub enum Input {
    Url(String),
    Search(String),
}

/// - Con esquema (http://, https://, file://, about:) se usa tal cual.
/// - Algo que parece dominio ("ejemplo.com") recibe https://.
/// - This machine ("localhost:3000", "127.0.0.1", "[::1]") gets http://: local servers rarely have TLS.
/// - Cualquier otra cosa es una búsqueda (la resuelve `crate::search`).
pub fn classify(input: &str) -> Input {
    let s = input.trim();
    if s.contains("://") || s.starts_with("about:") {
        return Input::Url(s.to_string());
    }
    let looks_like_host = !s.contains(' ') && (s.contains('.') || s.starts_with("localhost"));
    if !s.contains(' ') && is_loopback(s) {
        Input::Url(format!("http://{s}"))
    } else if looks_like_host {
        Input::Url(format!("https://{s}"))
    } else {
        Input::Search(s.to_string())
    }
}

/// Whether the host of an address typed without a scheme is this machine.
fn is_loopback(address: &str) -> bool {
    let authority = address.split(['/', '?', '#']).next().unwrap_or_default();
    // Anything before an "@" is user data, not the host.
    if authority.contains('@') {
        return false;
    }
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None if authority.matches(':').count() == 1 => authority.split(':').next().unwrap_or_default(),
        None => authority,
    };
    let name = host.to_ascii_lowercase();
    name == "localhost"
        || name.ends_with(".localhost")
        || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Codificación porcentual de un parámetro de consulta.
pub fn encode_query(q: &str) -> String {
    q.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// ¿Se puede reconstruir el contenido de esta URI solo con cargarla de nuevo?
/// Las páginas generadas en memoria (`load_html`, `cetro://` aún sin servidor)
/// no son restaurables, así que su pestaña no se descarta.
pub fn is_restorable(uri: &str) -> bool {
    ["http://", "https://", "file://"].iter().any(|p| uri.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Input {
        Input::Url(s.into())
    }

    #[test]
    fn dominio_recibe_https() {
        assert_eq!(classify("rust-lang.org"), url("https://rust-lang.org"));
    }

    #[test]
    fn this_machine_gets_http() {
        for address in ["localhost", "localhost:3000", "app.localhost/x", "127.0.0.1:8765", "[::1]:80/a"] {
            assert_eq!(classify(address), url(&format!("http://{address}")), "{address}");
        }
        for address in ["localhost.example.com", "127.0.0.1.example.com", "127.0.0.1@example.com", "10.0.0.1"] {
            assert_eq!(classify(address), url(&format!("https://{address}")), "{address}");
        }
    }

    #[test]
    fn esquema_se_respeta() {
        assert_eq!(classify("http://a.b"), url("http://a.b"));
        assert_eq!(classify("about:blank"), url("about:blank"));
    }

    #[test]
    fn texto_libre_es_busqueda() {
        assert_eq!(classify(" hola mundo "), Input::Search("hola mundo".into()));
        assert_eq!(encode_query("a b&ñ"), "a%20b%26%C3%B1");
    }

    #[test]
    fn restaurable() {
        assert!(is_restorable("https://a.b/"));
        assert!(!is_restorable("cetro://ai/"));
        assert!(!is_restorable("about:blank"));
    }
}
