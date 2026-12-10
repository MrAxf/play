//! Overlay de la paleta de comandos (`:`): entrada arriba y sugerencias debajo.

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Clear;

use super::{backdrop, overlay_block, theme};
use crate::tui::app::{App, Overlay, Suggestion};
use crate::tui::hit::HitTarget;
use crate::util::{pad, truncate};

const MAX_WIDTH: u16 = 72;
const MAX_ROWS: usize = 10;
const NAME_W: usize = 15;

pub fn render(app: &mut App, f: &mut Frame, area: Rect) {
    backdrop(app, area);
    let Some(Overlay::Palette(p)) = &app.overlay else {
        return;
    };
    let text = p.input.text().to_owned();
    let cursor = p.input.cursor_width();
    let error = p.error.clone();
    let (list, selected) = app.palette_selection().unwrap_or_default();

    let w = MAX_WIDTH.min(area.width.saturating_sub(4));
    let rows = list.len().min(MAX_ROWS);
    // Entrada, separador, filas (al menos una para «sin resultados») y error.
    let inner_h = 2 + rows.max(1) as u16 + u16::from(error.is_some());
    let h = (inner_h + 2).min(area.height);
    if w < 20 || h < 4 {
        return;
    }
    let y = area.y + (area.height.saturating_sub(h)) / 5;
    let rect = Rect::new(area.x + (area.width - w) / 2, y, w, h);
    f.render_widget(Clear, rect);
    let block = overlay_block("Comandos").title_bottom(
        Line::styled(" Tab completar · Enter ejecutar · Esc cerrar ", theme::dim()).right_aligned(),
    );
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    app.hits.push(rect, HitTarget::Overlay);
    let iw = inner.width as usize;
    let row = |i: u16| Rect::new(inner.x, inner.y + i, inner.width, 1);

    // Entrada.
    let prompt = ": ";
    let shown = truncate(&text, iw.saturating_sub(prompt.len() + 1));
    f.render_widget(
        Line::from(vec![
            Span::styled(prompt, theme::title_focused()),
            Span::styled(shown, theme::text()),
        ]),
        row(0),
    );
    let cx = inner.x + (prompt.len() + cursor).min(iw.saturating_sub(1)) as u16;
    f.set_cursor_position(Position::new(cx, inner.y));
    if inner.height < 2 {
        return;
    }
    f.render_widget(Span::styled("─".repeat(iw), theme::border()), row(1));

    // Sugerencias (la lista se desplaza para que se vea la seleccionada).
    let visible = (inner.height as usize)
        .saturating_sub(2 + usize::from(error.is_some()))
        .min(MAX_ROWS);
    if list.is_empty() && visible > 0 {
        f.render_widget(Span::styled("  sin coincidencias", theme::dim()), row(2));
    }
    let offset = (selected + 1).saturating_sub(visible);
    for (n, (i, s)) in list.iter().enumerate().skip(offset).take(visible).enumerate() {
        let r = row(2 + n as u16);
        f.render_widget(suggestion_line(s, iw, i == selected), r);
        app.hits.push(r, HitTarget::PaletteItem(i));
    }
    if let Some(e) = error {
        let r = row(inner.height - 1);
        f.render_widget(Span::styled(truncate(&format!("✖ {e}"), iw), theme::error()), r);
    }
}

fn suggestion_line(s: &Suggestion, width: usize, selected: bool) -> Line<'static> {
    let def = s.def();
    let mut line = match &s.arg {
        Some(arg) => Line::from(vec![
            Span::styled(format!("  {} ", def.name), theme::dim()),
            Span::styled(arg.clone(), theme::strong()),
        ]),
        None => {
            let head = format!("  {}", pad(def.name, NAME_W));
            let args = format!(" {} ", def.args);
            let used = head.chars().count() + args.chars().count();
            Line::from(vec![
                Span::styled(head, theme::strong()),
                Span::styled(args, theme::dim()),
                Span::styled(truncate(def.desc, width.saturating_sub(used)), theme::text()),
            ])
        }
    };
    if selected {
        line = line.patch_style(theme::selected_focused());
        // Que el resaltado ocupe toda la fila.
        let w = line.width();
        if w < width {
            line.push_span(Span::raw(" ".repeat(width - w)));
        }
    }
    line
}
