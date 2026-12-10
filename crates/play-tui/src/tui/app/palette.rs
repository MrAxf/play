//! Paleta de comandos (`:`): filtro difuso de comandos y autocompletado de sus argumentos.

use std::time::Duration;

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use play_audio::{PlaybackStatus, VOLUME_MAX};
use play_core::Repeat;
use ratatui::crossterm::event::{KeyCode, KeyEvent};

use super::{Action, App, NavOp, Overlay};
use crate::tui::input::LineInput;
use crate::tui::layout::Pane;
use crate::tui::view::{ROOTS, View};
use crate::tui::viz::VizMode;

type RunFn = fn(&mut App, &str) -> Result<Vec<Action>, String>;

pub struct CommandDef {
    pub name: &'static str,
    /// Pista de los argumentos («<nombre>»); vacía si no tiene.
    pub args: &'static str,
    pub desc: &'static str,
    /// Si hay que escribir un argumento (si no, Enter lo ejecuta directamente).
    pub needs_arg: bool,
    complete: fn(&App) -> Vec<String>,
    run: RunFn,
}

fn none(_: &App) -> Vec<String> {
    vec![]
}

/// Nombres de las vistas raíz que acepta `view` (en el orden de [`ROOTS`]).
const VIEW_NAMES: [(&str, &str); 6] = [
    ("songs", "canciones"),
    ("artists", "artistas"),
    ("albums", "álbumes"),
    ("genres", "géneros"),
    ("years", "años"),
    ("playlists", "listas"),
];

