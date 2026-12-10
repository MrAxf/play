//! Barra de reproducción: pista actual, progreso, controles y volumen.

use play_audio::{PlaybackStatus, VOLUME_MAX};
use play_core::Repeat;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders};

use super::theme;
use crate::tui::app::App;
use crate::tui::hit::HitTarget;
use crate::tui::layout::Mode;
use crate::util::{fmt_dur, fmt_opt, truncate};

/// Ancho de la barra de volumen (representa 0 – `VOLUME_MAX`).
const VOLUME_BAR: u16 = 10;

pub fn render(app: &mut App, f: &mut Frame, area: Rect, mode: Mode) {
    let block = Block::new().borders(Borders::TOP).border_style(theme::border());
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.height == 0 {
        return;
    }
    let row = |i: u16| Rect::new(inner.x, inner.y + i, inner.width, 1);

    if mode == Mode::Narrow || inner.height < 3 {
        title_line(app, f, row(0), false);
        if inner.height >= 2 {
            let r = row(1);
            let used = controls(app, f, r);
            let pct = format!(" {:>3.0}%", app.player.volume * 100.0);
            let pct_w = pct.len() as u16;
            let rest = Rect::new(r.x + used, r.y, r.width.saturating_sub(used + pct_w), 1);
            progress(app, f, rest);
            let pr = Rect::new(rest.right(), r.y, pct_w.min(r.right() - rest.right()), 1);
            f.render_widget(Span::styled(pct, theme::dim()), pr);
            app.hits.push(pr, HitTarget::Volume);
        }
        return;
    }

    title_line(app, f, row(0), true);
    progress(app, f, row(1));
    let r = row(2);
    let used = controls(app, f, r);
    let vol_w = 4 + VOLUME_BAR + 5;
    if r.width >= used + vol_w {
        volume(app, f, Rect::new(r.right() - vol_w, r.y, vol_w, 1));
    }
}

/// «▶ Título — Artista · Álbum».
fn title_line(app: &App, f: &mut Frame, area: Rect, with_album: bool) {
    let loading = app.loading();
    let icon = match app.player.status {
        _ if loading => "◌ ",
        PlaybackStatus::Playing => "▶ ",
        PlaybackStatus::Paused => "❚❚ ",
        PlaybackStatus::Stopped => "■ ",
    };
    let line = match app.current_track() {
        Some(t) => {
            let w = area.width as usize;
            let title = t.display_title();
            let mut rest = format!(" — {}", t.display_artist());
            if loading {
                rest += " · cargando…";
            } else if app.player.streaming && app.player.status != PlaybackStatus::Stopped {
                rest += " · streaming";
            }
            if with_album {
                rest += &format!(" · {}", t.display_album());
            }
            let title = truncate(&title, w.saturating_sub(icon.chars().count()));
            let used = icon.chars().count() + unicode_width::UnicodeWidthStr::width(title.as_str());
            Line::from(vec![
                Span::styled(icon, theme::playing()),
                Span::styled(title, theme::strong()),
                Span::styled(truncate(&rest, w.saturating_sub(used)), theme::dim()),
            ])
        }
        None => Line::from(vec![
            Span::styled(icon, theme::dim()),
            Span::styled(
                truncate(
                    "Nada sonando — Enter sobre una pista para reproducirla",
                    (area.width as usize).saturating_sub(2),
                ),
                theme::dim(),
            ),
        ]),
    };
    f.render_widget(line, area);
}

/// Botones ◀◀ ▶ ▶▶ ⤮ ↻. Devuelve el ancho ocupado.
fn controls(app: &mut App, f: &mut Frame, area: Rect) -> u16 {
    let play = if app.player.status == PlaybackStatus::Playing {
        "❚❚"
    } else {
        "▶ "
    };
    let shuffle = if app.queue.shuffle() {
        theme::active()
    } else {
        theme::dim()
    };
    let (repeat, repeat_style) = match app.queue.repeat() {
        Repeat::Off => ("↻ ", theme::dim()),
        Repeat::All => ("↻ ", theme::active()),
        Repeat::One => ("↻1", theme::active()),
    };
    let buttons = [
        ("◀◀", HitTarget::Prev, theme::strong()),
        (play, HitTarget::PlayPause, theme::strong()),
        ("▶▶", HitTarget::Next, theme::strong()),
        ("⤮ ", HitTarget::Shuffle, shuffle),
        (repeat, HitTarget::Repeat, repeat_style),
    ];
    let mut x = area.x;
    for (label, target, style) in buttons {
        if x + 3 > area.right() {
            break;
        }
        let r = Rect::new(x, area.y, 2, 1);
        f.render_widget(Span::styled(label, style), r);
        app.hits.push(r, target);
        x += 3;
    }
    x - area.x
}

/// «01:23 ━━━━━●────── 04:56».
fn progress(app: &mut App, f: &mut Frame, area: Rect) {
    let pos = app.shown_position();
    let dur = app.player.duration;
    let left = format!("{} ", fmt_dur(pos));
    let right = format!(" {}", fmt_opt(dur));
    let [l, bar, r] = Layout::horizontal([
        Constraint::Length(left.len() as u16),
        Constraint::Fill(1),
        Constraint::Length(right.len() as u16),
    ])
    .areas(area);
    f.render_widget(Span::styled(left, theme::dim()), l);
    f.render_widget(Span::styled(right, theme::dim()), r);
    if bar.width == 0 {
        return;
    }

    let w = bar.width as usize;
    let active = app.player.status != PlaybackStatus::Stopped || app.seek_drag.is_some();
    let line = match dur {
        Some(d) if active && !d.is_zero() => {
            let ratio = (pos.as_secs_f64() / d.as_secs_f64()).clamp(0.0, 1.0);
            let knob = ((w - 1) as f64 * ratio).round() as usize;
            Line::from(vec![
                Span::styled("━".repeat(knob), theme::border_focused()),
                Span::styled("●", theme::border_focused()),
                Span::styled("─".repeat(w - 1 - knob), theme::dim()),
            ])
        }
        _ => Line::styled("─".repeat(w), theme::dim()),
    };
    f.render_widget(line, bar);
    app.hits.push(bar, HitTarget::Progress);
}

/// «vol ██████░░░░ 100%».
fn volume(app: &mut App, f: &mut Frame, area: Rect) {
    let v = app.player.volume;
    let filled = ((v / VOLUME_MAX) * f32::from(VOLUME_BAR)).round() as usize;
    let filled = filled.min(VOLUME_BAR as usize);
    let line = Line::from(vec![
        Span::styled("vol ", theme::dim()),
        Span::styled("█".repeat(filled), theme::border_focused()),
        Span::styled("░".repeat(VOLUME_BAR as usize - filled), theme::dim()),
        Span::styled(format!(" {:>3.0}%", v * 100.0), theme::dim()),
    ]);
    f.render_widget(line, area);
    let bar = Rect::new(area.x + 4, area.y, VOLUME_BAR, 1);
    app.hits.push(area, HitTarget::Volume);
    // Sobre la barra, el clic fija el volumen según la posición.
    app.hits.push(bar, HitTarget::VolumeBar);
}
