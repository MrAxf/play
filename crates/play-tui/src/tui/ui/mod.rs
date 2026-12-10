//! Dibujo de la interfaz. Además de pintar, cada componente registra sus zonas clicables en
//! `app.hits` y ajusta el desplazamiento de sus listas al alto disponible.

mod cover;
mod help;
mod library;
mod now_playing;
mod palette;
mod queue;
mod sidebar;
mod status;
mod toasts;
mod visualizer;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders};
use unicode_width::UnicodeWidthStr;

use super::app::{App, Overlay};
use super::hit::HitTarget;
use super::layout::{self, Extras, Mode, Pane};
use super::theme;
use super::viz::VizMode;

pub fn render(app: &mut App, f: &mut Frame) {
    theme::install(&app.theme);
    app.hits.clear();
    let extras = Extras {
        visualizer: app.viz.mode != VizMode::Off,
        cover: app.covers,
    };
    let l = layout::compute(f.area(), app.focus, extras);
    if let Some(r) = l.tabs {
        tabs(app, f, r, l.mode);
    }
    if let Some(r) = l.sidebar {
        sidebar::render(app, f, r);
    }
    if let Some(r) = l.main {
        library::render(app, f, r);
    }
    if let Some(r) = l.queue {
        queue::render(app, f, r);
    }
    match l.visualizer {
        Some(r) => visualizer::render(app, f, r),
        None => app.viz.bands = 0,
    }
    if let Some(r) = l.cover {
        cover::render(app, f, r, l.mode);
    }
    now_playing::render(app, f, l.now_playing, l.mode);
    status::render(app, f, l.status);
    // Encima de todo, salvo los overlays.
    let top = l.tabs.map_or(0, |t| t.bottom());
    // A la izquierda de la carátula: el texto encima de un gráfico Sixel deja restos.
    let right = l
        .cover
        .filter(|c| l.mode == Mode::Wide && c.y <= top)
        .map_or(f.area().width, |c| c.x);
    let toast_area = Rect::new(0, top, right, l.now_playing.y.saturating_sub(top));
    toasts::render(app, f, toast_area);
    match app.overlay {
        Some(Overlay::Help { .. }) => help::render(app, f, f.area()),
        Some(Overlay::Palette(_)) => palette::render(app, f, f.area()),
        Some(Overlay::Confirm { .. }) => confirm(app, f, f.area()),
        None => {}
    }
}

/// Pregunta de sí/no.
fn confirm(app: &mut App, f: &mut Frame, area: Rect) {
    backdrop(app, area);
    let Some(Overlay::Confirm { msg, .. }) = &app.overlay else {
        return;
    };
    let msg = msg.clone();
    let hint = "s / Enter: sí  ·  n / Esc: no";
    let w = (msg.width().max(hint.width()) as u16 + 6).min(area.width.saturating_sub(2));
    let rect = centered(area, w, 6);
    if rect.width < 12 || rect.height < 4 {
        return;
    }
    f.render_widget(ratatui::widgets::Clear, rect);
    let block = overlay_block("Confirmar");
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    let lines = vec![
        Line::default(),
        Line::styled(msg, theme::strong()),
        Line::styled(hint, theme::dim()),
    ];
    f.render_widget(
        ratatui::widgets::Paragraph::new(lines)
            .alignment(ratatui::layout::Alignment::Center)
            .wrap(ratatui::widgets::Wrap { trim: true }),
        inner,
    );
    app.hits.push(rect, HitTarget::Overlay);
}

/// Fondo de un overlay: todo lo de fuera lo cierra al hacer clic.
fn backdrop(app: &mut App, area: Rect) {
    app.hits.push(area, HitTarget::Backdrop);
}

/// Rectángulo de `w`×`h` centrado en `area` (recortado si no cabe).
fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

/// Bloque de un overlay.
fn overlay_block<'a>(title: &'a str) -> Block<'a> {
    Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme::border_focused())
        .title(Line::styled(format!(" {title} "), theme::title_focused()))
}

/// Bloque con borde de un panel; resaltado si tiene el foco.
fn pane_block<'a>(app: &App, pane: Pane, title: impl Into<Line<'a>>) -> Block<'a> {
    let focused = app.focus == pane;
    Block::new()
        .borders(Borders::ALL)
        .border_type(if focused {
            BorderType::Thick
        } else {
            BorderType::Rounded
        })
        .border_style(if focused {
            theme::border_focused()
        } else {
            theme::border()
        })
        .title(title.into().style(if focused {
            theme::title_focused()
        } else {
            theme::title()
        }))
}

/// Fila de pestañas de los modos medio y estrecho.
fn tabs(app: &mut App, f: &mut Frame, area: Rect, mode: Mode) {
    let visible = layout::visible_tab(mode, app.focus);
    let mut x = area.x;
    let end = area.right();
    for (i, &pane) in mode.tabs().iter().enumerate() {
        if i > 0 && x < end {
            f.render_widget(Span::styled("│", theme::dim()), Rect::new(x, area.y, 1, 1));
            x += 1;
        }
        let label = format!(" {} ", Mode::tab_label(pane));
        let w = (label.chars().count() as u16).min(end.saturating_sub(x));
        if w == 0 {
            break;
        }
        let rect = Rect::new(x, area.y, w, 1);
        let style = if pane == visible {
            theme::tab_active()
        } else {
            theme::tab()
        };
        f.render_widget(Span::styled(label, style), rect);
        app.hits.push(rect, HitTarget::Tab(pane));
        x += w;
    }
}

#[cfg(test)]
mod tests;