pub const COMMANDS: &[CommandDef] = &[
    CommandDef {
        name: "play",
        args: "",
        desc: "reproducir o continuar",
        needs_arg: false,
        complete: none,
        run: |app, _| {
            Ok(match app.player.status {
                PlaybackStatus::Playing => vec![],
                PlaybackStatus::Paused => vec![Action::TogglePause],
                PlaybackStatus::Stopped => app.toggle_pause(),
            })
        },
    },
    CommandDef {
        name: "pause",
        args: "",
        desc: "pausar",
        needs_arg: false,
        complete: none,
        run: |app, _| {
            Ok(if app.player.status == PlaybackStatus::Playing {
                vec![Action::TogglePause]
            } else {
                vec![]
            })
        },
    },
    CommandDef {
        name: "next",
        args: "",
        desc: "pista siguiente",
        needs_arg: false,
        complete: none,
        run: |app, _| Ok(app.next()),
    },
    CommandDef {
        name: "prev",
        args: "",
        desc: "pista anterior",
        needs_arg: false,
        complete: none,
        run: |app, _| Ok(app.prev()),
    },
    CommandDef {
        name: "seek",
        args: "<m:ss | +s | -s>",
        desc: "saltar a una posición o avanzar/retroceder",
        needs_arg: true,
        complete: none,
        run: run_seek,
    },
    CommandDef {
        name: "volume",
        args: "<0-150>",
        desc: "fijar el volumen (%)",
        needs_arg: true,
        complete: none,
        run: |app, arg| {
            let max = (VOLUME_MAX * 100.0).round() as u32;
            let v: f32 = arg
                .trim_end_matches('%')
                .parse()
                .map_err(|_| format!("volumen no válido: «{arg}» (0–{max})"))?;
            if !(0.0..=max as f32).contains(&v) {
                return Err(format!("el volumen va de 0 a {max}"));
            }
            Ok(app.set_volume(v / 100.0))
        },
    },
    CommandDef {
        name: "device",
        args: "<salida>",
        desc: "cambiar la salida de audio",
        needs_arg: true,
        complete: device_names,
        run: run_device,
    },
    CommandDef {
        name: "devices",
        args: "",
        desc: "ver las salidas de audio y elegir una",
        needs_arg: false,
        complete: none,
        run: |_, _| Ok(vec![Action::ListDevices { show: true }]),
    },
    CommandDef {
        name: "search",
        args: "<consulta>",
        desc: "buscar en la biblioteca",
        needs_arg: true,
        complete: none,
        run: |app, arg| {
            let op = if matches!(app.view(), View::Results(_)) {
                NavOp::ReplaceTop
            } else {
                NavOp::Push
            };
            app.search = None;
            app.focus = Pane::Main;
            Ok(vec![Action::Load {
                view: View::Results(arg.to_owned()),
                op,
            }])
        },
    },
    CommandDef {
        name: "view",
        args: "<vista>",
        desc: "abrir canciones, artistas, álbumes, géneros, años o playlists",
        needs_arg: true,
        complete: |_| VIEW_NAMES.iter().map(|(n, _)| n.to_string()).collect(),
        run: |app, arg| {
            let a = arg.to_lowercase();
            let i = VIEW_NAMES
                .iter()
                .position(|(en, es)| *en == a || *es == a)
                .or_else(|| ROOTS.iter().position(|(label, _)| label.to_lowercase() == a))
                .ok_or_else(|| format!("no existe la vista «{arg}»"))?;
            app.sidebar.select(i, app.sidebar_len());
            app.focus = Pane::Main;
            Ok(app.open_root(i))
        },
    },
    CommandDef {
        name: "rescan",
        args: "",
        desc: "reescanear las carpetas de música",
        needs_arg: false,
        complete: none,
        run: |_, _| Ok(vec![Action::Rescan]),
    },
    CommandDef {
        name: "theme",
        args: "<nombre>",
        desc: "cambiar el tema de colores",
        needs_arg: true,
        complete: |app| app.themes.names().map(str::to_owned).collect(),
        run: |app, arg| {
            app.set_theme(arg)?;
            Ok(vec![Action::SaveSettings])
        },
    },
    CommandDef {
        name: "viz",
        args: "<modo>",
        desc: "modo del visualizador",
        needs_arg: true,
        complete: |_| VizMode::ALL.iter().map(|m| m.name().to_owned()).collect(),
        run: |app, arg| {
            let mode = VizMode::parse(arg).ok_or_else(|| format!("modo no válido: «{arg}»"))?;
            Ok(app.set_viz_mode(mode))
        },
    },
    CommandDef {
        name: "covers",
        args: "<on | off>",
        desc: "mostrar u ocultar la carátula",
        needs_arg: true,
        complete: |_| vec!["on".into(), "off".into()],
        run: |app, arg| {
            app.covers = match arg.to_lowercase().as_str() {
                "on" | "sí" | "si" => true,
                "off" | "no" => false,
                _ => return Err(format!("«{arg}»: usa on u off")),
            };
            let mut actions = app.cover_actions();
            actions.push(Action::SaveSettings);
            Ok(actions)
        },
    },
    CommandDef {
        name: "shuffle",
        args: "[on | off]",
        desc: "orden aleatorio de la cola (sin argumento, alterna)",
        needs_arg: false,
        complete: |_| vec!["on".into(), "off".into()],
        run: |app, arg| {
            let on = match arg.to_lowercase().as_str() {
                "" => !app.queue.shuffle(),
                "on" | "sí" | "si" => true,
                "off" | "no" => false,
                _ => return Err(format!("«{arg}»: usa on u off")),
            };
            Ok(app.set_shuffle(on))
        },
    },
    CommandDef {
        name: "repeat",
        args: "[off | all | one]",
        desc: "repetir: nada, toda la cola o una pista (sin argumento, cambia)",
        needs_arg: false,
        complete: |_| vec!["off".into(), "all".into(), "one".into()],
        run: |app, arg| {
            let r = if arg.is_empty() {
                app.queue.repeat().cycle()
            } else {
                arg.parse::<Repeat>()?
            };
            Ok(app.set_repeat(r))
        },
    },
    CommandDef {
        name: "queue-clear",
        args: "",
        desc: "vaciar la cola (la pista actual sigue sonando)",
        needs_arg: false,
        complete: none,
        run: |app, _| {
            app.queue.clear();
            app.queue_list.select(0, 0);
            app.info("Cola vaciada");
            Ok(vec![Action::SaveQueue])
        },
    },
    CommandDef {
        name: "queue-save",
        args: "<playlist>",
        desc: "guardar la cola en una playlist (nueva o existente)",
        needs_arg: true,
        complete: playlist_names,
        run: |app, arg| {
            if app.queue.is_empty() {
                return Err("la cola está vacía".into());
            }
            Ok(vec![Action::PlaylistAdd {
                name: arg.to_owned(),
                tracks: app.queue.iter().map(|t| t.id).collect(),
            }])
        },
    },
    CommandDef {
        name: "playlist-new",
        args: "<nombre>",
        desc: "crear una playlist vacía",
        needs_arg: true,
        complete: none,
        run: |_, arg| Ok(vec![Action::PlaylistCreate(arg.to_owned())]),
    },
    CommandDef {
        name: "playlist-add",
        args: "<playlist>",
        desc: "añadir la selección a una playlist (se crea si no existe)",
        needs_arg: true,
        complete: playlist_names,
        run: |app, arg| app.add_selection_to_playlist(arg),
    },
    CommandDef {
        name: "playlist-rename",
        args: "<nombre nuevo>",
        desc: "renombrar la playlist abierta o seleccionada",
        needs_arg: true,
        complete: none,
        run: |app, arg| {
            let (id, _) = app.selected_playlist().ok_or(NO_PLAYLIST)?;
            Ok(vec![Action::PlaylistRename {
                id,
                name: arg.to_owned(),
            }])
        },
    },
    CommandDef {
        name: "playlist-delete",
        args: "",
        desc: "borrar la playlist abierta o seleccionada",
        needs_arg: false,
        complete: none,
        run: |app, _| {
            let (id, name) = app.selected_playlist().ok_or(NO_PLAYLIST)?;
            app.confirm(
                format!("¿Borrar la playlist «{name}»?"),
                Action::PlaylistDelete(id),
            );
            Ok(vec![])
        },
    },
    CommandDef {
        name: "playlist-import",
        args: "<fichero.m3u8>",
        desc: "importar una playlist M3U/M3U8",
        needs_arg: true,
        complete: none,
        run: |_, arg| Ok(vec![Action::PlaylistImport(unquote(arg).into())]),
    },
    CommandDef {
        name: "playlist-export",
        args: "[fichero]",
        desc: "exportar la playlist abierta o seleccionada a M3U8",
        needs_arg: false,
        complete: none,
        run: |app, arg| {
            let (id, _) = app.selected_playlist().ok_or(NO_PLAYLIST)?;
            let dest = (!arg.is_empty()).then(|| unquote(arg).into());
            Ok(vec![Action::PlaylistExport { id, dest }])
        },
    },
    CommandDef {
        name: "plugins",
        args: "",
        desc: "estado de los plugins (y abrir la primera fuente)",
        needs_arg: false,
        complete: none,
        run: |app, _| {
            let summary = app.sources_summary();
            app.info(summary);
            if app.sources.is_empty() {
                return Ok(vec![]);
            }
            let i = ROOTS.len();
            app.sidebar.select(i, app.sidebar_len());
            app.focus = Pane::Main;
            Ok(app.open_root(i))
        },
    },
    CommandDef {
        name: "plugin-search",
        args: "<plugin> <consulta>",
        desc: "buscar en un plugin",
        needs_arg: true,
        complete: |app| app.source_names().into_iter().map(|n| format!("{n} ")).collect(),
        run: |app, arg| {
            let (plugin, query) = arg
                .split_once(char::is_whitespace)
                .ok_or("uso: plugin-search <plugin> <consulta>")?;
            app.plugin_search(plugin, query)
        },
    },
    CommandDef {
        name: "plugin-restart",
        args: "<plugin>",
        desc: "reiniciar un plugin",
        needs_arg: true,
        complete: |app| app.source_names(),
        run: |app, arg| {
            if !app.sources.iter().any(|s| s.name == arg) {
                return Err(format!("no hay ningún plugin «{arg}»"));
            }
            Ok(vec![Action::PluginRestart(arg.to_owned())])
        },
    },
    CommandDef {
        name: "plugin-playlists",
        args: "<plugin> <consulta>",
        desc: "buscar playlists en un plugin",
        needs_arg: true,
        complete: |app| app.source_names().into_iter().map(|n| format!("{n} ")).collect(),
        run: |app, arg| {
            let (plugin, query) = arg
                .split_once(char::is_whitespace)
                .ok_or("uso: plugin-playlists <plugin> <consulta>")?;
            app.plugin_search(plugin, &format!("{}{}", super::plugins::COLLECTION_PREFIX, query))
        },
    },
    CommandDef {
        name: "download",
        args: "",
        desc: "descargar la pista seleccionada (de una fuente)",
        needs_arg: false,
        complete: none,
        run: |app, _| Ok(app.download_selected()),
    },
    CommandDef {
        name: "download-all",
        args: "",
        desc: "descargar todas las pistas remotas de la lista",
        needs_arg: false,
        complete: none,
        run: |app, _| Ok(app.download_view()),
    },
    CommandDef {
        name: "downloads",
        args: "",
        desc: "ver las descargas",
        needs_arg: false,
        complete: none,
        run: |app, _| {
            let i = app.downloads_index();
            app.sidebar.select(i, app.sidebar_len());
            app.focus = Pane::Main;
            Ok(app.open_downloads())
        },
    },
    CommandDef {
        name: "help",
        args: "",
        desc: "atajos de teclado",
        needs_arg: false,
        complete: none,
        run: |app, _| {
            app.overlay = Some(Overlay::Help { scroll: 0 });
            Ok(vec![])
        },
    },
    CommandDef {
        name: "quit",
        args: "",
        desc: "salir",
        needs_arg: false,
        complete: none,
        run: |app, _| Ok(app.quit()),
    },
];

