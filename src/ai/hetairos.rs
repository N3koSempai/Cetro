//! Cliente D-Bus de Hetairos AI (ver docs/hetairos-integracion.md).
//!
//! Hay un solo modelo: las llamadas de Cetro van de una en una.

use crate::i18n::{tr, trf};
use super::pairing;
use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::Cell;
use std::time::Duration;

const NAME: &str = "io.github.N3kosempai.hetairos-ai";
const PATH: &str = "/io/github/N3kosempai/hetairos_ai/LLM";
const INTERFACE: &str = "io.github.N3kosempai.hetairos_ai.LLM";
/// En CPU o iGPU una respuesta puede tardar minutos.
const COMPLETE_TIMEOUT_MS: i32 = 10 * 60 * 1000;
const BUSY_TIMEOUT_MS: i32 = 3000;
/// A whole text synthesized in one call, on CPU or iGPU.
const SYNTHESIZE_TIMEOUT_MS: i32 = 10 * 60 * 1000;
/// Espera a que el usuario responda al diálogo de permiso.
const ACCESS_TIMEOUT_MS: i32 = 5 * 60 * 1000;
/// Nombre que Hetairos muestra en ese diálogo.
const APP_NAME: &str = "Cetro Browser";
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
        Some(glib::VariantTy::new(reply).expect("valid D-Bus signature")),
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
    if error.matches(gio::DBusError::UnknownMethod) {
        return Error::Other(tr("This version of Hetairos does not support this feature. Update it."));
    }
    if error.matches(gio::DBusError::AccessDenied) {
        // Hetairos distingue los motivos por el comienzo del mensaje.
        if error.message().contains("license_required") {
            return Error::NoLicense;
        }
        if error.message().contains("pairing_denied") {
            return Error::Other(
                tr("Access to Hetairos was not allowed. Wait a minute before asking again."),
            );
        }
    }
    if error.matches(gio::DBusError::NoReply) || error.matches(gio::IOErrorEnum::TimedOut) {
        return Error::Other(tr("Hetairos did not answer in time or was closed."));
    }
    gio::DBusError::strip_remote_error(&mut error);
    Error::Other(error.message().to_string())
}

/// El token ya no vale: nunca se concedió o el usuario lo revocó.
fn needs_pairing(error: &glib::Error) -> bool {
    error.matches(gio::DBusError::AccessDenied) && error.message().contains("pairing_required")
}

fn unexpected_reply() -> Error {
    Error::Other(tr("Hetairos returned an unexpected reply."))
}

/// Pide permiso al usuario (diálogo de Hetairos) y guarda el token.
async fn request_access() -> Result<String, Error> {
    let parameters = (APP_NAME,).to_variant();
    let reply = call("RequestAccess", Some(&parameters), "(s)", ACCESS_TIMEOUT_MS)
        .await
        .map_err(classify)?;
    let (token,) = reply.get::<(String,)>().ok_or_else(unexpected_reply)?;
    pairing::save(&token)
        .map_err(|e| Error::Other(trf("Could not save the Hetairos permission: {error}", &[("error", &e.to_string())])))?;
    Ok(token)
}

/// Llama a un método que exige el token, pidiéndolo si falta o dejó de valer.
async fn call_paired(
    method: &str,
    parameters: impl Fn(&str) -> glib::Variant,
    reply: &'static str,
    timeout_ms: i32,
) -> Result<glib::Variant, Error> {
    if let Some(token) = pairing::load() {
        match call(method, Some(&parameters(&token)), reply, timeout_ms).await {
            Err(e) if needs_pairing(&e) => pairing::forget(),
            result => return result.map_err(classify),
        }
    }
    let token = request_access().await?;
    call(method, Some(&parameters(&token)), reply, timeout_ms)
        .await
        .map_err(classify)
}

/// `true` si todavía no se ha pedido permiso: la próxima llamada abrirá el diálogo.
pub fn is_unpaired() -> bool {
    pairing::load().is_none()
}

