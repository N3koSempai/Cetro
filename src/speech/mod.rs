//! Read aloud: the text of the page is spoken by the text-to-speech of Hetairos AI.
//! See docs/lectura-en-voz-alta.md.
//!
//! The whole text goes to Hetairos in one call. Hetairos sends the audio back (Ogg Opus)
//! in pieces while it synthesizes, and each piece is fed to a GStreamer pipeline as it
//! arrives, so the voice starts after a couple of seconds whatever the length of the text.
//! The button shows how much of the text is ready as a ring around its icon.

use crate::ai::hetairos::{self, Error, SpeechEvent};
use crate::i18n::{tr, trf};
use gst::prelude::*;
use gstreamer as gst;
use gstreamer_app as gst_app;
use gtk::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::f64::consts::{FRAC_PI_2, TAU};
use std::rc::Rc;
use std::time::Duration;

/// Voice used when the person has not chosen one (the language is detected from the text).
const VOICE: &str = "F1";
/// Narration speed; Hetairos clamps it to 0.5-2.0.
const SPEED: f64 = 1.0;
/// Hetairos refuses more than 12000 characters in one call; a page is not a book.
const MAX_TEXT: usize = 12_000;
/// How often playback progress is checked.
const POLL: Duration = Duration::from_millis(100);

/// Text to read: the selection if there is one, else the article, else the whole page.
pub const EXTRACT_SCRIPT: &str = "(() => {\
 const sel = String(getSelection() || '').trim();\
 if (sel) return sel;\
 const el = document.querySelector('article, main, [role=main]');\
 const text = el ? (el.innerText || '').trim() : '';\
 return text.length > 200 ? text : (document.body ? document.body.innerText : '');\
})()";

/// The text to send: whitespace tidied and capped at [`MAX_TEXT`] characters, cut at a
/// space so a word is not split. Empty when there is nothing to say.
pub fn prepare(text: &str) -> String {
    let tidy = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if !tidy.chars().any(char::is_alphanumeric) {
        return String::new();
    }
    if tidy.chars().count() <= MAX_TEXT {
        return tidy;
    }
    let cut: String = tidy.chars().take(MAX_TEXT).collect();
    match cut.rfind(' ') {
        Some(i) => cut[..i].to_string(),
        None => cut,
    }
}

fn describe(error: Error) -> String {
    match error {
        Error::NotFound => tr("Hetairos AI is not installed or could not be started."),
        Error::NoLicense => tr("Hetairos AI has no valid license."),
        Error::Other(message) => message,
    }
}

const ICON_IDLE: &str = "audio-speakers-symbolic";
const ICON_ACTIVE: &str = "media-playback-stop-symbolic";
/// Gap between the icon and the edge of its ring.
const ICON_MARGIN: i32 = 5;
/// How long an error stays on screen.
const ERROR_SECONDS: u32 = 6;

/// How much of the text is synthesized, drawn by every ring (only the active one shows).
struct Ring {
    /// 0.0..=1.0 once the total is known; `None` while Hetairos is still starting.
    fraction: Cell<Option<f64>>,
    /// Angle of the spinner shown while the fraction is unknown.
    spin: Cell<f64>,
}

thread_local! {
    static RING: Rc<Ring> = Rc::new(Ring { fraction: Cell::new(None), spin: Cell::new(0.0) });
}

