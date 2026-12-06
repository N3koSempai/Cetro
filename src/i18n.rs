//! Interface language (see docs/i18n.md). Source strings are English; translations are gettext
//! catalogues in `po/`, picked from the person's locale.

use gettextrs::{bind_textdomain_codeset, bindtextdomain, gettext, ngettext, setlocale, textdomain, LocaleCategory};

const DOMAIN: &str = "cetro-browser";

/// Call before building any interface. Without it, and on any failure, the text stays in English.
pub fn init() {
    // SAFETY: `setlocale` is not thread safe; this runs first in `main`, with a single thread.
    unsafe { setlocale(LocaleCategory::LcAll, "") };
    let bound = bindtextdomain(DOMAIN, env!("CETRO_LOCALEDIR"))
        .and_then(|_| bind_textdomain_codeset(DOMAIN, "UTF-8"))
        .and_then(|_| textdomain(DOMAIN));
    if let Err(e) = bound {
        eprintln!("[i18n] translations unavailable: {e}");
    }
}

pub fn tr(msgid: &str) -> String {
    gettext(msgid)
}

/// Marks a string kept in a constant; translate it with [`tr`] where it is shown.
pub const fn n_(msgid: &'static str) -> &'static str {
    msgid
}

/// [`tr`] with `{name}` placeholders, so each language chooses the word order.
pub fn trf(msgid: &str, values: &[(&str, &str)]) -> String {
    fill(&gettext(msgid), values)
}

/// Singular or plural for `n`, which replaces `{n}`.
pub fn trn(one: &str, many: &str, n: usize) -> String {
    let form = ngettext(one, many, u32::try_from(n).unwrap_or(u32::MAX));
    fill(&form, &[("n", &n.to_string())])
}

/// One pass: a brace inside a value is never read as another placeholder.
fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        let found = values.iter().find_map(|(name, value)| {
            let after = rest[1..].strip_prefix(name)?.strip_prefix('}')?;
            Some((*value, after))
        });
        match found {
            Some((value, after)) => {
                out.push_str(value);
                rest = after;
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Language the interface is shown in: that of the loaded catalogue, or English.
pub fn ui_language() -> String {
    // TRANSLATORS: the code of the language of this catalogue, for example "es".
    let code = tr("language-code");
    if code == "language-code" {
        "en".to_string()
    } else {
        code
    }
}

/// Language the person prefers, whether or not the interface is translated to it.
pub fn user_language() -> String {
    gtk::glib::language_names()
        .first()
        .and_then(|name| name.split(['_', '-', '.', '@']).next())
        .filter(|code| !matches!(*code, "" | "C" | "POSIX"))
        .unwrap_or("en")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_filled_once() {
        assert_eq!(fill("{b} and {a} {c}", &[("a", "{b}"), ("b", "x")]), "x and {b} {c}");
        assert_eq!(trn("{n} rule", "{n} rules", 1), "1 rule");
        assert_eq!(trn("{n} rule", "{n} rules", 2), "2 rules");
    }
}
