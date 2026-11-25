//! Política de descarte de pestañas: lógica pura, sin GTK, con tests.
//!
//! Niveles (inspirado en el ciclo de vida de páginas de Chrome, adaptado a lo que
//! expone WebKitGTK): `Live` (WebView activo) → `Dormant` (WebView liberado, se guarda
//! el historial). WebKitGTK no ofrece "congelar" una página, así que no hay nivel intermedio.

use super::event::TabId;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Policy {
    /// Una pestaña en segundo plano se descarta tras este tiempo sin usarse.
    pub idle_after: Duration,
    /// Máximo de pestañas vivas a la vez (se descartan las menos recientes).
    pub max_live: usize,
    /// Las fijadas no se descartan por inactividad ni por presión baja/media.
    pub protect_pinned: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            idle_after: Duration::from_secs(10 * 60),
            max_live: 10,
            protect_pinned: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressure {
    None,
    Low,
    Medium,
    Critical,
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub id: TabId,
    pub idle: Duration,
    pub live: bool,
    pub selected: bool,
    pub pinned: bool,
    pub loading: bool,
    pub playing_audio: bool,
    /// Su contenido se puede recrear cargando la URI (ver `url::is_restorable`).
    pub restorable: bool,
    /// Formulario con cambios sin enviar (lo informará un script de contenido; futuro).
    pub dirty: bool,
}

impl Candidate {
    /// Nunca se descarta, ni siquiera con presión crítica.
    fn untouchable(&self) -> bool {
        !self.live || self.selected || self.loading || self.playing_audio || !self.restorable || self.dirty
    }
}

/// Devuelve las pestañas a descartar, de la más antigua a la más reciente.
pub fn select_victims(policy: &Policy, cands: &[Candidate], pressure: Pressure) -> Vec<TabId> {
    let total_live = cands.iter().filter(|c| c.live).count();

    let mut eligible: Vec<&Candidate> = cands
        .iter()
        .filter(|c| !c.untouchable())
        .filter(|c| !(policy.protect_pinned && c.pinned && pressure != Pressure::Critical))
        .collect();
    eligible.sort_by(|a, b| b.idle.cmp(&a.idle));

    let mut victims: Vec<TabId> = match pressure {
        Pressure::None => eligible
            .iter()
            .filter(|c| c.idle >= policy.idle_after)
            .map(|c| c.id)
            .collect(),
        Pressure::Low => eligible.iter().take(1).map(|c| c.id).collect(),
        Pressure::Medium => eligible.iter().take(2).map(|c| c.id).collect(),
        Pressure::Critical => eligible.iter().map(|c| c.id).collect(),
    };

    // Tope de pestañas vivas.
    let remaining = total_live.saturating_sub(victims.len());
    if remaining > policy.max_live {
        let extra = remaining - policy.max_live;
        victims.extend(
            eligible
                .iter()
                .map(|c| c.id)
                .filter(|id| !victims.contains(id))
                .take(extra)
                .collect::<Vec<_>>(),
        );
    }
    victims
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(id: u64, idle_min: u64) -> Candidate {
        Candidate {
            id: TabId(id),
            idle: Duration::from_secs(idle_min * 60),
            live: true,
            selected: false,
            pinned: false,
            loading: false,
            playing_audio: false,
            restorable: true,
            dirty: false,
        }
    }

    fn ids(v: Vec<TabId>) -> Vec<u64> {
        v.into_iter().map(|t| t.0).collect()
    }

    #[test]
    fn descarta_las_inactivas_mas_antiguas_primero() {
        let c = vec![cand(1, 15), cand(2, 30), cand(3, 2)];
        assert_eq!(ids(select_victims(&Policy::default(), &c, Pressure::None)), vec![2, 1]);
    }

    #[test]
    fn nunca_toca_seleccionada_audio_carga_ni_no_restaurable() {
        let mut a = cand(1, 99);
        a.selected = true;
        let mut b = cand(2, 99);
        b.playing_audio = true;
        let mut c = cand(3, 99);
        c.loading = true;
        let mut d = cand(4, 99);
        d.restorable = false;
        let mut e = cand(5, 99);
        e.dirty = true;
        let all = vec![a, b, c, d, e];
        assert!(select_victims(&Policy::default(), &all, Pressure::Critical).is_empty());
    }

    #[test]
    fn las_dormidas_no_cuentan() {
        let mut a = cand(1, 99);
        a.live = false;
        assert!(select_victims(&Policy::default(), &[a], Pressure::Critical).is_empty());
    }

    #[test]
    fn tope_de_pestanas_vivas() {
        let policy = Policy { max_live: 2, ..Policy::default() };
        let c = vec![cand(1, 1), cand(2, 3), cand(3, 2), cand(4, 0)];
        // 4 vivas, tope 2 → se descartan las 2 menos recientes
        assert_eq!(ids(select_victims(&policy, &c, Pressure::None)), vec![2, 3]);
    }

    #[test]
    fn presion_escalona() {
        let c = vec![cand(1, 1), cand(2, 3), cand(3, 2)];
        let p = Policy::default();
        assert_eq!(ids(select_victims(&p, &c, Pressure::Low)), vec![2]);
        assert_eq!(ids(select_victims(&p, &c, Pressure::Medium)), vec![2, 3]);
        assert_eq!(ids(select_victims(&p, &c, Pressure::Critical)), vec![2, 3, 1]);
    }

    #[test]
    fn fijadas_solo_caen_en_presion_critica() {
        let mut a = cand(1, 99);
        a.pinned = true;
        let c = vec![a];
        let p = Policy::default();
        assert!(select_victims(&p, &c, Pressure::None).is_empty());
        assert!(select_victims(&p, &c, Pressure::Medium).is_empty());
        assert_eq!(ids(select_victims(&p, &c, Pressure::Critical)), vec![1]);
    }
}
