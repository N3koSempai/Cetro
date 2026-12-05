//! The question box: a field that wraps and grows downwards as the question gets longer.
//! `Enter` sends, `Shift+Enter` starts a new line.

use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::RefCell;
use std::rc::Rc;

/// Height with one line, and the most it grows to before scrolling.
const MIN_HEIGHT: i32 = 48;
const MAX_HEIGHT: i32 = 200;

type Submit = Box<dyn Fn(&AskBox)>;

#[derive(Clone)]
pub struct AskBox {
    pub root: gtk::Overlay,
    view: gtk::TextView,
    scroller: gtk::ScrolledWindow,
    on_submit: Rc<RefCell<Option<Submit>>>,
}

impl AskBox {
    pub fn new(placeholder: &str) -> Self {
        let view = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .accepts_tab(false)
            // One line of 16 px text sits in the middle of `MIN_HEIGHT`, level with the button.
            .top_margin(18)
            .bottom_margin(10)
            .pixels_inside_wrap(4)
            .left_margin(8)
            .right_margin(8)
            .build();
        view.update_property(&[gtk::accessible::Property::Label(placeholder)]);
        let scroller = gtk::ScrolledWindow::builder()
            .child(&view)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .min_content_height(MIN_HEIGHT)
            .max_content_height(MAX_HEIGHT)
            .build();
        let hint = gtk::Label::builder()
            .label(placeholder)
            .xalign(0.0)
            .valign(gtk::Align::Center)
            .margin_start(8)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .can_target(false)
            .css_classes(["cetro-placeholder"])
            .build();
        let root = gtk::Overlay::builder().child(&scroller).hexpand(true).build();
        root.add_overlay(&hint);
        view.buffer().connect_changed(move |buffer| hint.set_visible(buffer.char_count() == 0));

        let ask = Self { root, view, scroller, on_submit: Rc::default() };

        // Before the field's own handling, which would insert a new line.
        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let (view, scroller, root, on_submit) =
            (ask.view.downgrade(), ask.scroller.downgrade(), ask.root.downgrade(), Rc::downgrade(&ask.on_submit));
        keys.connect_key_pressed(move |keys, key, _, modifiers| {
            let enter = matches!(key, gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter);
            if !enter || modifiers.contains(gdk::ModifierType::SHIFT_MASK) {
                return glib::Propagation::Proceed;
            }
            let (Some(view), Some(scroller), Some(root), Some(on_submit)) =
                (view.upgrade(), scroller.upgrade(), root.upgrade(), on_submit.upgrade())
            else {
                return glib::Propagation::Proceed;
            };
            // An input method composing text takes Enter to confirm it.
            if !keys.current_event().is_some_and(|e| view.im_context_filter_keypress(&e)) {
                AskBox { root, view, scroller, on_submit }.submit();
            }
            glib::Propagation::Stop
        });
        ask.view.add_controller(keys);
        ask
    }

    /// What was written, as a single line.
    pub fn text(&self) -> String {
        let buffer = self.view.buffer();
        let (start, end) = buffer.bounds();
        single_line(&buffer.text(&start, &end, false))
    }

    pub fn set_text(&self, text: &str) {
        self.view.buffer().set_text(text);
    }

    pub fn grab_focus(&self) {
        self.view.grab_focus();
    }

    /// What `Enter` and the button next to the box do.
    pub fn connect_activate(&self, run: impl Fn(&AskBox) + 'static) {
        self.on_submit.replace(Some(Box::new(run)));
    }

    pub fn submit(&self) {
        if let Some(run) = self.on_submit.borrow().as_ref() {
            run(self);
        }
    }

    /// Reports how many pixels the box has grown past one line, each time it changes.
    pub fn connect_grown(&self, report: impl Fn(i32) + 'static) {
        let report = Rc::new(report);
        self.scroller.vadjustment().connect_changed(move |adjustment| {
            let grown = (adjustment.page_size() as i32 - MIN_HEIGHT).max(0);
            // Reported from outside the layout pass that is running now.
            let report = report.clone();
            glib::idle_add_local_once(move || report(grown));
        });
    }
}

fn single_line(text: &str) -> String {
    text.lines().map(str::trim).filter(|line| !line.is_empty()).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::single_line;

    #[test]
    fn lines_are_joined() {
        assert_eq!(single_line("  one \n\n two\nthree "), "one two three");
        assert_eq!(single_line("\n"), "");
    }
}
