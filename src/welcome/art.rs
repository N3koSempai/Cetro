//! The two looping drawings of the overview page. They are drawn with Cairo: GTK loads SVG
//! through a sandboxed loader that does not start everywhere (see `theme::mark`), and a drawing
//! made of paths needs nothing from the system. Palette as in `theme.css`.

use gtk::cairo::Context;
use gtk::glib;
use gtk::prelude::*;
use std::cell::Cell;
use std::f64::consts::PI;
use std::rc::Rc;

/// Size of the scene; the area scales it to fit.
const W: f64 = 340.0;
const H: f64 = 150.0;

type Rgb = (f64, f64, f64);
const ACCENT: Rgb = (0.239, 0.941, 0.541);
const RAISED: Rgb = (0.086, 0.106, 0.133);
const SUNKEN: Rgb = (0.039, 0.055, 0.078);
const TEXT: Rgb = (0.788, 0.820, 0.851);
const EDGE: Rgb = (0.941, 0.965, 0.988);
const DANGER: Rgb = (0.973, 0.318, 0.286);

fn ink(cr: &Context, color: Rgb, alpha: f64) {
    cr.set_source_rgba(color.0, color.1, color.2, alpha);
}

fn round(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, PI * 1.5);
    cr.close_path();
}

fn fill(cr: &Context, color: Rgb, alpha: f64) {
    ink(cr, color, alpha);
    let _ = cr.fill();
}

fn stroke(cr: &Context, color: Rgb, alpha: f64, width: f64) {
    ink(cr, color, alpha);
    cr.set_line_width(width);
    let _ = cr.stroke();
}

/// Smooth 0 → 1 as `x` goes from 0 to 1.
fn ease(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// An area that draws `scene` with the time in seconds. With animations off it draws once, at
/// `still`, a moment in which the scene is complete.
fn animated(scene: fn(&Context, f64), still: f64, description: &str) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder().content_width(300).content_height(132).halign(gtk::Align::Center).build();
    let time = Rc::new(Cell::new(still));
    let clock = time.clone();
    area.set_draw_func(move |_, cr, width, height| {
        let (width, height) = (f64::from(width), f64::from(height));
        let scale = (width / W).min(height / H);
        cr.translate((width - W * scale) / 2.0, (height - H * scale) / 2.0);
        cr.scale(scale, scale);
        scene(cr, clock.get());
    });
    if gtk::Settings::default().is_some_and(|s| s.is_gtk_enable_animations()) {
        let start = Cell::new(None::<i64>);
        // Ticks only while the area is on screen, and ends with it.
        let _ = area.add_tick_callback(move |area, frame| {
            let now = frame.frame_time();
            let first = start.get().unwrap_or(now);
            start.set(Some(first));
            time.set((now - first) as f64 / 1e6);
            area.queue_draw();
            glib::ControlFlow::Continue
        });
    }
    area.update_property(&[gtk::accessible::Property::Label(description)]);
    area
}

/// A browser loading a page, an ad dropping out of it, and a shield taking its place.
pub fn standard(description: &str) -> gtk::DrawingArea {
    animated(browser, 5.0, description)
}

/// A video turning into a summary, a question being searched, and a voice reading.
pub fn enhanced(description: &str) -> gtk::DrawingArea {
    animated(assistant, 7.0, description)
}

fn browser(cr: &Context, t: f64) {
    let p = t % 7.0;
    round(cr, 20.0, 8.0, 300.0, 134.0, 12.0);
    ink(cr, RAISED, 1.0);
    let _ = cr.fill_preserve();
    stroke(cr, EDGE, 0.14, 1.0);

    for (i, x) in [32.0, 104.0, 176.0].into_iter().enumerate() {
        round(cr, x, 16.0, 64.0, 16.0, 5.0);
        fill(cr, TEXT, if i == 0 { 0.16 } else { 0.07 });
    }
    cr.rectangle(32.0, 30.0, 64.0, 2.0);
    fill(cr, ACCENT, 1.0);

    // The address bar, with the page loading along its foot.
    round(cr, 32.0, 38.0, 256.0, 16.0, 8.0);
    fill(cr, SUNKEN, 1.0);
    round(cr, 44.0, 44.0, 70.0, 4.0, 2.0);
    fill(cr, TEXT, 0.3);
    let _ = cr.save();
    round(cr, 32.0, 38.0, 256.0, 16.0, 8.0);
    cr.clip();
    cr.rectangle(32.0, 50.0, 256.0 * ease(p / 2.5), 4.0);
    fill(cr, ACCENT, 0.9 * (1.0 - ease((p - 2.5) / 0.7)));
    let _ = cr.restore();

    // The page, written line by line.
    let shown = ease((p - 0.4) / 1.6);
    for (i, width) in [150.0, 120.0, 160.0, 100.0, 140.0].into_iter().enumerate() {
        round(cr, 32.0, 66.0 + 14.0 * i as f64, width * shown, 6.0, 3.0);
        fill(cr, TEXT, 0.22);
    }

    // The ad, until the blocker takes it down.
    let ad = 1.0 - ease((p - 3.2) / 0.5);
    if ad > 0.0 {
        round(cr, 216.0, 64.0, 72.0, 52.0, 8.0);
        fill(cr, DANGER, 0.2 * ad);
        cr.set_dash(&[4.0, 3.0], 0.0);
        round(cr, 216.0, 64.0, 72.0, 52.0, 8.0);
        stroke(cr, DANGER, 0.7 * ad, 1.2);
        cr.set_dash(&[], 0.0);
        round(cr, 226.0, 76.0, 38.0, 6.0, 3.0);
        fill(cr, DANGER, 0.5 * ad);
        round(cr, 226.0, 90.0, 52.0, 6.0, 3.0);
        fill(cr, DANGER, 0.35 * ad);
    }

    // The shield pops in where it was, and leaves before the loop starts over.
    let pop = ease((p - 3.3) / 0.45);
    let alpha = pop * (1.0 - ease((p - 6.3) / 0.6));
    if alpha > 0.0 {
        let _ = cr.save();
        cr.translate(252.0, 90.0);
        let scale = pop + 0.15 * (pop * PI).sin();
        cr.scale(scale, scale);
        cr.move_to(0.0, -15.0);
        cr.line_to(12.0, -10.0);
        cr.line_to(12.0, 1.0);
        cr.curve_to(12.0, 9.0, 5.0, 14.0, 0.0, 17.0);
        cr.curve_to(-5.0, 14.0, -12.0, 9.0, -12.0, 1.0);
        cr.line_to(-12.0, -10.0);
        cr.close_path();
        ink(cr, ACCENT, 0.16 * alpha);
        let _ = cr.fill_preserve();
        stroke(cr, ACCENT, alpha, 2.0);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_join(gtk::cairo::LineJoin::Round);
        cr.move_to(-5.0, 1.0);
        cr.line_to(-1.0, 6.0);
        cr.line_to(6.0, -4.0);
        stroke(cr, ACCENT, alpha, 2.0);
        let _ = cr.restore();
    }
}

