//! Panel principal: la vista de la biblioteca como tabla con cabecera.

use play_plugin_host::PluginStatus;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{pane_block, theme};
use crate::tui::app::{App, JobState, state_text};
use crate::tui::hit::{Column, HitTarget};
use crate::tui::layout::Pane;
use crate::tui::view::{Content, View};
use crate::util::{fmt_dur, fmt_opt, truncate};

/// Columna de la tabla.
struct Col {
    title: &'static str,
    width: Constraint,
    right: bool,
    /// Columna ordenable (solo en listas de pistas).
    sort: Option<Column>,
}

const fn col(title: &'static str, width: Constraint, right: bool, sort: Option<Column>) -> Col {
    Col {
        title,
        width,
        right,
        sort,
    }
}

/// Columnas según el contenido y el ancho disponible.
fn columns(content: &Content, view: &View, width: u16) -> Vec<Col> {
    use Constraint::{Fill, Length};
    match content {
        Content::Tracks(_) => {
            let mut v = vec![
                col("Nº", Length(4), true, Some(Column::No)),
                col("Título", Fill(3), false, Some(Column::Title)),
            ];
            if width >= 50 {
                v.push(col("Artista", Fill(2), false, Some(Column::Artist)));
            }
            if width >= 80 {
                v.push(col("Álbum", Fill(2), false, Some(Column::Album)));
            }
            if width >= 95 {
                v.push(col("Año", Length(4), true, Some(Column::Year)));
            }
            v.push(col("Dur.", Length(7), true, Some(Column::Duration)));
            v
        }
        Content::Artists(_) => vec![
            col("Artista", Fill(1), false, None),
            col("Álbumes", Length(7), true, None),
            col("Pistas", Length(6), true, None),
        ],
        Content::Albums(_) => {
            let mut v = vec![col("Álbum", Fill(3), false, None)];
            if *view == View::Albums && width >= 60 {
                v.push(col("Artista", Fill(2), false, None));
            }
            v.push(col("Año", Length(4), true, None));
            v.push(col("Pistas", Length(6), true, None));
            if width >= 50 {
                v.push(col("Duración", Length(8), true, None));
            }
            v
        }
        Content::Genres(_) => vec![
            col("Género", Fill(1), false, None),
            col("Pistas", Length(6), true, None),
        ],
        Content::Years(_) => vec![
            col("Año", Fill(1), false, None),
            col("Pistas", Length(6), true, None),
        ],
        Content::Playlists(_) => {
            let mut v = vec![
                col("Playlist", Fill(1), false, None),
                col("Pistas", Length(6), true, None),
            ];
            if width >= 40 {
                v.push(col("Duración", Length(8), true, None));
            }
            v
        }
        Content::Collections(_) => {
            let mut v = vec![col("Colección", Fill(3), false, None)];
            if width >= 50 {
                v.push(col("Autor", Fill(1), false, None));
            }
            v
        }
        Content::Downloads(_) => {
            let mut v = vec![col("Descarga", Fill(3), false, None)];
            if width >= 70 {
                v.push(col("Fuente", Length(10), false, None));
            }
            v.push(col("Estado", Fill(2), false, None));
            v
        }
    }
}

fn opt<T: ToString>(v: Option<T>) -> String {
    v.map(|v| v.to_string()).unwrap_or_default()
}

/// Texto de la celda `c` (título de columna) de la fila `i`.
fn cell(app: &App, i: usize, c: &Col) -> String {
    match &app.content {
        Content::Tracks(v) => {
            let t = &v[i];
            match c.sort {
                Some(Column::No) => {
                    if app.current_track().is_some_and(|cur| cur.id == t.id) {
                        "▶".into()
                    } else {
                        match (t.meta.disc_no, t.meta.track_no) {
                            (Some(d), Some(n)) if d > 1 => format!("{d}.{n:02}"),
                            (_, Some(n)) => n.to_string(),
                            _ => String::new(),
                        }
                    }
                }
                Some(Column::Title) => t.display_title(),
                Some(Column::Artist) => t.display_artist().into(),
                Some(Column::Album) => t.display_album().into(),
                Some(Column::Year) => opt(t.meta.year),
                _ => fmt_opt(t.meta.duration),
            }
        }
        Content::Artists(v) => {
            let a = &v[i];
            match c.title {
                "Artista" => a
                    .name
                    .as_deref()
                    .unwrap_or(play_core::model::UNKNOWN_ARTIST)
                    .into(),
                "Álbumes" => a.albums.to_string(),
                _ => a.tracks.to_string(),
            }
        }
        Content::Albums(v) => {
            let a = &v[i];
            match c.title {
                "Álbum" => a
                    .title
                    .as_deref()
                    .unwrap_or(play_core::model::UNKNOWN_ALBUM)
                    .into(),
                "Artista" => a
                    .artist
                    .as_deref()
                    .unwrap_or(play_core::model::UNKNOWN_ARTIST)
                    .into(),
                "Año" => opt(a.year),
                "Pistas" => a.tracks.to_string(),
                _ => fmt_dur(a.duration),
            }
        }
        Content::Genres(v) => match c.title {
            "Género" => v[i].value.clone().unwrap_or_else(|| "Sin género".into()),
            _ => v[i].tracks.to_string(),
        },
        Content::Years(v) => match c.title {
            "Año" => v[i].value.map_or_else(|| "Sin año".into(), |y| y.to_string()),
            _ => v[i].tracks.to_string(),
        },
        Content::Playlists(v) => match c.title {
            "Playlist" => v[i].name.clone(),
            "Pistas" => v[i].tracks.to_string(),
            _ => fmt_dur(v[i].duration),
        },
        Content::Collections(v) => match c.title {
            "Colección" => v[i].title.clone(),
            _ => v[i].artist.clone().unwrap_or_default(),
        },
        Content::Downloads(ids) => {
            let Some(j) = app.downloads.get(ids[i]) else {
                return String::new();
            };
            match c.title {
                "Descarga" => j.title.clone(),
                "Fuente" => j.plugin.clone(),
                _ => state_text(&j.state),
            }
        }
    }
}

