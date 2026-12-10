//! Overlay de ayuda (`?`): los atajos del keymap activo, en dos columnas si caben.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use unicode_width::UnicodeWidthStr;

use super::{backdrop, centered, overlay_block, theme};
use crate::tui::app::{App, Overlay};
use crate::tui::hit::HitTarget;
use crate::tui::keymap::KeyGroup;
use crate::util::pad;

const KEY_W: usize = 18;
const GAP: u16 = 3;

fn group_lines(g: &KeyGroup, desc_w: usize) -> Vec<Line<'static>> {
    let mut lines = vec![Line::styled(g.title, theme::title_focused())];
    for (key, desc) in &g.keys {
        lines.push(Line::from(vec![
            Span::styled(format!("  {}", pad(key, KEY_W - 2)), theme::strong()),
            Span::styled(crate::util::truncate(desc, desc_w), theme::text()),
        ]));
    }
    lines
}

/// Junta grupos con una línea en blanco entre ellos.
fn join(groups: &[&KeyGroup], desc_w: usize) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    for (i, g) in groups.iter().enumerate() {
        if i > 0 {
            out.push(Line::default());
        }
        out.extend(group_lines(g, desc_w));
    }
    out
}

pub fn render(app: &mut App, f: &mut Frame, area: Rect) {
    backdrop(app, area);
    let help = app.keymap.help();
    let desc_max = help
        .iter()
        .flat_map(|g| g.keys.iter().map(|(_, d)| d.width()))
        .max()
        .unwrap_or(0);
    let col_w = (KEY_W + desc_max) as u16;
    let avail_w = area.width.saturating_sub(4);
    let two = avail_w >= 2 * col_w + GAP + 2;

    let groups: Vec<&KeyGroup> = help.iter().collect();
    let (columns, box_w) = if two {
        // Se reparten los grupos para que las columnas queden parejas.
        let total: usize = groups.iter().map(|g| g.keys.len() + 2).sum();
        let mut split = groups.len();
        let mut acc = 0;
        for (i, g) in groups.iter().enumerate() {
            acc += g.keys.len() + 2;
            if acc * 2 >= total {
                split = i + 1;
                break;
            }
        }
        (
            vec![join(&groups[..split], desc_max), join(&groups[split..], desc_max)],
            2 * col_w + GAP + 2,
        )
    } else {
        let w = avail_w.min(col_w + 2);
        let desc_w = (w as usize).saturating_sub(KEY_W + 2);
        (vec![join(&groups, desc_w)], w)
    };
    let content_h = columns.iter().map(Vec::len).max().unwrap_or(0) as u16;
    let rect = centered(area, box_w, (content_h + 2).min(area.height.saturating_sub(2)));
    if rect.width < 10 || rect.height < 3 {
        return;
    }
    let visible = rect.height - 2;
    let max_scroll = content_h.saturating_sub(visible) as usize;
    let scroll = match &mut app.overlay {
        Some(Overlay::Help { scroll }) => {
            *scroll = (*scroll).min(max_scroll);
            *scroll as u16
        }
        _ => 0,
    };

    f.render_widget(Clear, rect);
    let mut block = overlay_block("Ayuda");
    let hint = if max_scroll > 0 {
        " j/k desplazar · Esc cerrar "
    } else {
        " Esc cerrar "
    };
    block = block.title_bottom(Line::styled(hint, theme::dim()).right_aligned());
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    let mut x = inner.x;
    for col in columns {
        let w = if two { col_w } else { inner.width };
        let r = Rect::new(x, inner.y, w.min(inner.right().saturating_sub(x)), inner.height);
        f.render_widget(Paragraph::new(col).scroll((scroll, 0)), r);
        x += col_w + GAP;
    }
    app.hits.push(rect, HitTarget::Overlay);
}