const NO_PLAYLIST: &str = "abre o selecciona una playlist (vista 6)";

fn playlist_names(app: &App) -> Vec<String> {
    app.playlists.iter().map(|p| p.name.clone()).collect()
}

/// Quita las comillas de una ruta pegada («"C:\Mis cosas\a.m3u8"»).
fn unquote(s: &str) -> &str {
    let s = s.trim();
    s.strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .or_else(|| s.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
        .unwrap_or(s)
}

/// Opción de `device` para volver a la salida predeterminada del sistema.
const DEFAULT_DEVICE: &str = "predeterminada";

fn device_names(app: &App) -> Vec<String> {
    std::iter::once(DEFAULT_DEVICE.to_owned())
        .chain(app.devices.iter().map(|d| d.name.clone()))
        .collect()
}

fn run_device(app: &mut App, arg: &str) -> Result<Vec<Action>, String> {
    let arg = unquote(arg);
    if arg.eq_ignore_ascii_case(DEFAULT_DEVICE) || arg.eq_ignore_ascii_case("default") {
        return Ok(vec![Action::SetDevice(None)]);
    }
    if app.devices.is_empty() {
        // Aún no se han enumerado: el motor buscará el nombre.
        return Ok(vec![Action::SetDevice(Some(arg.to_owned()))]);
    }
    let names: Vec<&str> = app.devices.iter().map(|d| d.name.as_str()).collect();
    match play_audio::find_device(&names, arg) {
        Some(i) => Ok(vec![Action::SetDevice(Some(names[i].to_owned()))]),
        None => Err(format!("no existe la salida «{arg}» (:devices las lista)")),
    }
}

fn run_seek(app: &mut App, arg: &str) -> Result<Vec<Action>, String> {
    if app.player.status == PlaybackStatus::Stopped {
        return Err("no hay nada sonando".into());
    }
    let bad = || format!("posición no válida: «{arg}» (p. ej. 1:30, +10, -5)");
    if let Some(rest) = arg.strip_prefix(['+', '-']) {
        let secs: f64 = rest.parse().map_err(|_| bad())?;
        let ms = (secs * 1000.0).round() as i64;
        return Ok(vec![Action::SeekRelative(if arg.starts_with('-') {
            -ms
        } else {
            ms
        })]);
    }
    let mut secs = 0.0;
    for part in arg.split(':') {
        let n: f64 = part.parse().map_err(|_| bad())?;
        if n < 0.0 {
            return Err(bad());
        }
        secs = secs * 60.0 + n;
    }
    Ok(vec![Action::Seek(Duration::from_secs_f64(secs))])
}

#[derive(Debug, Clone, Default)]
pub struct PaletteState {
    pub input: LineInput,
    pub selected: usize,
    /// Error del último comando (se borra al editar).
    pub error: Option<String>,
}

/// Una fila de la lista de la paleta.
#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    pub cmd: usize,
    /// Valor del argumento, si la fila es una opción de argumento.
    pub arg: Option<String>,
}

