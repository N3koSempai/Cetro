//! Integrity and provenance of downloaded files.

use gtk::glib;
use std::io::Read;
use std::path::Path;

/// SHA-256 of a file in lower-case hex. Blocking: run it off the main thread.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut sum = glib::Checksum::new(glib::ChecksumType::Sha256).expect("SHA-256 is always available");
    let mut buffer = vec![0; 1 << 16];
    loop {
        match file.read(&mut buffer)? {
            0 => break,
            n => sum.update(&buffer[..n]),
        }
    }
    Ok(sum.string().unwrap_or_default())
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Accepts what download pages publish: bare hex, `sha256:hex`, `SHA256=hex` or `hex  file name`.
pub fn parse_sha256(text: &str) -> Option<String> {
    text.split([' ', '\t', '\n', ':', '=', '*'])
        .find(|part| is_sha256_hex(part))
        .map(str::to_ascii_lowercase)
}

/// The `sha-256` member of an RFC 9530 `Repr-Digest` header, as hex.
pub fn from_repr_digest(header: &str) -> Option<String> {
    let value = header.split(',').find_map(|member| {
        let (algorithm, value) = member.trim().split_once('=')?;
        algorithm.eq_ignore_ascii_case("sha-256").then_some(value)
    })?;
    let base64 = value.trim().strip_prefix(':')?.strip_suffix(':')?;
    let bytes = glib::base64_decode(base64);
    (bytes.len() == 32).then(|| bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The address worth recording in a file: no credentials, query or fragment, which can hold secrets.
pub fn public_url(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme, "http" | "https") {
        return None;
    }
    let rest = rest.split(['?', '#']).next()?;
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = authority.rsplit('@').next()?;
    (!host.is_empty()).then(|| format!("{scheme}://{host}/{path}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    #[test]
    fn pasted_hashes_are_recognised() {
        assert_eq!(parse_sha256(&EMPTY.to_uppercase()).as_deref(), Some(EMPTY));
        assert_eq!(parse_sha256(&format!("sha256:{EMPTY}")).as_deref(), Some(EMPTY));
        assert_eq!(parse_sha256(&format!("{EMPTY}  file.iso")).as_deref(), Some(EMPTY));
        assert_eq!(parse_sha256("abc"), None);
    }

    #[test]
    fn repr_digest_is_decoded() {
        let header = "sha-512=:AA==:, sha-256=:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=:";
        assert_eq!(from_repr_digest(header).as_deref(), Some(EMPTY));
        assert_eq!(from_repr_digest("sha-256=:AA==:"), None);
        assert_eq!(from_repr_digest("md5=:AA==:"), None);
    }

    #[test]
    fn recorded_address_has_no_secrets() {
        assert_eq!(public_url("https://u:p@a.org:8/x/y?token=1#f").as_deref(), Some("https://a.org:8/x/y"));
        assert_eq!(public_url("data:,x"), None);
    }

    #[test]
    fn hashes_a_file() {
        let path = std::env::temp_dir().join(format!("cetro-sha-{}", std::process::id()));
        std::fs::write(&path, b"").unwrap();
        assert_eq!(sha256_file(&path).unwrap(), EMPTY);
        std::fs::remove_file(path).unwrap();
    }
}
