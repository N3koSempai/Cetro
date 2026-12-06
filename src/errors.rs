//! Own pages for loads that fail: network, certificate and web process crashes.
//!
//! They are loaded in place of the failed address, so reloading retries it. No scripts, and
//! there is deliberately no way around a bad certificate.

use crate::i18n::{n_, tr};
use crate::url::is_restorable;
use gtk::{gio, glib};

pub struct ErrorPage {
    pub title: String,
    pub detail: String,
}

/// What is wrong with a certificate, in the person's words.
pub fn certificate_problems(flags: gio::TlsCertificateFlags) -> String {
    use gio::TlsCertificateFlags as F;
    let problems: Vec<String> = [
        (F::UNKNOWN_CA, n_("is not signed by a known authority")),
        (F::BAD_IDENTITY, n_("belongs to another site")),
        (F::NOT_ACTIVATED, n_("is not valid yet")),
        (F::EXPIRED, n_("has expired")),
        (F::REVOKED, n_("has been revoked")),
        (F::INSECURE, n_("uses an insecure algorithm")),
    ]
    .into_iter()
    .filter(|(flag, _)| flags.contains(*flag))
    .map(|(_, text)| tr(text))
    .collect();
    if problems.is_empty() {
        tr("could not be validated")
    } else {
        problems.join(", ")
    }
}

pub fn render(page: &ErrorPage, uri: &str) -> String {
    let escape = |s: &str| glib::markup_escape_text(s).to_string();
    // A link only where following it loads the page again.
    let retry = if is_restorable(uri) {
        format!("<p><a href=\"{}\">{}</a></p>", escape(uri), escape(&tr("Try again")))
    } else {
        String::new()
    };
    format!(
        "<!doctype html><meta charset=utf-8>\
         <meta http-equiv=content-security-policy content=\"default-src 'none'; style-src 'unsafe-inline'\">\
         <meta name=color-scheme content=dark><title>{title}</title>\
         <style>{base}main{{max-width:36rem;margin:15vh auto;padding:0 24px}}\
         .address{{font:12px var(--mono);color:var(--muted);word-break:break-all}}</style>\
         <main><h1>{title}</h1><p>{detail}</p><p class=address>{address}</p>{retry}",
        title = escape(&page.title),
        detail = escape(&page.detail),
        address = escape(uri),
        base = crate::theme::PAGE_CSS,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_and_detail_are_escaped() {
        let page = ErrorPage { title: "t".into(), detail: "<script>".into() };
        let html = render(&page, "https://a.org/\"><img>");
        assert!(!html.contains("<script>") && !html.contains("<img>"));
        assert!(html.contains("Try again"));
        assert!(!render(&page, "cetro://ai/").contains("<a "));
    }

    #[test]
    fn certificate_problems_are_listed() {
        let flags = gio::TlsCertificateFlags::EXPIRED | gio::TlsCertificateFlags::BAD_IDENTITY;
        assert_eq!(certificate_problems(flags), "belongs to another site, has expired");
    }
}
