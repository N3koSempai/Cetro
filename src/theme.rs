//! Cetro's look (docs/diseno.md): always dark, green accent, IBM Plex.

use gtk::{gdk, glib};

/// Base style of the internal pages (AI answer, reader, errors, search status). The palette
/// matches `theme.css`. Fonts are the installed ones: the pages load nothing.
pub const PAGE_CSS: &str = "\
:root{color-scheme:dark;--bg:#0d1117;--raised:#161b22;--sunken:#0a0e14;--line:rgba(240,246,252,.14);\
--text:#c9d1d9;--strong:#e6edf3;--muted:#8b949e;--accent:#3df08a;--on-accent:#06210f;--danger:#f85149;\
--sans:'IBM Plex Sans',sans-serif;--mono:'IBM Plex Mono',monospace}\
body{margin:0;background:var(--bg);color:var(--text);font:16px/1.6 var(--sans)}\
h1,h2,h3,h4{color:var(--strong);line-height:1.25}\
a{color:var(--accent)}\
code,pre{font-family:var(--mono)}\
::selection{background:var(--accent);color:var(--on-accent)}";

/// Applies the look to every window. Called once, when the application starts.
pub fn install() {
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
    let Some(display) = gdk::Display::default() else { return };
    PROVIDER.with(|provider| {
        provider.load_from_data(STYLE);
        gtk::style_context_add_provider_for_display(&display, provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    });
}

const STYLE: &str = include_str!("theme.css");

thread_local! {
    static PROVIDER: gtk::CssProvider = gtk::CssProvider::new();
}

/// Resizes the text of every window; `percent` is relative to the desktop's size.
pub fn set_text_scale(percent: u32) {
    PROVIDER.with(|provider| provider.load_from_data(&scaled(STYLE, percent)));
}

/// `css` with its fixed font sizes scaled, and everything that inherits one.
fn scaled(css: &str, percent: u32) -> String {
    if percent == 100 {
        return css.to_string();
    }
    let mut parts = css.split("font-size: ");
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        out.push_str("font-size: ");
        match part.split_once("px;").and_then(|(n, rest)| Some((n.parse::<u32>().ok()?, rest))) {
            Some((size, rest)) => out.push_str(&format!("{}px;{rest}", (size * percent + 50) / 100)),
            None => out.push_str(part),
        }
    }
    out.push_str(&format!("\nwindow {{ font-size: {percent}%; }}\n"));
    out
}

/// The sceptre, `size` pixels tall. A PNG rendered from `mark.svg` at 224 px: GTK decodes it
/// itself, while SVG goes through a sandboxed loader that does not start everywhere.
pub fn mark(size: i32) -> gtk::Image {
    let image = gtk::Image::new();
    image.set_pixel_size(size);
    let bytes = glib::Bytes::from_static(include_bytes!("../assets/brand/mark.png"));
    match gdk::Texture::from_bytes(&bytes) {
        Ok(texture) => image.set_paintable(Some(&texture)),
        Err(e) => eprintln!("[theme] mark: {e}"),
    }
    image
}

#[cfg(test)]
mod tests {
    #[test]
    fn text_scale_resizes_fixed_and_inherited_sizes() {
        let css = "a { font-size: 12px; }";
        assert_eq!(super::scaled(css, 100), css);
        let large = super::scaled(css, 150);
        assert!(large.starts_with("a { font-size: 18px; }"));
        assert!(large.contains("window { font-size: 150%; }"));
    }
}
