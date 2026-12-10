//! Panel «Cola»: la lista desde la que se está reproduciendo.

use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{pane_block, theme};
use play_core::Repeat;

use crate::tui::app::App;
use crate::tui::hit::HitTarget;
use crate::tui::layout::Pane;
use crate::util::{fmt_opt, truncate};

/// Iconos de los modos activos: « ⤮ ↻».
pub fn mode_icons(app: &App) -> String {
    let mut s = String::new();
    if app.queue.shuffle() {
        s += " ⤮";
    }
    match app.queue.repeat() {
        Repeat::Off => {}
        Repeat::All => s += " ↻",
        Repeat::One => s += " ↻1",
    }
    s
}

pub fn render(app: &mut App, f: &mut Frame, area: Rect) {
    let len = app.queue.len();
    let icons = mode_icons(app);
    let title = match app.queue.index() {
        Some(i) => format!(" Cola {}/{len}{icons} ", i + 1),
        None if len > 0 => format!(" Cola {len}{icons} "),
        None => format!(" Cola{icons} "),
    };
    let block = pane_block(app, Pane::Queue, title);
    let inner = block.inner(area);
    f.render_widget(block, area);
    app.hits.push(area, HitTarget::Pane(Pane::Queue));
    if inner.is_empty() {
        return;
    }

    if len == 0 {
        f.render_widget(
            Paragraph::new(vec![
                Line::styled("Nada en la cola", theme::dim()),
                Line::styled("Enter sobre una pista para reproducir", theme::dim()),
            ])
            .alignment(Alignment::Center)
            .wrap(ratatui::widgets::Wrap { trim: true }),
            Rect::new(
                inner.x,
                inner.y + inner.height / 3,
                inner.width,
                inner.height - inner.height / 3,
            ),
        );
        return;
    }

    let height = inner.height as usize;
    app.queue_page = height;
    app.queue_list.fit(len, height);
    let focused = app.focus == Pane::Queue;
    let current = app.queue.index();
    let played_until = app.queue.played_until();
    let drop = app
        .drag
        .filter(|d| d.pane == Pane::Queue && d.from != d.over)
        .map(|d| d.over);
    let w = inner.width as usize;
    let offset = app.queue_list.offset;
    for (row, i) in (offset..len.min(offset + height)).enumerate() {
        let Some(t) = app.queue.get(i) else {
            break;
        };
        let y = inner.y + row as u16;
        let rect = Rect::new(inner.x, y, inner.width, 1);
        let is_current = Some(i) == current;
        let played = played_until.is_some_and(|c| i < c || (i == c && current.is_none()));

        let marker = if is_current { "▶ " } else { "  " };
        let dur = fmt_opt(t.meta.duration);
        let text_w = w.saturating_sub(2 + dur.len() + 1);
        let title = t.display_title();
        let artist = t.display_artist();
        let full = format!("{title} · {artist}");
        let text = truncate(&full, text_w);
        let gap = w.saturating_sub(2 + unicode_width::UnicodeWidthStr::width(text.as_str()) + dur.len());

        let mut style = if is_current {
            theme::playing()
        } else if played {
            theme::dim()
        } else {
            theme::text()
        };
        if i == app.queue_list.selected && focused {
            style = theme::selected_focused();
        } else if i == app.queue_list.selected {
            style = style.patch(theme::selected());
        }
        if drop == Some(i) {
            style = theme::drop_target();
        }
        let line = Line::from(vec![
            Span::raw(marker),
            Span::raw(text),
            Span::raw(" ".repeat(gap)),
            Span::styled(dur, theme::dim()),
        ])
        .style(style);
        f.render_widget(line, rect);
        app.hits.push(rect, HitTarget::QueueRow(i));
    }
}