/// The read-aloud button: the speaker icon with a hidden progress ring over it.
pub fn new_button() -> gtk::Button {
    let image = gtk::Image::from_icon_name(ICON_IDLE);
    image.set_margin_start(ICON_MARGIN);
    image.set_margin_end(ICON_MARGIN);
    image.set_margin_top(ICON_MARGIN);
    image.set_margin_bottom(ICON_MARGIN);
    let ring = gtk::DrawingArea::new();
    ring.set_can_target(false);
    ring.set_visible(false);
    ring.set_draw_func(|area, cr, width, height| {
        let state = RING.with(Rc::clone);
        let color = area.color();
        let (cx, cy) = (f64::from(width) / 2.0, f64::from(height) / 2.0);
        let radius = cx.min(cy) - 1.5;
        cr.set_line_width(2.0);
        let rgba = |alpha: f32| {
            cr.set_source_rgba(
                f64::from(color.red()),
                f64::from(color.green()),
                f64::from(color.blue()),
                f64::from(color.alpha() * alpha),
            )
        };
        rgba(0.25);
        cr.arc(cx, cy, radius, 0.0, TAU);
        let _ = cr.stroke();
        rgba(1.0);
        match state.fraction.get() {
            Some(fraction) => cr.arc(cx, cy, radius, -FRAC_PI_2, -FRAC_PI_2 + TAU * fraction.clamp(0.0, 1.0)),
            None => cr.arc(cx, cy, radius, state.spin.get(), state.spin.get() + TAU / 4.0),
        }
        let _ = cr.stroke();
    });
    // The spinner turns while the ring is on screen and its fraction is unknown.
    ring.add_tick_callback(|area, _| {
        let state = RING.with(Rc::clone);
        if state.fraction.get().is_none() {
            state.spin.set((state.spin.get() + 0.12) % TAU);
            area.queue_draw();
        }
        glib::ControlFlow::Continue
    });
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&image));
    overlay.add_overlay(&ring);
    let button = gtk::Button::new();
    button.set_child(Some(&overlay));
    button.set_tooltip_text(Some(&idle_tooltip()));
    button
}

/// The icon and the ring inside a button made by [`new_button`].
fn parts(button: &gtk::Button) -> Option<(gtk::Image, gtk::Widget)> {
    let overlay = button.child()?.downcast::<gtk::Overlay>().ok()?;
    let image = overlay.child()?.downcast::<gtk::Image>().ok()?;
    let ring = image.next_sibling()?;
    Some((image, ring))
}

pub struct Speaker {
    /// Changes on every start and stop; a running read ends when it no longer matches.
    generation: Cell<u64>,
    active: Cell<bool>,
    pipeline: RefCell<Option<gst::Pipeline>>,
    source: RefCell<Option<gst_app::AppSrc>>,
    button: RefCell<Option<gtk::Button>>,
    /// Name of the synthesis in Hetairos, to cancel it.
    request: RefCell<Option<String>>,
    /// Pieces of audio received for the current read.
    pieces: Cell<u32>,
    /// The last piece of audio has been given to the player.
    sealed: Cell<bool>,
}

thread_local! {
    static SPEAKER: Rc<Speaker> = Rc::new(Speaker {
        generation: Cell::new(0),
        active: Cell::new(false),
        pipeline: RefCell::new(None),
        source: RefCell::new(None),
        button: RefCell::new(None),
        request: RefCell::new(None),
        pieces: Cell::new(0),
        sealed: Cell::new(false),
    });
}

/// The one speaker of the browser: only one thing is read at a time.
pub fn speaker() -> Rc<Speaker> {
    SPEAKER.with(Rc::clone)
}

impl Speaker {
    pub fn is_active(&self) -> bool {
        self.active.get()
    }

    /// Stops speaking (or waiting for the audio) and returns the button to its idle look.
    pub fn stop(&self) {
        self.generation.set(self.generation.get() + 1);
        self.release();
        self.finish(None);
    }

    /// Stops the player and tells Hetairos to stop synthesizing.
    fn release(&self) {
        self.source.borrow_mut().take();
        if let Some(pipeline) = self.pipeline.borrow_mut().take() {
            let _ = pipeline.set_state(gst::State::Null);
        }
        if let Some(id) = self.request.borrow_mut().take() {
            hetairos::cancel_synthesis(&id);
        }
    }

    fn finish(&self, error: Option<String>) {
        self.active.set(false);
        if let Some(button) = self.button.borrow_mut().take() {
            if let Some((image, ring)) = parts(&button) {
                image.set_icon_name(Some(ICON_IDLE));
                ring.set_visible(false);
            }
            button.set_tooltip_text(Some(&idle_tooltip()));
            if let Some(message) = error {
                show_error(&button, &message);
            }
        }
    }

