//! Sistema de pestañas: modelo, ciclo de vida (vivas/dormidas) y política de descarte.

// Los eventos son la API que usarán extensiones e IA; aún no hay suscriptores.
#[allow(dead_code)]
pub mod event;
mod manager;
pub mod policy;
mod session;
mod tab;

pub use event::TabId;
pub use manager::{data_dir, TabManager};
pub use tab::Tab;