/// `Complete`: respuesta sin historial ni personaje. Se debe tener el [`Turn`].
pub async fn complete(
    _turn: &Turn,
    system: &str,
    user: &str,
    max_tokens: u32,
) -> Result<String, Error> {
    let reply = call_paired(
        "CompleteWithToken",
        |token| (token, system, user, max_tokens).to_variant(),
        "(s)",
        COMPLETE_TIMEOUT_MS,
    )
    .await?;
    reply
        .get::<(String,)>()
        .map(|(text,)| text)
        .ok_or_else(unexpected_reply)
}

/// What Hetairos sends while it synthesizes (see `SynthesizeStream` in its D-Bus API).
#[derive(Debug)]
pub enum SpeechEvent {
    /// The next bytes of the Ogg Opus file, in order.
    Audio(Vec<u8>),
    /// Chunks of text finished out of the total; the first event (0 done) gives the total.
    Progress { done: u32, total: u32 },
}

/// `SynthesizeStreamWithToken`: synthesizes `text` and reports every piece to `on_event`
/// as soon as it is ready, so it can be played while the rest is still being made.
/// Returns when the last piece was sent. `request_id` names this synthesis for
/// [`cancel_synthesis`]. The speech engine has its own lock in Hetairos, so no [`Turn`]
/// is needed and it does not wait for the LLM.
pub async fn synthesize_stream(
    text: &str,
    voice: &str,
    speed: f64,
    request_id: &str,
    on_event: impl Fn(SpeechEvent) + 'static,
) -> Result<(), Error> {
    let bus = gio::bus_get_future(gio::BusType::Session)
        .await
        .map_err(classify)?;
    // Subscribed before the call: the first pieces can arrive before its reply.
    let subscription = bus.subscribe_to_signal(
        Some(NAME),
        Some(INTERFACE),
        None,
        Some(PATH),
        Some(request_id),
        gio::DBusSignalFlags::NONE,
        move |signal| match signal.signal_name {
            "SynthesisAudio" => match signal.parameters.get::<(String, Vec<u8>)>() {
                Some((_, audio)) => on_event(SpeechEvent::Audio(audio)),
                None => eprintln!("[speech] unreadable SynthesisAudio: {}", signal.parameters.type_()),
            },
            "SynthesisProgress" => match signal.parameters.get::<(String, u32, u32)>() {
                Some((_, done, total)) => on_event(SpeechEvent::Progress { done, total }),
                None => eprintln!("[speech] unreadable SynthesisProgress: {}", signal.parameters.type_()),
            },
            other => eprintln!("[speech] unexpected signal {other}"),
        },
    );
    let result = call_paired(
        "SynthesizeStreamWithToken",
        |token| (token, request_id, text, voice, speed).to_variant(),
        "()",
        SYNTHESIZE_TIMEOUT_MS,
    )
    .await;
    eprintln!("[speech] call {request_id} finished: {:?}", result.as_ref().map(|_| ()));
    // The reply and the last signals travel separately: give the signals a moment to
    // be dispatched before dropping the subscription.
    glib::timeout_future(Duration::from_millis(100)).await;
    drop(subscription); // unsubscribes
    result.map(|_| ())
}

/// Asks Hetairos to stop a synthesis started by this process, freeing its voice engine.
pub fn cancel_synthesis(request_id: &str) {
    let parameters = (request_id,).to_variant();
    let name = request_id.to_string();
    glib::spawn_future_local(async move {
        if let Err(e) = call("CancelSynthesis", Some(&parameters), "()", BUSY_TIMEOUT_MS).await {
            eprintln!("[speech] could not cancel {name}: {e}");
        }
    });
}

/// Muestra la ventana de Hetairos (arrancándolo si hace falta). No requiere licencia.
pub async fn show_window() -> Result<(), Error> {
    call_paired(
        "ShowWindowWithToken",
        |token| (token,).to_variant(),
        "()",
        SHOW_WINDOW_TIMEOUT_MS,
    )
    .await
    .map(|_| ())
}
