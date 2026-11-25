//! Conversión de lo que escribe el usuario en una URL navegable.

/// - Con esquema (http://, https://, file://, about:) se usa tal cual.
/// - Algo que parece dominio ("ejemplo.com", "localhost:3000") recibe https://.
/// - Cualquier otra cosa se envía como búsqueda a DuckDuckGo.
pub fn normalize_url(input: &str) -> String {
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

/// ¿Se puede reconstruir el contenido de esta URI solo con cargarla de nuevo?
/// Las páginas generadas en memoria (`load_html`, `cetro://` aún sin servidor)
/// no son restaurables, así que su pestaña no se descarta.
pub fn is_restorable(uri: &str) -> bool {
    ["http://", "https://", "file://"].iter().any(|p| uri.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dominio_recibe_https() {
        assert_eq!(normalize_url("rust-lang.org"), "https://rust-lang.org");
        assert_eq!(normalize_url("localhost:3000"), "https://localhost:3000");
    }

    #[test]
    fn esquema_se_respeta() {
        assert_eq!(normalize_url("http://a.b"), "http://a.b");
        assert_eq!(normalize_url("about:blank"), "about:blank");
    }

    #[test]
    fn texto_libre_es_busqueda() {
        assert_eq!(
            normalize_url("hola mundo"),
            "https://duckduckgo.com/?q=hola%20mundo"
        );
    }

    #[test]
    fn restaurable() {
        assert!(is_restorable("https://a.b/"));
        assert!(!is_restorable("cetro://ai/"));
        assert!(!is_restorable("about:blank"));
    }
}
