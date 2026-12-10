//! Notificaciones efímeras que se apilan en una esquina.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub const INFO_TTL: Duration = Duration::from_secs(4);
pub const ERROR_TTL: Duration = Duration::from_secs(8);
/// Las que se ven a la vez; al llegar más, se descarta la más antigua.
pub const MAX_VISIBLE: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Toast {
    pub id: u64,
    pub level: Level,
    pub text: String,
    /// Progreso de una tarea (0–1). Mientras lo tenga, no caduca.
    pub progress: Option<f32>,
    pub at: Instant,
}

impl Toast {
    fn ttl(&self) -> Duration {
        match self.level {
            Level::Info => INFO_TTL,
            Level::Warn | Level::Error => ERROR_TTL,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Toasts {
    items: VecDeque<Toast>,
    next_id: u64,
}

impl Toasts {
    pub fn push(&mut self, level: Level, text: impl Into<String>, now: Instant) -> u64 {
        let text = text.into();
        // El mismo mensaje repetido no se apila: se renueva.
        if let Some(t) = self
            .items
            .iter_mut()
            .find(|t| t.level == level && t.text == text && t.progress.is_none())
        {
            t.at = now;
            return t.id;
        }
        self.next_id += 1;
        self.items.push_back(Toast {
            id: self.next_id,
            level,
            text,
            progress: None,
            at: now,
        });
        while self.items.len() > MAX_VISIBLE {
            // Se descarta la más antigua que no tenga progreso (si todas lo tienen, la primera).
            let i = self.items.iter().position(|t| t.progress.is_none()).unwrap_or(0);
            self.items.remove(i);
        }
        self.next_id
    }

    /// Cambia el texto de un toast.
    pub fn set_text(&mut self, id: u64, text: impl Into<String>) {
        if let Some(t) = self.items.iter_mut().find(|t| t.id == id) {
            t.text = text.into();
        }
    }

    /// Fija el progreso de un toast (o lo quita con `None`, y entonces empieza a caducar).
    pub fn set_progress(&mut self, id: u64, progress: Option<f32>, now: Instant) {
        if let Some(t) = self.items.iter_mut().find(|t| t.id == id) {
            t.progress = progress.map(|p| p.clamp(0.0, 1.0));
            t.at = now;
        }
    }

    pub fn expire(&mut self, now: Instant) {
        self.items
            .retain(|t| t.progress.is_some() || now.saturating_duration_since(t.at) < t.ttl());
    }

    pub fn dismiss(&mut self, id: u64) {
        self.items.retain(|t| t.id != id);
    }

    /// De la más antigua a la más reciente.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Toast> {
        self.items.iter()
    }

    #[cfg(test)]
    pub fn last(&self) -> Option<&Toast> {
        self.items.back()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caducan_segun_el_nivel() {
        let t0 = Instant::now();
        let mut ts = Toasts::default();
        ts.push(Level::Info, "info", t0);
        ts.push(Level::Error, "error", t0);
        ts.expire(t0 + INFO_TTL - Duration::from_millis(1));
        assert_eq!(ts.iter().count(), 2);
        ts.expire(t0 + INFO_TTL);
        assert_eq!(ts.iter().map(|t| t.level).collect::<Vec<_>>(), [Level::Error]);
        ts.expire(t0 + ERROR_TTL);
        assert!(ts.is_empty());
    }

    #[test]
    fn maximo_visible_y_repetidos() {
        let t0 = Instant::now();
        let mut ts = Toasts::default();
        let job = ts.push(Level::Info, "descargando", t0);
        ts.set_progress(job, Some(0.5), t0);
        for i in 0..6 {
            ts.push(Level::Info, format!("m{i}"), t0);
        }
        let texts: Vec<_> = ts.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, ["descargando", "m3", "m4", "m5"]);
        // Repetir uno lo renueva en lugar de duplicarlo.
        let id = ts.push(Level::Info, "m4", t0 + Duration::from_secs(3));
        assert_eq!(ts.iter().count(), MAX_VISIBLE);
        ts.expire(t0 + INFO_TTL);
        let texts: Vec<_> = ts.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, ["descargando", "m4"]);
        ts.dismiss(id);
        ts.dismiss(job);
        assert!(ts.is_empty());
    }
}
