//! Mapa de zonas clicables, rehecho en cada render.

use ratatui::layout::{Position, Rect};

use super::layout::Pane;

/// Columnas ordenables de una lista de pistas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    No,
    Title,
    Artist,
    Album,
    Year,
    Duration,
}

/// Qué hay bajo una zona de la pantalla.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    /// Fondo de un panel (enfoca el panel; la rueda lo desplaza).
    Pane(Pane),
    Tab(Pane),
    SidebarItem(usize),
    /// Fila del panel principal (índice absoluto).
    Row(usize),
    Header(Column),
    QueueRow(usize),
    Progress,
    /// Zona del volumen (la rueda lo cambia).
    Volume,
    /// Barra del volumen (el clic lo fija según la posición).
    VolumeBar,
    PlayPause,
    Prev,
    Next,
    Shuffle,
    Repeat,
    SearchBox,
    /// Un toast (el clic lo cierra).
    Toast(u64),
    /// Fuera de un overlay (el clic lo cierra).
    Backdrop,
    /// Dentro de un overlay (no llega a lo de debajo).
    Overlay,
    PaletteItem(usize),
    Visualizer,
    Cover,
}

impl HitTarget {
    /// Panel al que pertenece (para la rueda del ratón).
    pub fn pane(self) -> Option<Pane> {
        match self {
            HitTarget::Pane(p) => Some(p),
            HitTarget::SidebarItem(_) => Some(Pane::Sidebar),
            HitTarget::Row(_) | HitTarget::Header(_) => Some(Pane::Main),
            HitTarget::QueueRow(_) => Some(Pane::Queue),
            _ => None,
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct HitMap {
    items: Vec<(Rect, HitTarget)>,
}

impl HitMap {
    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// Las zonas que se añaden después tienen prioridad (van encima).
    pub fn push(&mut self, rect: Rect, target: HitTarget) {
        if !rect.is_empty() {
            self.items.push((rect, target));
        }
    }

    pub fn at(&self, x: u16, y: u16) -> Option<(Rect, HitTarget)> {
        self.items
            .iter()
            .rev()
            .find(|(r, _)| r.contains(Position::new(x, y)))
            .copied()
    }

    pub fn rect_of(&self, target: HitTarget) -> Option<Rect> {
        self.items
            .iter()
            .rev()
            .find(|(_, t)| *t == target)
            .map(|(r, _)| *r)
    }
}

/// Fracción (0–1) de la posición horizontal `x` dentro de `rect`.
pub fn ratio_at(rect: Rect, x: u16) -> f64 {
    if rect.width <= 1 {
        return 0.0;
    }
    let dx = x.saturating_sub(rect.x).min(rect.width - 1);
    f64::from(dx) / f64::from(rect.width - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lo_ultimo_tiene_prioridad() {
        let mut h = HitMap::default();
        h.push(Rect::new(0, 0, 10, 10), HitTarget::Pane(Pane::Main));
        h.push(Rect::new(0, 2, 10, 1), HitTarget::Row(5));
        h.push(Rect::new(0, 3, 0, 1), HitTarget::Row(6)); // vacía: se ignora
        assert_eq!(h.at(3, 2).map(|x| x.1), Some(HitTarget::Row(5)));
        assert_eq!(h.at(3, 3).map(|x| x.1), Some(HitTarget::Pane(Pane::Main)));
        assert_eq!(h.at(10, 3), None);
        assert_eq!(h.rect_of(HitTarget::Row(5)), Some(Rect::new(0, 2, 10, 1)));
    }

    #[test]
    fn fraccion_horizontal() {
        let r = Rect::new(10, 0, 11, 1);
        assert_eq!(ratio_at(r, 10), 0.0);
        assert_eq!(ratio_at(r, 15), 0.5);
        assert_eq!(ratio_at(r, 20), 1.0);
        assert_eq!(ratio_at(r, 99), 1.0);
        assert_eq!(ratio_at(r, 0), 0.0);
    }
}
