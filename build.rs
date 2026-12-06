//! Compiles `po/*.po` for development builds. Packaging sets `CETRO_LOCALEDIR` and installs the
//! catalogues itself.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=po");
    println!("cargo:rerun-if-env-changed=CETRO_LOCALEDIR");
    if let Ok(dir) = std::env::var("CETRO_LOCALEDIR") {
        println!("cargo:rustc-env=CETRO_LOCALEDIR={dir}");
        return;
    }
    let dir = Path::new(&std::env::var("OUT_DIR").expect("set by cargo")).join("locale");
    println!("cargo:rustc-env=CETRO_LOCALEDIR={}", dir.display());
    let linguas = std::fs::read_to_string("po/LINGUAS").expect("po/LINGUAS");
    for lang in linguas.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let messages = dir.join(lang).join("LC_MESSAGES");
        std::fs::create_dir_all(&messages).expect("locale folder");
        let status = Command::new("msgfmt")
            .arg("--check")
            .arg("-o")
            .arg(messages.join("cetro-browser.mo"))
            .arg(format!("po/{lang}.po"))
            .status();
        if !status.is_ok_and(|s| s.success()) {
            println!("cargo:warning=translation '{lang}' not compiled (msgfmt failed or missing)");
        }
    }
}