    /// Reads `text` aloud; `button` shows the state. Replaces anything already being read.
    pub fn start(self: &Rc<Self>, text: &str, button: &gtk::Button) {
        self.stop();
        let text = prepare(text);
        if text.is_empty() {
            show_error(button, &tr("There is no text to read on this page."));
            return;
        }
        let generation = self.generation.get();
        self.pieces.set(0);
        // The signals are broadcast on the bus, so the name must not be guessable.
        let request = format!("cetro-{}", glib::uuid_string_random());
        self.active.set(true);
        self.sealed.set(false);
        *self.button.borrow_mut() = Some(button.clone());
        *self.request.borrow_mut() = Some(request.clone());
        RING.with(|ring| ring.fraction.set(None));
        if let Some((image, ring)) = parts(button) {
            image.set_icon_name(Some(ICON_ACTIVE));
            ring.set_visible(true);
        }
        button.set_tooltip_text(Some(&tr("Preparing the audio… click to cancel")));

        // The player's messages (end of the audio, errors) are checked on a timer.
        let this = self.clone();
        glib::timeout_add_local(POLL, move || {
            if this.generation.get() != generation {
                return glib::ControlFlow::Break;
            }
            this.watch_player(generation)
        });

        let this = self.clone();
        glib::spawn_future_local(async move {
            let on_event = {
                let this = this.clone();
                move |event| this.on_event(event, generation)
            };
            let result = hetairos::synthesize_stream(&text, VOICE, SPEED, &request, on_event).await;
            if this.generation.get() != generation {
                return; // stopped or replaced meanwhile
            }
            match result {
                // Normally the last progress event already closed the stream.
                Ok(()) if this.pieces.get() > 0 => this.seal(),
                // Hetairos finished but no audio ever reached us: do not wait forever.
                Ok(()) => {
                    eprintln!("[speech] Hetairos finished without sending any audio");
                    this.release();
                    this.finish(Some(tr("Hetairos did not send any audio.")));
                    this.generation.set(this.generation.get() + 1);
                }
                Err(e) => {
                    this.release();
                    this.finish(Some(describe(e)));
                    this.generation.set(this.generation.get() + 1);
                }
            }
        });
    }

    fn on_event(&self, event: SpeechEvent, generation: u64) {
        if self.generation.get() != generation {
            return;
        }
        eprintln!("[speech] event {:?}", match &event {
            SpeechEvent::Audio(b) => format!("audio {} bytes", b.len()),
            SpeechEvent::Progress { done, total } => format!("progress {done}/{total}"),
        });
        match event {
            SpeechEvent::Audio(bytes) => {
                self.pieces.set(self.pieces.get() + 1);
                if let Err(e) = self.feed(bytes) {
                    self.release();
                    self.finish(Some(format!("{}: {e}", tr("Could not play the audio"))));
                    self.generation.set(self.generation.get() + 1);
                }
            }
            SpeechEvent::Progress { done, total } => {
                if total == 0 {
                    return;
                }
                let fraction = f64::from(done.min(total)) / f64::from(total);
                RING.with(|ring| ring.fraction.set(Some(fraction)));
                if let Some(button) = self.button.borrow().as_ref() {
                    if let Some((_, ring)) = parts(button) {
                        ring.queue_draw();
                    }
                    let percent = (fraction * 100.0).round().to_string();
                    let tip = if self.pipeline.borrow().is_some() {
                        trf("Reading aloud… {percent}% of the text prepared · click to stop", &[("percent", &percent)])
                    } else {
                        trf("Preparing the audio… {percent}% · click to cancel", &[("percent", &percent)])
                    };
                    button.set_tooltip_text(Some(&tip));
                }
                if done >= total {
                    self.seal();
                    if let Some(button) = self.button.borrow().as_ref() {
                        if let Some((_, ring)) = parts(button) {
                            ring.set_visible(false);
                        }
                        button.set_tooltip_text(Some(&tr("Stop reading")));
                    }
                }
            }
        }
    }

    /// Gives a piece of audio to the player, starting it with the first one.
    fn feed(&self, bytes: Vec<u8>) -> Result<(), Box<dyn std::error::Error>> {
        if self.pipeline.borrow().is_none() {
            let (pipeline, source) = build_pipeline()?;
            *self.pipeline.borrow_mut() = Some(pipeline);
            *self.source.borrow_mut() = Some(source);
        }
        if let Some(source) = self.source.borrow().as_ref() {
            source.push_buffer(gst::Buffer::from_slice(bytes))?;
        }
        Ok(())
    }

