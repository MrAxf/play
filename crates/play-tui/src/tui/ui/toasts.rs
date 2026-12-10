//! Toasts apilados arriba a la derecha (el más reciente arriba).

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use unicode_width::UnicodeWidthChar;

use super::theme;
use crate::tui::app::App;
use crate::tui::hit::HitTarget;
use crate::tui::toast::Level;

const MAX_WIDTH: u16 = 52;
const MIN_WIDTH: u16 = 16;
/// Líneas de texto como máximo por toast.
const MAX_LINES: usize = 3;

pub fn render(app: &mut App, f: &mut Frame, area: Rect) {
    if app.toasts.is_empty() || area.width < MIN_WIDTH + 2 || area.height < 3 {
        return;
    }
    let max_w = MAX_WIDTH.min(area.width - 2);
    let mut y = area.y;
    let toasts: Vec<_> = app.toasts.iter().rev().cloned().collect();
    for t in toasts {
        let (icon, style) = match t.level {
            Level::Info => ("ℹ ", theme::info()),
            Level::Warn => ("⚠ ", theme::warn()),
            Level::Error => ("✖ ", theme::error()),
        };
        let text_w = unicode_width::UnicodeWidthStr::width(t.text.as_str()) as u16 + 2;
        let w = (text_w + 2).clamp(MIN_WIDTH, max_w);
        let mut lines = wrap(&t.text, (w - 4) as usize, MAX_LINES);
        if let Some(first) = lines.first_mut() {
            first.insert_str(0, icon);
        }
        for l in lines.iter_mut().skip(1) {
            l.insert_str(0, "  ");
        }
        let mut text: Vec<Line> = lines
            .into_iter()
            .map(|l| Line::from(Span::styled(l, theme::text())))
            .collect();
        if let Some(p) = t.progress {
            text.push(gauge(p, (w - 2) as usize));
        }
        let h = text.len() as u16 + 2;
        if y + h > area.bottom() {
            break;
        }
        let rect = Rect::new(area.right() - w - 1, y, w, h);
        f.render_widget(Clear, rect);
        let block = Block::new()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(style);
        f.render_widget(Paragraph::new(text).block(block), rect);
        app.hits.push(rect, HitTarget::Toast(t.id));
        y += h;
    }
}

/// «━━━━━━──── 60%».
fn gauge(p: f32, w: usize) -> Line<'static> {
    let pct = format!(" {:>3.0}%", p * 100.0);
    let bar = w.saturating_sub(pct.len() + 1);
    let filled = ((bar as f32) * p).round() as usize;
    Line::from(vec![
        Span::raw(" "),
        Span::styled("━".repeat(filled), theme::border_focused()),
        Span::styled("─".repeat(bar - filled), theme::dim()),
        Span::styled(pct, theme::dim()),
    ])
}

/// Reparte `text` en líneas de `width` columnas como mucho (por palabras; corta las que no
/// caben). Si sobran líneas, la última acaba en «…».
fn wrap(text: &str, width: usize, max_lines: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0;
    for word in text.split_whitespace() {
        let ww: usize = word.chars().map(|c| c.width().unwrap_or(0)).sum();
        if cur_w > 0 && cur_w + 1 + ww <= width {
            cur.push(' ');
            cur.push_str(word);
            cur_w += 1 + ww;
            continue;
        }
        if cur_w > 0 {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0;
        }
        for c in word.chars() {
            let cw = c.width().unwrap_or(0);
            if cur_w + cw > width {
                lines.push(std::mem::take(&mut cur));
                cur_w = 0;
            }
            cur.push(c);
            cur_w += cw;
        }
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        let last = lines.last_mut().expect("max_lines > 0");
        *last = crate::util::truncate(&format!("{last} …"), width);
        if !last.ends_with('…') {
            last.pop();
            last.push('…');
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::wrap;

    #[test]
    fn reparte_por_palabras() {
        assert_eq!(wrap("hola que tal", 8, 3), ["hola que", "tal"]);
        assert_eq!(wrap("abcdefghij", 4, 3), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("", 4, 3), [""]);
        let l = wrap("uno dos tres cuatro cinco seis", 8, 2);
        assert_eq!(l.len(), 2);
        assert!(l[1].ends_with('…'), "{l:?}");
    }
}