/// Estilo de la celda de estado de una descarga.
fn download_style(app: &App, i: usize) -> Option<Style> {
    let Content::Downloads(ids) = &app.content else {
        return None;
    };
    Some(match app.downloads.get(*ids.get(i)?)?.state {
        JobState::Failed(_) => theme::error(),
        JobState::Done(_) => theme::info(),
        JobState::Running { .. } => theme::playing(),
        JobState::Queued | JobState::Cancelled => theme::dim(),
    })
}

/// «Artistas › Queen › A Night at the Opera», recortado por la izquierda si no cabe.
fn breadcrumb(app: &App, width: usize) -> String {
    let parts: Vec<String> = app.nav.iter().map(|e| e.view.title()).collect();
    let full = parts.join(" › ");
    if full.chars().count() <= width {
        return full;
    }
    let last = parts.last().cloned().unwrap_or_default();
    format!("… › {}", truncate(&last, width.saturating_sub(4)))
}

fn line_in(text: String, width: u16, right: bool, style: Style) -> Line<'static> {
    let text = truncate(&text, width as usize);
    let line = Line::styled(text, style);
    if right {
        line.alignment(Alignment::Right)
    } else {
        line
    }
}

pub fn render(app: &mut App, f: &mut Frame, area: Rect) {
    let title_w = area.width.saturating_sub(16) as usize;
    let title = format!(" {} ", breadcrumb(app, title_w.saturating_sub(2)));
    let block = pane_block(app, Pane::Main, title)
        .title_top(Line::styled(format!(" {} ", app.content.summary()), theme::dim()).right_aligned());
    let inner = block.inner(area);
    f.render_widget(block, area);
    app.hits.push(area, HitTarget::Pane(Pane::Main));
    if inner.height < 2 || inner.width < 4 {
        return;
    }

    if app.content.is_empty() {
        empty_message(app, f, inner);
        return;
    }

    let cols = columns(&app.content, app.view(), inner.width);
    let widths = Layout::horizontal(cols.iter().map(|c| c.width))
        .spacing(1)
        .split(Rect::new(inner.x, inner.y, inner.width, 1));

    // Cabecera.
    for (c, r) in cols.iter().zip(widths.iter()) {
        let mut title = c.title.to_string();
        if let (Some(s), Some((sorted, asc))) = (c.sort, app.sort)
            && s == sorted
        {
            title = if c.right {
                format!("{} {title}", if asc { "▲" } else { "▼" })
            } else {
                format!("{title} {}", if asc { "▲" } else { "▼" })
            };
        }
        f.render_widget(line_in(title, r.width, c.right, theme::header()), *r);
        if let Some(s) = c.sort {
            app.hits.push(*r, HitTarget::Header(s));
        }
    }

    // Filas visibles.
    let height = (inner.height - 1) as usize;
    app.page = height;
    let len = app.content.len();
    app.list.fit(len, height);
    let focused = app.focus == Pane::Main;
    let playing_id = app.current_track().map(|t| t.id);
    let drop = app
        .drag
        .filter(|d| d.pane == Pane::Main && d.from != d.over)
        .map(|d| d.over);
    for (row, i) in (app.list.offset..len.min(app.list.offset + height)).enumerate() {
        let y = inner.y + 1 + row as u16;
        let row_rect = Rect::new(inner.x, y, inner.width, 1);
        let is_playing = matches!(&app.content, Content::Tracks(v) if Some(v[i].id) == playing_id);
        let style = if i == app.list.selected {
            if focused {
                theme::selected_focused()
            } else {
                theme::selected()
            }
        } else if is_playing {
            theme::playing()
        } else {
            theme::text()
        };
        let style = if drop == Some(i) {
            theme::drop_target()
        } else {
            style
        };
        f.buffer_mut().set_style(row_rect, style);
        for (c, r) in cols.iter().zip(widths.iter()) {
            let mut cell_style = Style::new();
            if c.sort == Some(Column::No) && is_playing {
                cell_style = theme::playing();
            } else if c.right && c.sort != Some(Column::No) && i != app.list.selected {
                cell_style = theme::dim();
            } else if c.title == "Estado"
                && i != app.list.selected
                && let Some(st) = download_style(app, i)
            {
                cell_style = st;
            }
            let rect = Rect::new(r.x, y, r.width, 1);
            f.render_widget(
                line_in(cell(app, i, c), r.width, c.right, style.patch(cell_style)),
                rect,
            );
        }
        app.hits.push(row_rect, HitTarget::Row(i));
    }
}