impl Suggestion {
    pub fn def(&self) -> &'static CommandDef {
        &COMMANDS[self.cmd]
    }

    /// Texto que deja en la entrada al completarla con Tab.
    fn completion(&self) -> String {
        match &self.arg {
            Some(a) => format!("{} {a}", self.def().name),
            None if self.def().needs_arg => format!("{} ", self.def().name),
            None => self.def().name.to_owned(),
        }
    }
}

/// Separa «comando argumento».
fn split(text: &str) -> (&str, Option<&str>) {
    let text = text.trim_start();
    match text.split_once(char::is_whitespace) {
        Some((cmd, rest)) => (cmd, Some(rest.trim())),
        None => (text, None),
    }
}

fn find(name: &str) -> Option<usize> {
    let name = name.to_lowercase();
    COMMANDS.iter().position(|c| c.name == name)
}

/// Ordena `items` por puntuación difusa con `query` (vacía = todos, en su orden).
fn fuzzy<T>(query: &str, items: Vec<T>, text: impl Fn(&T) -> String) -> Vec<T> {
    if query.trim().is_empty() {
        return items;
    }
    let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
    let mut matcher = Matcher::new(Config::DEFAULT);
    let mut buf = Vec::new();
    let mut scored: Vec<(u32, usize, T)> = items
        .into_iter()
        .enumerate()
        .filter_map(|(i, item)| {
            let hay = text(&item);
            pattern
                .score(Utf32Str::new(&hay, &mut buf), &mut matcher)
                .map(|s| (s, i, item))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, item)| item).collect()
}

