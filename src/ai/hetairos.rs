//! Cliente D-Bus de Hetairos AI (ver docs/hetairos-integracion.md).
//!
//! Hay un solo modelo: las llamadas de Cetro van de una en una.

use gtk::prelude::*;
use gtk::{gio, glib};
use hetairos_core::dbus_auth;
use std::cell::Cell;
use std::time::Duration;

const NAME: &str = "io.github.N3kosempai.hetairos-ai";
const PATH: &str = "/io/github/N3kosempai/hetairos_ai/LLM";
const INTERFACE: &str = "io.github.N3kosempai.hetairos_ai.LLM";
/// En CPU o iGPU una respuesta puede tardar minutos.
const COMPLETE_TIMEOUT_MS: i32 = 10 * 60 * 1000;
const BUSY_TIMEOUT_MS: i32 = 3000;
/// Puede incluir el arranque de la aplicación.
const SHOW_WINDOW_TIMEOUT_MS: i32 = 60_000;

thread_local! {
    static IN_USE: Cell<bool> = const { Cell::new(false) };
}

/// Turno de uso del modelo; se libera al soltarlo.
pub struct Turn(());

impl Drop for Turn {
    fn drop(&mut self) {
        IN_USE.set(false);
    }
}

/// Espera a que no haya otra llamada de Cetro en curso.
pub async fn turn() -> Turn {
    while IN_USE.replace(true) {
        glib::timeout_future(Duration::from_millis(200)).await;
    }
    Turn(())
}

async fn call(
    method: &str,
    parameters: Option<&glib::Variant>,
    reply: &'static str,
    timeout_ms: i32,
) -> Result<glib::Variant, glib::Error> {
    let bus = gio::bus_get_future(gio::BusType::Session).await?;
    bus.call_future(
        Some(NAME),
        PATH,
        INTERFACE,
        method,
        parameters,
        Some(glib::VariantTy::new(reply).expect("firma D-Bus válida")),
        gio::DBusCallFlags::NONE,
        timeout_ms,
    )
    .await
}

/// `true` solo si Hetairos confirma que el modelo está ocupado.
pub async fn is_busy() -> bool {
    call("IsBusy", None, "(b)", BUSY_TIMEOUT_MS)
        .await
        .ok()
        .and_then(|v| v.get::<(bool,)>())
        .is_some_and(|(busy,)| busy)
}

/// Qué impidió usar el modelo; cada caso tiene su pantalla.
#[derive(Debug, PartialEq)]
pub enum Error {
    NotFound,
    NoLicense,
    Other(String),
}

fn classify(mut error: glib::Error) -> Error {
    if error.matches(gio::DBusError::ServiceUnknown) {
        return Error::NotFound;
    }
    if error.matches(gio::DBusError::AccessDenied) {
        // Hetairos marca así la falta de licencia; una firma mala también es `AccessDenied`.
        return if error.message().contains("license_required") {
            Error::NoLicense
        } else {
            Error::Other(
                "Hetairos rechazó la firma. Comprueba el reloj y que ambas apps usen la misma versión.".into(),
            )
        };
    }
    if error.matches(gio::DBusError::NoReply) || error.matches(gio::IOErrorEnum::TimedOut) {
        return Error::Other("Hetairos no respondió a tiempo o se cerró durante la generación.".into());
    }
    gio::DBusError::strip_remote_error(&mut error);
    Error::Other(error.message().to_string())
}

/// `Complete`: respuesta sin historial ni personaje. Se debe tener el [`Turn`].
pub async fn complete(
    _turn: &Turn,
    system: &str,
    user: &str,
    max_tokens: u32,
) -> Result<String, Error> {
    // Firmar justo antes de llamar: la firma caduca a los 30 s.
    let (timestamp, signature) = dbus_auth::sign(&dbus_auth::complete_payload(system, user));
    let parameters = (system, user, max_tokens, timestamp, signature).to_variant();
    let reply = call("Complete", Some(&parameters), "(s)", COMPLETE_TIMEOUT_MS)
        .await
        .map_err(classify)?;
    reply
        .get::<(String,)>()
        .map(|(text,)| text)
        .ok_or_else(|| Error::Other("Hetairos devolvió una respuesta inesperada.".into()))
}

/// Muestra la ventana de Hetairos (arrancándolo si hace falta). No requiere licencia.
pub async fn show_window() -> Result<(), Error> {
    let (timestamp, signature) = dbus_auth::sign("");
    let parameters = (timestamp, signature).to_variant();
    call("ShowWindow", Some(&parameters), "()", SHOW_WINDOW_TIMEOUT_MS)
        .await
        .map(|_| ())
        .map_err(classify)
}
