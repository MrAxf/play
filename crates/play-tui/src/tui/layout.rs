//! Reparto de la pantalla según su tamaño (breakpoints).
//!
//! - **Ancho** (≥ 120 columnas): barra lateral | lista | cola.
//! - **Medio** (80–119): barra lateral | lista o cola (con pestañas).
//! - **Estrecho** (< 80 columnas o < 20 filas): un solo panel con pestañas.
//!
//! Con altura suficiente (≥ 30 filas) el visualizador ocupa una franja sobre la barra de
//! reproducción. La carátula va encima de la cola (ancho) o dentro de la barra (medio).

use ratatui::layout::{Constraint, Layout, Rect};

pub const WIDE_MIN_WIDTH: u16 = 120;
pub const MEDIUM_MIN_WIDTH: u16 = 80;
pub const MIN_HEIGHT: u16 = 20;
pub const SIDEBAR_WIDTH: u16 = 24;
pub const QUEUE_WIDTH: u16 = 38;
/// Altura mínima del terminal para mostrar el visualizador.
pub const VIZ_MIN_HEIGHT: u16 = 30;
/// Ancho de la carátula dentro de la barra de reproducción (modo medio).
pub const SMALL_COVER_WIDTH: u16 = 7;
/// Filas que deben quedar para la cola bajo la carátula.
const QUEUE_MIN_ROWS: u16 = 8;

/// Qué elementos opcionales se quieren mostrar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Extras {
    pub visualizer: bool,
    pub cover: bool,
}

/// Paneles que pueden tener el foco.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pane {
    Sidebar,
    Main,
    Queue,
}

impl Pane {
    pub const ALL: [Pane; 3] = [Pane::Sidebar, Pane::Main, Pane::Queue];

    pub fn next(self) -> Pane {
        match self {
            Pane::Sidebar => Pane::Main,
            Pane::Main => Pane::Queue,
            Pane::Queue => Pane::Sidebar,
        }
    }

    pub fn prev(self) -> Pane {
        self.next().next()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Wide,
    Medium,
    Narrow,
}

impl Mode {
    pub fn for_area(area: Rect) -> Mode {
        if area.width < MEDIUM_MIN_WIDTH || area.height < MIN_HEIGHT {
            Mode::Narrow
        } else if area.width < WIDE_MIN_WIDTH {
            Mode::Medium
        } else {
            Mode::Wide
        }
    }

    /// Paneles que se eligen con pestañas (los que no caben a la vez).
    pub fn tabs(self) -> &'static [Pane] {
        match self {
            Mode::Wide => &[],
            Mode::Medium => &[Pane::Main, Pane::Queue],
            Mode::Narrow => &Pane::ALL,
        }
    }

    pub fn tab_label(pane: Pane) -> &'static str {
        match pane {
            Pane::Sidebar => "Navegar",
            Pane::Main => "Lista",
            Pane::Queue => "Cola",
        }
    }

    /// Filas del panel de reproducción (incluido su borde superior).
    pub fn now_playing_height(self) -> u16 {
        if self == Mode::Narrow { 3 } else { 4 }
    }
}

/// Zonas de la pantalla. Los paneles que no se ven en este modo valen `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppLayout {
    pub mode: Mode,
    pub tabs: Option<Rect>,
    pub sidebar: Option<Rect>,
    pub main: Option<Rect>,
    pub queue: Option<Rect>,
    pub visualizer: Option<Rect>,
    pub cover: Option<Rect>,
    pub now_playing: Rect,
    pub status: Rect,
}

impl AppLayout {
    #[cfg(test)]
    pub fn pane(&self, pane: Pane) -> Option<Rect> {
        match pane {
            Pane::Sidebar => self.sidebar,
            Pane::Main => self.main,
            Pane::Queue => self.queue,
        }
    }
}

/// Panel que ocupa la zona de pestañas cuando `focus` tiene el foco.
pub fn visible_tab(mode: Mode, focus: Pane) -> Pane {
    match mode {
        Mode::Medium if focus == Pane::Sidebar => Pane::Main,
        _ => focus,
    }
}