/// Filas que muestra la paleta para el texto `text`.
pub fn suggestions(app: &App, text: &str) -> Vec<Suggestion> {
    match split(text) {
        (cmd, None) => {
            let all: Vec<usize> = (0..COMMANDS.len()).collect();
            // Primero por el nombre; si nada encaja, también por la descripción.
            let mut found = fuzzy(cmd, all.clone(), |&i| COMMANDS[i].name.to_owned());
            if found.is_empty() {
                found = fuzzy(cmd, all, |&i| COMMANDS[i].desc.to_owned());
            }
            found
                .into_iter()
                .map(|cmd| Suggestion { cmd, arg: None })
                .collect()
        }
        (cmd, Some(arg)) => {
            let Some(i) = find(cmd) else {
                return vec![];
            };
            let options = (COMMANDS[i].complete)(app);
            if options.is_empty() {
                return vec![Suggestion { cmd: i, arg: None }];
            }
            fuzzy(arg, options, String::clone)
                .into_iter()
                .map(|a| Suggestion { cmd: i, arg: Some(a) })
                .collect()
        }
    }
}

impl App {
    pub(super) fn on_palette_key(&mut self, k: KeyEvent) -> Vec<Action> {
        let Some(Overlay::Palette(p)) = &mut self.overlay else {
            return vec![];
        };
        match k.code {
            KeyCode::Esc => {
                self.overlay = None;
                vec![]
            }
            KeyCode::Up => {
                p.selected = p.selected.saturating_sub(1);
                vec![]
            }
            KeyCode::Down => {
                if let Some((list, i)) = self.palette_selection() {
                    self.palette_select((i + 1).min(list.len() - 1));
                }
                vec![]
            }
            KeyCode::Tab => {
                self.palette_complete();
                vec![]
            }
            KeyCode::Enter => self.palette_run(),
            _ => {
                if p.input.handle_key(k) {
                    p.selected = 0;
                    p.error = None;
                }
                vec![]
            }
        }
    }