fn assistant(cr: &Context, t: f64) {
    let p = t % 9.0;

    // The video.
    round(cr, 16.0, 30.0, 104.0, 66.0, 10.0);
    ink(cr, RAISED, 1.0);
    let _ = cr.fill_preserve();
    stroke(cr, EDGE, 0.14, 1.0);
    cr.arc(68.0, 58.0, 16.0, 0.0, 2.0 * PI);
    fill(cr, ACCENT, 0.18);
    cr.move_to(62.0, 49.0);
    cr.line_to(62.0, 67.0);
    cr.line_to(78.0, 58.0);
    cr.close_path();
    fill(cr, ACCENT, 1.0);
    round(cr, 26.0, 84.0, 84.0, 4.0, 2.0);
    fill(cr, TEXT, 0.15);
    round(cr, 26.0, 84.0, 84.0 * p / 9.0, 4.0, 2.0);
    fill(cr, ACCENT, 1.0);

    // What flows from the video to the summary.
    for k in 0..3 {
        let phase = (p * 0.8 + f64::from(k) / 3.0) % 1.0;
        cr.arc(128.0 + 44.0 * phase, 58.0, 2.5, 0.0, 2.0 * PI);
        fill(cr, ACCENT, (phase * PI).sin());
    }

    // The panel: a search, and the summary written line by line.
    round(cr, 176.0, 14.0, 148.0, 108.0, 12.0);
    ink(cr, RAISED, 1.0);
    let _ = cr.fill_preserve();
    stroke(cr, ACCENT, 0.55, 1.2);
    cr.arc(193.0, 30.0, 5.0, 0.0, 2.0 * PI);
    stroke(cr, TEXT, 0.6, 1.6);
    cr.move_to(197.0, 34.0);
    cr.line_to(201.0, 38.0);
    stroke(cr, TEXT, 0.6, 1.6);
    round(cr, 208.0, 27.0, 62.0, 5.0, 2.5);
    fill(cr, TEXT, 0.35);
    // A four-point spark, to say "AI".
    let (cx, cy, s) = (306.0, 30.0, 4.5 + 1.5 * (t * 3.0).sin());
    let k = s * 0.28;
    cr.move_to(cx, cy - s);
    for (x, y) in [(k, -k), (s, 0.0), (k, k), (0.0, s), (-k, k), (-s, 0.0), (-k, -k)] {
        cr.line_to(cx + x, cy + y);
    }
    cr.close_path();
    fill(cr, ACCENT, 1.0);

    let leaving = 1.0 - ease((p - 8.2) / 0.7);
    let mut typing: Option<(f64, f64)> = None;
    for (i, width) in [108.0, 96.0, 104.0, 84.0, 56.0].into_iter().enumerate() {
        let y = 50.0 + 13.0 * i as f64;
        let written = ease((p - 1.0 - 0.9 * i as f64) / 0.9);
        if written <= 0.0 {
            continue;
        }
        cr.arc(188.0, y + 3.0, 2.0, 0.0, 2.0 * PI);
        fill(cr, ACCENT, written * leaving);
        round(cr, 198.0, y, width * written, 6.0, 3.0);
        fill(cr, TEXT, 0.5 * leaving);
        if written < 1.0 {
            typing = Some((198.0 + width * written + 3.0, y));
        }
    }
    if let Some((x, y)) = typing {
        cr.rectangle(x, y - 1.0, 2.0, 8.0);
        fill(cr, ACCENT, 1.0);
    }

    // The voice.
    for i in 0..9 {
        let i = f64::from(i);
        let height = 4.0 + 16.0 * (t * 3.2 + i * 0.8).sin().abs() * (0.55 + 0.45 * (t * 1.1 + i).sin());
        round(cr, 20.0 + i * 11.0, 124.0 - height / 2.0, 5.0, height, 2.5);
        fill(cr, ACCENT, 0.85);
    }
}