pub fn compute(area: Rect, focus: Pane, extras: Extras) -> AppLayout {
    let mode = Mode::for_area(area);
    let viz_h = match mode {
        _ if !extras.visualizer || area.height < VIZ_MIN_HEIGHT => 0,
        Mode::Wide => (area.height / 5).clamp(5, 10),
        Mode::Medium => 5,
        Mode::Narrow => 0,
    };
    let [body, viz, mut now_playing, status] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(viz_h),
        Constraint::Length(mode.now_playing_height()),
        Constraint::Length(1),
    ])
    .areas(area);

    let mut l = AppLayout {
        mode,
        tabs: None,
        sidebar: None,
        main: None,
        queue: None,
        visualizer: (viz_h > 0).then_some(viz),
        cover: None,
        now_playing,
        status,
    };
    match mode {
        Mode::Wide => {
            let [side, main, queue] = Layout::horizontal([
                Constraint::Length(SIDEBAR_WIDTH),
                Constraint::Fill(1),
                Constraint::Length(QUEUE_WIDTH),
            ])
            .areas(body);
            l.sidebar = Some(side);
            l.main = Some(main);
            // Carátula casi cuadrada (las celdas miden el doble de alto que de ancho).
            let cover_h = (QUEUE_WIDTH / 2).min(queue.height.saturating_sub(QUEUE_MIN_ROWS));
            if extras.cover && cover_h >= 6 {
                let [cover, rest] =
                    Layout::vertical([Constraint::Length(cover_h), Constraint::Fill(1)]).areas(queue);
                l.cover = Some(cover);
                l.queue = Some(rest);
            } else {
                l.queue = Some(queue);
            }
        }
        Mode::Medium => {
            let [side, right] =
                Layout::horizontal([Constraint::Length(SIDEBAR_WIDTH), Constraint::Fill(1)]).areas(body);
            let [tabs, pane] = Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(right);
            l.sidebar = Some(side);
            l.tabs = Some(tabs);
            if extras.cover {
                // A la izquierda de la barra de reproducción, bajo su borde superior.
                let inner_h = now_playing.height.saturating_sub(1);
                l.cover = Some(Rect::new(
                    now_playing.x,
                    now_playing.y + 1,
                    SMALL_COVER_WIDTH - 1,
                    inner_h,
                ));
                now_playing.x += SMALL_COVER_WIDTH;
                now_playing.width = now_playing.width.saturating_sub(SMALL_COVER_WIDTH);
                l.now_playing = now_playing;
            }
            match visible_tab(mode, focus) {
                Pane::Queue => l.queue = Some(pane),
                _ => l.main = Some(pane),
            }
        }
        Mode::Narrow => {
            let [tabs, pane] = Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(body);
            l.tabs = Some(tabs);
            match focus {
                Pane::Sidebar => l.sidebar = Some(pane),
                Pane::Main => l.main = Some(pane),
                Pane::Queue => l.queue = Some(pane),
            }
        }
    }
    l
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(w: u16, h: u16) -> Rect {
        Rect::new(0, 0, w, h)
    }

    fn compute_plain(area: Rect, focus: Pane) -> AppLayout {
        compute(area, focus, Extras::default())
    }

    const ALL: Extras = Extras {
        visualizer: true,
        cover: true,
    };

    #[test]
    fn ancho_con_visualizador_y_caratula() {
        let l = compute(r(160, 45), Pane::Main, ALL);
        let viz = l.visualizer.unwrap();
        assert_eq!((viz.width, viz.height), (160, 9));
        assert_eq!(viz.bottom(), l.now_playing.y);
        let cover = l.cover.unwrap();
        let queue = l.queue.unwrap();
        assert_eq!((cover.x, cover.width, cover.y), (queue.x, QUEUE_WIDTH, 0));
        assert_eq!(cover.bottom(), queue.y);
        assert!(queue.height >= QUEUE_MIN_ROWS);
        assert_eq!(l.main.unwrap().height, 45 - 9 - 4 - 1);
        // Poca altura: sin visualizador.
        assert!(compute(r(160, 29), Pane::Main, ALL).visualizer.is_none());
    }

    #[test]
    fn medio_con_caratula_pequena() {
        let l = compute(r(100, 30), Pane::Main, ALL);
        assert_eq!(l.visualizer.unwrap().height, 5);
        let cover = l.cover.unwrap();
        assert_eq!(cover, Rect::new(0, l.now_playing.y + 1, SMALL_COVER_WIDTH - 1, 3));
        assert_eq!(l.now_playing.x, SMALL_COVER_WIDTH);
    }

    #[test]
    fn estrecho_sin_extras() {
        let l = compute(r(60, 40), Pane::Main, ALL);
        assert!(l.visualizer.is_none() && l.cover.is_none());
    }

    #[test]
    fn ancho_muestra_los_tres_paneles() {
        let l = compute_plain(r(160, 45), Pane::Main);
        assert_eq!(l.mode, Mode::Wide);
        assert!(l.tabs.is_none());
        assert_eq!(l.sidebar.unwrap().width, SIDEBAR_WIDTH);
        assert_eq!(l.queue.unwrap().width, QUEUE_WIDTH);
        assert_eq!(l.main.unwrap().width, 160 - SIDEBAR_WIDTH - QUEUE_WIDTH);
        assert_eq!(l.now_playing.height, 4);
        assert_eq!(l.status, Rect::new(0, 44, 160, 1));
        assert_eq!(l.main.unwrap().height, 45 - 4 - 1);
    }

    #[test]
    fn medio_alterna_lista_y_cola() {
        let l = compute_plain(r(100, 30), Pane::Sidebar);
        assert_eq!(l.mode, Mode::Medium);
        assert!(l.sidebar.is_some() && l.main.is_some() && l.queue.is_none());
        assert_eq!(l.tabs.unwrap().y, 0);
        assert_eq!(l.main.unwrap().y, 1);
        let l = compute_plain(r(100, 30), Pane::Queue);
        assert!(l.main.is_none() && l.queue.is_some());
        assert_eq!(
            l.queue,
            Some(Rect::new(SIDEBAR_WIDTH, 1, 100 - SIDEBAR_WIDTH, 30 - 1 - 4 - 1))
        );
    }

    #[test]
    fn estrecho_muestra_solo_el_panel_con_foco() {
        for area in [r(60, 20), r(150, 15)] {
            for focus in Pane::ALL {
                let l = compute_plain(area, focus);
                assert_eq!(l.mode, Mode::Narrow);
                let visible: Vec<_> = Pane::ALL.into_iter().filter(|p| l.pane(*p).is_some()).collect();
                assert_eq!(visible, [focus]);
                assert_eq!(l.now_playing.height, 3);
                assert_eq!(l.pane(focus).unwrap().width, area.width);
            }
        }
    }

    #[test]
    fn foco_ciclico() {
        assert_eq!(Pane::Queue.next(), Pane::Sidebar);
        assert_eq!(Pane::Sidebar.prev(), Pane::Queue);
        assert_eq!(Pane::Main.prev(), Pane::Sidebar);
    }
}
