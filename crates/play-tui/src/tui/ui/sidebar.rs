use play_plugin_host::PluginStatus;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::{pane_block, theme};
use crate::tui::app::App;
use crate::tui::hit::HitTarget;
use crate::tui::layout::Pane;
use crate::tui::view::ROOTS;
use crate::util::truncate;

/// Una entrada de la barra lateral.
struct Entry<'a> {
    label: &'a str,
    /// Atajo (vistas raíz) o indicador de estado (fuentes), con su estilo.
    badge: (String, Style),
    count: String,
}

pub fn render(app: &mut App, f: &mut Frame, area: Rect) {
    let block = pane_block(app, Pane::Sidebar, " Biblioteca ");
    let inner = block.inner(area);
    f.render_widget(block, area);
    app.hits.push(area, HitTarget::Pane(Pane::Sidebar));

    let mut y = inner.y;
    for (i, (label, _)) in ROOTS.iter().enumerate() {
        let count = if i == 0 && app.track_count > 0 {
            app.track_count.to_string()
        } else {
            String::new()
        };
        let entry = Entry {
            label,
            badge: (format!("{} ", i + 1), theme::dim()),
            count,
        };
        if !row(app, f, inner, &mut y, i, entry) {
            return;
        }
    }
    if app.sources.is_empty() {
        return;
    }
    // Cabecera de las fuentes, tras una línea en blanco.
    y += 1;
    if y >= inner.bottom() {
        return;
    }
    let title = truncate("Fuentes", inner.width as usize);
    f.render_widget(
        Line::styled(title, theme::title()),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 1;
    let sources = app.sources.clone();
    for (j, s) in sources.iter().enumerate() {
        let entry = Entry {
            label: &s.name,
            badge: status_badge(&s.status),
            count: String::new(),
        };
        if !row(app, f, inner, &mut y, ROOTS.len() + j, entry) {
            return;
        }
    }
    // Descargas, con las que están en marcha.
    let active = app.downloads.active();
    let entry = Entry {
        label: "Descargas",
        badge: if active > 0 {
            ("↓ ".into(), theme::info())
        } else {
            ("  ".into(), theme::dim())
        },
        count: if active > 0 {
            active.to_string()
        } else {
            String::new()
        },
    };
    let i = app.downloads_index();
    row(app, f, inner, &mut y, i, entry);
}

/// Indicador del estado de un plugin.
fn status_badge(status: &PluginStatus) -> (String, Style) {
    match status {
        PluginStatus::Ready(_) => ("● ".into(), theme::info()),
        PluginStatus::Starting | PluginStatus::Restarting { .. } => ("◌ ".into(), theme::warn()),
        PluginStatus::Failed(_) | PluginStatus::Stopped => ("✗ ".into(), theme::error()),
    }
}

/// Dibuja la fila `i` en `y` y avanza. Devuelve `false` si ya no caben más.
fn row(app: &mut App, f: &mut Frame, inner: Rect, y: &mut u16, i: usize, e: Entry) -> bool {
    if *y >= inner.bottom() {
        return false;
    }
    let rect = Rect::new(inner.x, *y, inner.width, 1);
    *y += 1;
    let focused = app.focus == Pane::Sidebar;
    let active = i == app.root;
    let marker = if active { "▸ " } else { "  " };
    let (badge, badge_style) = e.badge;
    let badge_w = badge.chars().count();
    let w = inner.width as usize;
    let name_w = w.saturating_sub(marker.len() + badge_w + e.count.len() + 1);
    let name = truncate(e.label, name_w);
    let gap = w.saturating_sub(2 + badge_w + name.chars().count() + e.count.len());

    let mut style = if active { theme::strong() } else { theme::text() };
    if i == app.sidebar.selected {
        style = if focused {
            theme::selected_focused()
        } else {
            theme::selected()
        };
    }
    let line = Line::from(vec![
        Span::raw(marker),
        Span::styled(badge, badge_style),
        Span::raw(name),
        Span::raw(" ".repeat(gap)),
        Span::styled(e.count, theme::dim()),
    ])
    .style(style);
    f.render_widget(line, rect);
    app.hits.push(rect, HitTarget::SidebarItem(i));
    true
}
