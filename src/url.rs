//! Conversión de lo que escribe el usuario en una URL navegable.

/// Qué quiso decir el usuario en el input común.
#[derive(Debug, PartialEq)]
pub enum Input {
    Url(String),
    Search(String),
}

/// - Con esquema (http://, https://, file://, about:) se usa tal cual.
/// - Algo que parece dominio ("ejemplo.com", "localhost:3000") recibe https://.
/// - Cualquier otra cosa es una búsqueda (la resuelve `crate::search`).
pub fn classify(input: &str) -> Input {
    let s = input.trim();
    if s.contains("://") || s.starts_with("about:") {
        return Input::Url(s.to_string());
    }
    let looks_like_host = !s.contains(' ') && (s.contains('.') || s.starts_with("localhost"));
    if looks_like_host {
        Input::Url(format!("https://{s}"))
    } else {
        Input::Search(s.to_string())
    }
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
        assert_eq!(classify("localhost:3000"), url("https://localhost:3000"));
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
