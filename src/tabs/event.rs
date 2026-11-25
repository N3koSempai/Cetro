//! Bus de eventos de pestañas.
//!
//! Punto de enganche para el futuro sistema de extensiones y para el pipeline de IA:
//! quien quiera reaccionar a una pestaña se suscribe aquí, sin tocar la UI.

use std::cell::RefCell;
use std::rc::Rc;

/// Identificador estable de una pestaña (sobrevive a descartes y restauraciones).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TabId(pub u64);

#[derive(Clone, Debug)]
pub enum TabEvent {
    Created(TabId),
    Selected(TabId),
    Navigated { id: TabId, uri: String },
    TitleChanged { id: TabId, title: String },
    /// El WebView se liberó; la pestaña queda dormida con su historial guardado.
    Discarded(TabId),
    /// Se creó un WebView nuevo y se restauró el historial.
    Restored(TabId),
    Closed(TabId),
}

type Listener = Rc<dyn Fn(&TabEvent)>;

#[derive(Default)]
pub struct EventBus {
    listeners: RefCell<Vec<Listener>>,
}

impl EventBus {
    pub fn subscribe(&self, f: impl Fn(&TabEvent) + 'static) {
        self.listeners.borrow_mut().push(Rc::new(f));
    }

    pub fn emit(&self, event: TabEvent) {
        // Copia para que un oyente pueda suscribirse sin reentrar en el RefCell.
        let listeners = self.listeners.borrow().clone();
        for l in listeners {
            l(&event);
        }
    }
}
