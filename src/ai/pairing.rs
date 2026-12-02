//! Token con el que Hetairos reconoce a Cetro, concedido por el usuario en un diálogo
//! (ver docs/hetairos-integracion.md). Es un secreto: se guarda legible solo por el usuario.

use gtk::glib;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

fn path() -> PathBuf {
    glib::user_config_dir().join("cetro").join("hetairos-token")
}

pub fn load() -> Option<String> {
    let token = std::fs::read_to_string(path()).ok()?;
    let token = token.trim();
    (!token.is_empty()).then(|| token.to_string())
}

pub fn save(token: &str) -> std::io::Result<()> {
    let path = path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Se crea de nuevo para que tenga siempre los permisos restringidos.
    forget();
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?
        .write_all(token.as_bytes())
}

pub fn forget() {
    let _ = std::fs::remove_file(path());
}