    fn palette(&self) -> Option<&PaletteState> {
        match &self.overlay {
            Some(Overlay::Palette(p)) => Some(p),
            _ => None,
        }
    }

    /// La sugerencia seleccionada (acotada a las que hay).
    pub fn palette_selection(&self) -> Option<(Vec<Suggestion>, usize)> {
        let p = self.palette()?;
        let list = suggestions(self, p.input.text());
        if list.is_empty() {
            return None;
        }
        let i = p.selected.min(list.len() - 1);
        Some((list, i))
    }

    pub fn palette_select(&mut self, i: usize) {
        if let Some(Overlay::Palette(p)) = &mut self.overlay {
            p.selected = i;
        }
    }

    fn palette_complete(&mut self) {
        let Some((list, i)) = self.palette_selection() else {
            return;
        };
        let text = list[i].completion();
        if let Some(Overlay::Palette(p)) = &mut self.overlay {
            p.input.set_text(&text);
            p.selected = 0;
            p.error = None;
        }
    }

    /// Ejecuta lo que hay escrito (o la sugerencia seleccionada).
    pub(super) fn palette_run(&mut self) -> Vec<Action> {
        let Some(p) = self.palette() else {
            return vec![];
        };
        let text = p.input.text().to_owned();
        let selection = self.palette_selection();
        let (cmd, arg) = match split(&text) {
            (name, Some(arg)) => match find(name) {
                Some(i) => {
                    // Sin argumento escrito, vale la opción seleccionada.
                    let chosen = match (&selection, arg.is_empty()) {
                        (Some((list, j)), true) => list[*j].arg.clone(),
                        _ => None,
                    };
                    (i, chosen.unwrap_or_else(|| arg.to_owned()))
                }
                None => return self.palette_error(format!("no existe el comando «{name}»")),
            },
            (_, None) => match selection {
                Some((list, j)) => (list[j].cmd, String::new()),
                None => return self.palette_error(format!("no existe el comando «{}»", text.trim())),
            },
        };
        let def = &COMMANDS[cmd];
        if def.needs_arg && arg.is_empty() {
            // Falta el argumento: se completa el nombre y se espera.
            if let Some(Overlay::Palette(p)) = &mut self.overlay {
                p.input.set_text(&format!("{} ", def.name));
                p.selected = 0;
                p.error = None;
            }
            return vec![];
        }
        // La paleta se cierra antes de ejecutar (un comando puede abrir otro overlay).
        let saved = self.overlay.take();
        match (def.run)(self, &arg) {
            Ok(actions) => actions,
            Err(e) => {
                self.overlay = saved;
                self.palette_error(e)
            }
        }
    }

    /// Ejecuta una línea de comando completa (una tecla de `[commands]` del keymap). Los
    /// errores van a un toast.
    pub(super) fn run_command_line(&mut self, line: &str) -> Vec<Action> {
        let (name, arg) = split(line);
        let arg = arg.unwrap_or("");
        let Some(i) = find(name) else {
            self.error(format!("keymap: no existe el comando «{name}»"));
            return vec![];
        };
        let def = &COMMANDS[i];
        if def.needs_arg && arg.is_empty() {
            // Sin argumento: se abre la paleta con el comando escrito.
            let mut p = PaletteState::default();
            p.input.set_text(&format!("{} ", def.name));
            self.overlay = Some(Overlay::Palette(p));
            return vec![];
        }
        match (def.run)(self, arg) {
            Ok(actions) => actions,
            Err(e) => {
                self.error(format!("{}: {e}", def.name));
                vec![]
            }
        }
    }

