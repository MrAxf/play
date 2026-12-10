//! Visualizador: barras, espejo u onda, con el degradado del tema.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::symbols::Marker;
use ratatui::widgets::canvas::{Canvas, Line as CanvasLine};

use super::theme;
use crate::tui::app::App;
use crate::tui::hit::HitTarget;
use crate::tui::viz::VizMode;

const BAR_W: u16 = 2;
const BAR_GAP: u16 = 1;
/// Bloques inferiores de 1/8 a 8/8.
const BLOCKS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
const PEAK: &str = "▔";

pub fn render(app: &mut App, f: &mut Frame, area: Rect) {
    app.hits.push(area, HitTarget::Visualizer);
    // Un margen de una columna a cada lado.
    let area = Rect::new(area.x + 1, area.y, area.width.saturating_sub(2), area.height);
    let stride = BAR_W + BAR_GAP;
    app.viz.bands = match app.viz.mode {
        VizMode::Bars | VizMode::Mirror => usize::from((area.width + BAR_GAP) / stride),
        // La onda no usa bandas, pero sí tiene que llegar a alimentarse.
        VizMode::Wave => 1,
        VizMode::Off => 0,
    };
    if area.is_empty() {
        return;
    }
    let colors = theme::with(|t| t.visualizer.clone());
    match app.viz.mode {
        VizMode::Bars => bars(app, f.buffer_mut(), area, &colors),
        VizMode::Mirror => mirror(app, f.buffer_mut(), area, &colors),
        VizMode::Wave => wave(app, f, area, &colors),
        VizMode::Off => {}
    }
}

/// x de la primera barra, para centrar el conjunto.
fn first_x(area: Rect, n: usize) -> u16 {
    let used = (n as u16 * (BAR_W + BAR_GAP)).saturating_sub(BAR_GAP);
    area.x + area.width.saturating_sub(used) / 2
}

fn put(buf: &mut Buffer, x: u16, y: u16, sym: &str, color: Color) {
    for dx in 0..BAR_W {
        if let Some(cell) = buf.cell_mut((x + dx, y)) {
            cell.set_symbol(sym).set_style(Style::new().fg(color));
        }
    }
}

fn bars(app: &App, buf: &mut Buffer, area: Rect, colors: &[Color]) {
    let h = area.height as usize;
    let x0 = first_x(area, app.viz.levels.len());
    let row_colors: Vec<Color> = (0..h).map(|r| gradient(colors, ratio(r, h))).collect();
    for (b, (&level, peak)) in app.viz.levels.iter().zip(&app.viz.peaks).enumerate() {
        let x = x0 + b as u16 * (BAR_W + BAR_GAP);
        let eighths = (level * (h * 8) as f32).round() as usize;
        for (r, &color) in row_colors.iter().enumerate() {
            let fill = eighths.saturating_sub(r * 8).min(8);
            if fill > 0 {
                put(buf, x, area.bottom() - 1 - r as u16, BLOCKS[fill], color);
            }
        }
        // El pico, en la celda donde cae, si la barra no la ocupa.
        let pr = ((peak.level * h as f32) as usize).min(h - 1);
        if peak.level > 0.02 && eighths <= pr * 8 {
            put(buf, x, area.bottom() - 1 - pr as u16, PEAK, row_colors[pr]);
        }
    }
}