fn empty_message(app: &App, f: &mut Frame, area: Rect) {
    let lines: Vec<Line> = if *app.view() == View::Downloads {
        vec![
            Line::styled("No hay descargas.", theme::strong()),
            Line::from(""),
            Line::from(vec![
                Span::raw("Pulsa "),
                Span::styled("d", theme::strong()),
                Span::raw(" sobre una pista de una fuente para descargarla, o "),
                Span::styled("D", theme::strong()),
                Span::raw(" para descargar toda la lista."),
            ]),
            Line::styled(app.downloads.config.dir.display().to_string(), theme::dim()),
        ]
    } else if let Some(plugin) = app.view().plugin() {
        source_message(app, plugin)
    } else if app.track_count == 0 {
        if app.scan.is_some() {
            vec![Line::from("Escaneando la biblioteca…")]
        } else {
            vec![
                Line::styled("La biblioteca está vacía.", theme::strong()),
                Line::from(""),
                Line::from("Añade tus carpetas de música a music_dirs en"),
                Line::styled(app.config_path.clone(), theme::info()),
                Line::from(vec![
                    Span::raw("y pulsa "),
                    Span::styled("R", theme::strong()),
                    Span::raw(" para escanearlas."),
                ]),
            ]
        }
    } else {
        match app.view() {
            View::Playlists => vec![
                Line::styled("No hay playlists.", theme::strong()),
                Line::from(""),
                Line::from(vec![
                    Span::raw("Crea una con "),
                    Span::styled(":playlist-new <nombre>", theme::info()),
                ]),
                Line::from(vec![
                    Span::raw("o pulsa "),
                    Span::styled("o", theme::strong()),
                    Span::raw(" sobre una pista o un álbum para añadirlo."),
                ]),
            ],
            View::PlaylistTracks(..) => vec![
                Line::styled("Playlist vacía", theme::dim()),
                Line::from(vec![
                    Span::raw("Pulsa "),
                    Span::styled("o", theme::strong()),
                    Span::raw(" sobre una pista para añadirla."),
                ]),
            ],
            _ => vec![Line::styled("Sin resultados", theme::dim())],
        }
    };
    let h = (lines.len() as u16).min(area.height);
    if h == 0 {
        return;
    }
    let y = area.y + (area.height - h) / 3;
    f.render_widget(
        Paragraph::new(lines)
            .alignment(Alignment::Center)
            .wrap(ratatui::widgets::Wrap { trim: true }),
        Rect::new(area.x, y, area.width, area.bottom() - y),
    );
}

/// Indicaciones en una fuente de plugin vacía.
fn source_message(app: &App, plugin: &str) -> Vec<Line<'static>> {
    let status = app.sources.iter().find(|s| s.name == plugin).map(|s| &s.status);
    match status {
        Some(PluginStatus::Ready(_)) => {
            let mut lines = Vec::new();
            if matches!(app.view(), View::PluginResults { .. }) {
                lines.push(Line::styled("Sin resultados", theme::dim()));
                lines.push(Line::from(""));
            }
            lines.push(Line::from(vec![
                Span::raw("Pulsa "),
                Span::styled("/", theme::strong()),
                Span::raw(format!(" para buscar en {plugin}")),
            ]));
            lines.push(Line::styled(
                "(la búsqueda se lanza al pulsar Enter)",
                theme::dim(),
            ));
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled("playlist:", theme::info()),
                Span::raw(" delante busca playlists; también puedes pegar una URL."),
            ]));
            lines
        }
        Some(PluginStatus::Starting | PluginStatus::Restarting { .. }) => {
            vec![Line::styled(format!("{plugin} está arrancando…"), theme::dim())]
        }
        Some(other) => vec![
            Line::styled(format!("{plugin} no está disponible"), theme::error()),
            Line::from(other.describe()),
            Line::from(""),
            Line::from(vec![
                Span::raw("Prueba con "),
                Span::styled(format!(":plugin-restart {plugin}"), theme::info()),
            ]),
        ],
        None => vec![Line::styled(
            format!("No hay ningún plugin «{plugin}»"),
            theme::error(),
        )],
    }
}
