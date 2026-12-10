//! Carátula de la pista actual (o un marcador si no hay imagen).

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};

use super::theme;
use crate::tui::app::App;
use crate::tui::hit::HitTarget;
use crate::tui::layout::Mode;

pub fn render(app: &mut App, f: &mut Frame, area: Rect, mode: Mode) {
    app.hits.push(area, HitTarget::Cover);
    let inner = if mode == Mode::Wide {
        let block = Block::new()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(theme::border());
        let inner = block.inner(area);
        f.render_widget(block, area);
        inner
    } else {
        // Pequeña, dentro de la barra de reproducción: se continúa su borde superior.
        let top = Rect::new(area.x, area.y.saturating_sub(1), area.width + 1, 1);
        f.render_widget(Line::styled("─".repeat(top.width as usize), theme::border()), top);
        area
    };
    if inner.is_empty() {
        return;
    }
    // Con un overlay encima se dibuja el marcador: los gráficos Sixel no se borran solos.
    if app.overlay.is_none() && app.cover.render(f, inner) {
        return;
    }
    placeholder(f, inner);
}

fn placeholder(f: &mut Frame, area: Rect) {
    let mut lines = vec![Line::default(); (area.height.saturating_sub(1) / 2) as usize];
    lines.push(Line::styled("♪", theme::dim()).centered());
    f.render_widget(Paragraph::new(lines), area);
}