/// Barras que crecen desde una línea central hacia arriba y hacia abajo.
fn mirror(app: &App, buf: &mut Buffer, area: Rect, colors: &[Color]) {
    let up_h = (area.height as usize).div_ceil(2);
    let down_h = area.height as usize - up_h;
    let center = area.y + up_h as u16; // primera fila de la mitad de abajo
    let x0 = first_x(area, app.viz.levels.len());
    let row_colors: Vec<Color> = (0..up_h).map(|r| gradient(colors, ratio(r, up_h))).collect();
    for (b, &level) in app.viz.levels.iter().enumerate() {
        let x = x0 + b as u16 * (BAR_W + BAR_GAP);
        let eighths = (level * (up_h * 8) as f32).round() as usize;
        for (r, &color) in row_colors.iter().enumerate() {
            let fill = eighths.saturating_sub(r * 8).min(8);
            if fill > 0 {
                put(buf, x, center - 1 - r as u16, BLOCKS[fill], color);
            }
        }
        // Abajo, el reflejo con media resolución (solo hay bloques superiores de 1/2 y 1/8).
        let down = (level * (down_h * 2) as f32).round() as usize;
        for r in 0..down_h {
            let fill = down.saturating_sub(r * 2).min(2);
            let sym = match fill {
                2 => "█",
                1 => "▀",
                _ => continue,
            };
            let c = row_colors[r.min(up_h - 1)];
            put(buf, x, center + r as u16, sym, c);
        }
    }
}

fn wave(app: &App, f: &mut Frame, area: Rect, colors: &[Color]) {
    let samples = &app.viz.wave;
    let color = colors[colors.len() / 2];
    // Dos puntos braille por celda en horizontal.
    let points = (area.width as usize * 2).max(2);
    let canvas = Canvas::default()
        .marker(Marker::Braille)
        .x_bounds([0.0, (points - 1) as f64])
        .y_bounds([-1.0, 1.0])
        .paint(move |ctx| {
            if samples.len() < 2 {
                ctx.draw(&CanvasLine::new(0.0, 0.0, (points - 1) as f64, 0.0, color));
                return;
            }
            let at = |i: usize| -> f64 {
                let j = i * (samples.len() - 1) / (points - 1);
                // Algo de ganancia: la música rara vez llega a escala completa.
                (f64::from(samples[j]) * 1.6).clamp(-1.0, 1.0)
            };
            let mut prev = at(0);
            for i in 1..points {
                let y = at(i);
                ctx.draw(&CanvasLine::new((i - 1) as f64, prev, i as f64, y, color));
                prev = y;
            }
        });
    f.render_widget(canvas, area);
}

/// Posición relativa (0–1) de la fila `r` de `n`.
fn ratio(r: usize, n: usize) -> f32 {
    if n <= 1 { 0.0 } else { r as f32 / (n - 1) as f32 }
}

/// Color en la posición `t` (0–1) del degradado: interpolado si todos son RGB; si no, el más
/// cercano.
pub fn gradient(colors: &[Color], t: f32) -> Color {
    match colors {
        [] => Color::Reset,
        [c] => *c,
        _ => {
            let pos = t.clamp(0.0, 1.0) * (colors.len() - 1) as f32;
            let i = (pos.floor() as usize).min(colors.len() - 2);
            let frac = pos - i as f32;
            match (colors[i], colors[i + 1]) {
                (Color::Rgb(r0, g0, b0), Color::Rgb(r1, g1, b1)) => {
                    let mix =
                        |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * frac).round() as u8;
                    Color::Rgb(mix(r0, r1), mix(g0, g1), mix(b0, b1))
                }
                _ => colors[pos.round() as usize],
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn degradado() {
        let rgb = [Color::Rgb(0, 0, 0), Color::Rgb(100, 200, 50)];
        assert_eq!(gradient(&rgb, 0.0), Color::Rgb(0, 0, 0));
        assert_eq!(gradient(&rgb, 0.5), Color::Rgb(50, 100, 25));
        assert_eq!(gradient(&rgb, 1.0), Color::Rgb(100, 200, 50));
        assert_eq!(gradient(&rgb, 7.0), Color::Rgb(100, 200, 50));
        let named = [Color::Blue, Color::Green, Color::Red];
        assert_eq!(gradient(&named, 0.2), Color::Blue);
        assert_eq!(gradient(&named, 0.6), Color::Green);
        assert_eq!(gradient(&named, 1.0), Color::Red);
        assert_eq!(gradient(&[], 0.5), Color::Reset);
    }
}