    fn palette_error(&mut self, msg: String) -> Vec<Action> {
        if let Some(Overlay::Palette(p)) = &mut self.overlay {
            p.error = Some(msg);
        }
        vec![]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[Suggestion]) -> Vec<String> {
        list.iter()
            .map(|s| match &s.arg {
                Some(a) => format!("{} {a}", s.def().name),
                None => s.def().name.to_owned(),
            })
            .collect()
    }

    #[test]
    fn filtro_difuso_de_comandos() {
        let app = App::new(1.0, "c".into());
        assert_eq!(suggestions(&app, "").len(), COMMANDS.len());
        assert_eq!(names(&suggestions(&app, "th"))[0], "theme");
        assert_eq!(names(&suggestions(&app, "vol"))[0], "volume");
        // Por la descripción, si el nombre no encaja.
        assert_eq!(names(&suggestions(&app, "carátula"))[0], "covers");
        assert!(suggestions(&app, "zzzz").is_empty());
    }

    #[test]
    fn completa_argumentos() {
        let app = App::new(1.0, "c".into());
        assert_eq!(names(&suggestions(&app, "theme gr")), ["theme gruvbox"]);
        assert_eq!(suggestions(&app, "theme ").len(), 4);
        assert_eq!(names(&suggestions(&app, "viz w")), ["viz wave"]);
        assert!(suggestions(&app, "nada x").is_empty());
        // Sin opciones: la fila del propio comando.
        assert_eq!(names(&suggestions(&app, "seek 1")), ["seek"]);
    }

    #[test]
    fn device_completa_y_elige_salida() {
        let mut app = App::new(1.0, "c".into());
        // Sin lista todavía: se pasa tal cual.
        assert_eq!(
            run_device(&mut app, "usb"),
            Ok(vec![Action::SetDevice(Some("usb".into()))])
        );
        app.devices = ["Altavoces (Realtek)", "Auriculares (USB)"]
            .iter()
            .map(|n| play_audio::OutputDevice {
                name: (*n).into(),
                is_default: n.starts_with("Alta"),
            })
            .collect();
        assert_eq!(
            names(&suggestions(&app, "device ")),
            [
                "device predeterminada",
                "device Altavoces (Realtek)",
                "device Auriculares (USB)"
            ]
        );
        assert_eq!(
            run_device(&mut app, "usb"),
            Ok(vec![Action::SetDevice(Some("Auriculares (USB)".into()))])
        );
        assert_eq!(
            run_device(&mut app, "predeterminada"),
            Ok(vec![Action::SetDevice(None)])
        );
        assert!(run_device(&mut app, "hdmi").is_err());
    }

    #[test]
    fn seek_acepta_varios_formatos() {
        let mut app = App::new(1.0, "c".into());
        assert!(run_seek(&mut app, "1:30").is_err(), "parado no se puede");
        app.player.status = PlaybackStatus::Playing;
        assert_eq!(
            run_seek(&mut app, "1:30"),
            Ok(vec![Action::Seek(Duration::from_secs(90))])
        );
        assert_eq!(
            run_seek(&mut app, "75"),
            Ok(vec![Action::Seek(Duration::from_secs(75))])
        );
        assert_eq!(
            run_seek(&mut app, "1:02:03"),
            Ok(vec![Action::Seek(Duration::from_secs(3723))])
        );
        assert_eq!(run_seek(&mut app, "+10"), Ok(vec![Action::SeekRelative(10_000)]));
        assert_eq!(run_seek(&mut app, "-2.5"), Ok(vec![Action::SeekRelative(-2_500)]));
        assert!(run_seek(&mut app, "1:xx").is_err());
        assert!(run_seek(&mut app, "").is_err());
    }
}