    /// No more audio will come: lets the player finish what it has.
    fn seal(&self) {
        if self.sealed.replace(true) {
            return;
        }
        if let Some(source) = self.source.borrow().as_ref() {
            let _ = source.end_of_stream();
        }
    }

    /// Checks whether the player reached the end or failed.
    fn watch_player(&self, generation: u64) -> glib::ControlFlow {
        let Some(bus) = self.pipeline.borrow().as_ref().and_then(|p| p.bus()) else {
            return glib::ControlFlow::Continue;
        };
        let Some(message) = bus.pop_filtered(&[gst::MessageType::Eos, gst::MessageType::Error]) else {
            return glib::ControlFlow::Continue;
        };
        let error = match message.view() {
            gst::MessageView::Error(e) => Some(format!("{}: {}", tr("Could not play the audio"), e.error())),
            _ => None,
        };
        self.release();
        self.finish(error);
        self.generation.set(generation + 1);
        glib::ControlFlow::Break
    }
}

/// `appsrc ! decodebin ! audioconvert ! audioresample ! autoaudiosink`: plays an Ogg
/// Opus stream that is still being written (the audio never touches the disk).
fn build_pipeline() -> Result<(gst::Pipeline, gst_app::AppSrc), Box<dyn std::error::Error>> {
    gst::init()?;
    let pipeline = gst::parse::launch(
        "appsrc name=src stream-type=stream format=bytes ! decodebin ! audioconvert ! audioresample ! autoaudiosink",
    )?
    .downcast::<gst::Pipeline>()
    .map_err(|_| "the description did not make a pipeline")?;
    let source = pipeline
        .by_name("src")
        .ok_or("no source element")?
        .downcast::<gst_app::AppSrc>()
        .map_err(|_| "the source is not an appsrc")?;
    pipeline.set_state(gst::State::Playing)?;
    Ok((pipeline, source))
}

/// A short message under `button` that goes away by itself.
fn show_error(button: &gtk::Button, message: &str) {
    let label = gtk::Label::builder().label(message).wrap(true).max_width_chars(40).build();
    let popover = gtk::Popover::new();
    popover.set_child(Some(&label));
    popover.set_parent(button);
    popover.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    popover.popup();
    let weak = popover.downgrade();
    glib::timeout_add_seconds_local_once(ERROR_SECONDS, move || {
        if let Some(p) = weak.upgrade() {
            p.popdown();
        }
    });
}

pub fn idle_tooltip() -> String {
    tr("Read aloud (uses Hetairos AI)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitespace_is_tidied() {
        assert_eq!(prepare("  Hola\n\n  mundo \t. "), "Hola mundo .");
    }

    #[test]
    fn symbols_alone_are_not_spoken() {
        assert_eq!(prepare("... ---\n***"), "");
        assert_eq!(prepare("   "), "");
    }

    #[test]
    fn long_text_is_capped_at_a_word() {
        let out = prepare(&"palabra ".repeat(MAX_TEXT));
        assert!(out.chars().count() <= MAX_TEXT);
        assert!(out.ends_with("palabra"));
    }

    /// Manual check that sound comes out, feeding the file in small pieces like Hetairos does:
    /// `CETRO_TEST_AUDIO=file.opus cargo test plays_a_file -- --ignored` (an Ogg Opus file).
    #[test]
    #[ignore]
    fn plays_a_file() {
        let audio = std::fs::read(std::env::var("CETRO_TEST_AUDIO").expect("CETRO_TEST_AUDIO")).unwrap();
        let (pipeline, source) = build_pipeline().unwrap();
        for piece in audio.chunks(4000) {
            source.push_buffer(gst::Buffer::from_slice(piece.to_vec())).unwrap();
        }
        source.end_of_stream().unwrap();
        let bus = pipeline.bus().unwrap();
        let message = bus.timed_pop_filtered(
            gst::ClockTime::from_seconds(60),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        );
        pipeline.set_state(gst::State::Null).unwrap();
        assert!(matches!(message.map(|m| m.type_()), Some(gst::MessageType::Eos)));
    }
}
