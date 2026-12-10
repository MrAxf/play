//! Línea de estado: búsqueda, progreso del escaneo y atajos (los mensajes son toasts).

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::theme;
use crate::tui::app::App;
use crate::tui::hit::HitTarget;
use crate::util::truncate;

const SEARCH_HINT: &str = "Enter aceptar · Esc cancelar · artist: album: year:1990..2000 -genre:";

pub fn render(app: &mut App, f: &mut Frame, area: Rect) {
    if let (Some(text), Some(cursor)) = (app.search_text(), app.search_cursor()) {
        let prompt = "/ ";
        let hint_w = (SEARCH_HINT.width() as u16 + 1).min(area.width / 2);
        let input_w = area.width.saturating_sub(hint_w) as usize;
        let shown = truncate(text, input_w.saturating_sub(prompt.len() + 1));
        f.render_widget(
            Line::from(vec![
                Span::styled(prompt, theme::title_focused()),
                Span::raw(shown),
            ]),
            area,
        );
        if hint_w > 0 && area.width > hint_w {
            let r = Rect::new(area.right() - hint_w, area.y, hint_w, 1);
            f.render_widget(
                Line::styled(truncate(SEARCH_HINT, hint_w as usize - 1), theme::dim()).right_aligned(),
                r,
            );
        }
        let cx = area.x + (prompt.len() + cursor).min(input_w.saturating_sub(1)) as u16;
        f.set_cursor_position(Position::new(cx, area.y));
        app.hits.push(area, HitTarget::SearchBox);
        return;
    }

    let mut spans = Vec::new();
    if let Some(s) = app.scan {
        let mut text = format!(" Escaneando {}/{} ", s.done, s.total);
        if s.warnings > 0 {
            text += &format!("({} avisos) ", s.warnings);
        }
        spans.push(Span::styled(text, theme::info()));
    }
    let left = Line::from(spans);
    let left_w = left.width() as u16;
    f.render_widget(left, area);

    // Atajos a la derecha, solo si caben.
    for hints in [app.keymap.hints(true), app.keymap.hints(false)] {
        let hints_w = hints.width() as u16 + 1;
        if left_w + hints_w + 2 <= area.width {
            let r = Rect::new(area.right() - hints_w, area.y, hints_w, 1);
            f.render_widget(Line::styled(hints, theme::dim()).right_aligned(), r);
            break;
        }
    }
}
