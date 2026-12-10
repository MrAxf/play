//! Estado de la aplicación y su actualización (`update(evento) -> acciones`).
//!
//! `App` no toca el audio ni la base de datos: devuelve [`Action`]s que ejecuta el bucle
//! principal, que le devuelve los resultados (contenido cargado, errores). Así se puede
//! probar con eventos sintéticos.

use std::cmp::Ordering;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use play_audio::{MediaLocator, OutputDevice, PlaybackStatus, PlayerEvent, VOLUME_MAX};
use play_core::text::fold;
use play_core::{
    Playlist, PlaylistId, Queue, RemoteTrack, Repeat, ScanEvent, Track, TrackId, WatchEvent, WatchStats,
};
use play_plugin_host::Call;
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;

use super::cover::CoverView;
use super::event::AppEvent;
use super::hit::{Column, HitMap, HitTarget, ratio_at};
use super::input::LineInput;
use super::keymap::{Bound, KeyAction, Keymap};
use super::layout::Pane;
use super::media::MediaKey;
use super::theme::{Theme, ThemeSet};
use super::toast::{Level, Toasts};
use super::view::{Content, ROOTS, View};
use super::viz::{VizMode, VizState};

pub(crate) mod downloads;
mod palette;
mod plugins;
pub use downloads::{DownloadConfig, Downloads, JobState, state_text};
pub use palette::{PaletteState, Suggestion};
pub use plugins::{PluginCalls, Source, locator_for};

/// Espera tras la última tecla antes de lanzar la búsqueda.
pub const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);
/// Tiempo máximo entre dos clics para que cuenten como doble clic.
pub const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// Antes de este punto de la pista, «anterior» va a la pista anterior; después, la reinicia.
pub const RESTART_THRESHOLD: Duration = Duration::from_secs(3);
pub const SEEK_STEP_MS: i64 = 5_000;
pub const VOLUME_STEP: f32 = 0.05;
/// Filas que desplaza cada paso de la rueda del ratón.
pub const WHEEL_STEP: usize = 3;
/// Intervalo entre frames con el visualizador animándose (~30 fps) y en reposo.
pub const FRAME_FAST: Duration = Duration::from_millis(33);
pub const FRAME_SLOW: Duration = Duration::from_millis(100);

/// Lo que el bucle principal tiene que hacer.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Cargar `view` de la biblioteca y aplicarla con `op` ([`App::apply_loaded`]).
    Load {
        view: View,
        op: NavOp,
    },
    Play(MediaLocator),
    /// Cargar la pista `id` de la biblioteca y reproducirla sola (una descarga terminada).
    PlayTrack(TrackId),
    TogglePause,
    Seek(Duration),
    SeekRelative(i64),
    Volume(f32),
    Rescan,
    /// Cargar la carátula de una pista en segundo plano.
    LoadCover(TrackId, PathBuf),
    /// Cargar la miniatura (URL guardada en la biblioteca) de una pista de plugin.
    LoadThumbnail(TrackId),
    /// Guardar en `config.toml` el tema, el modo del visualizador y las carátulas.
    SaveSettings,
    /// Cargar todas las pistas de `view` y hacer con ellas `then` ([`App::apply_collected`]).
    Collect {
        view: View,
        then: CollectThen,
    },
    /// Añadir pistas a la playlist `name` (se crea si no existe).
    PlaylistAdd {
        name: String,
        tracks: Vec<TrackId>,
    },
    PlaylistCreate(String),
    PlaylistRename {
        id: PlaylistId,
        name: String,
    },
    PlaylistDelete(PlaylistId),
    PlaylistMove {
        id: PlaylistId,
        from: usize,
        to: usize,
    },
    PlaylistRemove {
        id: PlaylistId,
        pos: usize,
    },
    PlaylistImport(PathBuf),
    /// Exportar a M3U8 (`None` = carpeta de playlists por defecto).
    PlaylistExport {
        id: PlaylistId,
        dest: Option<PathBuf>,
    },
    /// Guardar la cola (con shuffle y repeat) en la BD.
    SaveQueue,
    /// Petición a un plugin; la respuesta llega como evento con la misma `tag`.
    PluginCall {
        plugin: String,
        call: Call,
        tag: u64,
    },
    PluginRestart(String),
    /// Cancelar un trabajo (descarga) de un plugin.
    PluginCancel {
        plugin: String,
        job: u64,
    },
    /// Guardar los resultados de una búsqueda en un plugin y mostrarlos.
    StoreRemote {
        plugin: String,
        query: String,
        items: Vec<RemoteTrack>,
        op: NavOp,
    },
    /// Indexar un fichero nuevo que anuncia un plugin.
    IndexFile(PathBuf),
    /// Cambiar la salida de audio (`None` = la predeterminada) y guardarla en `config.toml`.
    SetDevice(Option<String>),
    /// Enumerar las salidas de audio (llega [`AppEvent::Devices`]); `show` las muestra.
    ListDevices {
        show: bool,
    },
    /// Indexar la descarga de la pista remota `remote` y sustituirla por la local.
    LinkDownload {
        remote: TrackId,
        path: PathBuf,
    },
    Quit,
}

/// «Biblioteca: 2 nuevas · 1 movida · 1 eliminada».
pub fn watch_summary(s: &WatchStats) -> String {
    let parts: Vec<String> = [
        (s.added, "nueva", "nuevas"),
        (s.updated, "actualizada", "actualizadas"),
        (s.moved, "movida", "movidas"),
        (s.removed, "eliminada", "eliminadas"),
    ]
    .into_iter()
    .filter(|(n, ..)| *n > 0)
    .map(|(n, one, many)| format!("{n} {}", plural(n, one, many)))
    .collect();
    format!("Biblioteca: {}", parts.join(" · "))
}

/// Qué hacer con las pistas de una colección cargada con [`Action::Collect`].
#[derive(Debug, Clone, PartialEq)]
pub enum CollectThen {
    PlayShuffled,
    Append,
    AddToPlaylist(String),
}

/// Arrastre de una fila para reordenar (cola o playlist).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowDrag {
    pub pane: Pane,
    pub from: usize,
    pub over: usize,
}

/// Ventana modal sobre la interfaz.
#[derive(Debug, Clone)]
pub enum Overlay {
    Help {
        scroll: usize,
    },
    Palette(PaletteState),
    /// Pregunta de sí/no; si se acepta se ejecuta `action`.
    Confirm {
        msg: String,
        action: Action,
    },
}

/// Cómo se incorpora una vista cargada a la pila de navegación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavOp {
    /// Empieza una pila nueva (vista raíz).
    Reset,
    /// Entra en una vista hija.
    Push,
    /// Sustituye la vista de arriba (nueva búsqueda).
    ReplaceTop,
    /// Vuelve a la vista anterior (la cargada es la de debajo).
    Pop,
    /// Recarga la vista actual conservando la selección.
    Reload,
}

/// Selección y desplazamiento de una lista.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ListState {
    pub selected: usize,
    pub offset: usize,
    /// Si el desplazamiento debe seguir a la selección (no tras usar la rueda).
    follow: bool,
}

impl ListState {
    pub fn select(&mut self, i: usize, len: usize) {
        self.selected = i.min(len.saturating_sub(1));
        self.follow = true;
    }

    pub fn move_by(&mut self, delta: isize, len: usize) {
        let i = self.selected.saturating_add_signed(delta);
        self.select(i, len);
    }

    /// Desplaza la vista sin mover la selección (rueda del ratón).
    pub fn scroll(&mut self, delta: isize, len: usize, height: usize) {
        let max = len.saturating_sub(height);
        self.offset = self.offset.saturating_add_signed(delta).min(max);
        self.follow = false;
    }

    /// Ajusta el desplazamiento para `height` filas visibles (se llama al dibujar).
    pub fn fit(&mut self, len: usize, height: usize) {
        self.selected = self.selected.min(len.saturating_sub(1));
        if height == 0 {
            return;
        }
        if self.follow {
            if self.selected < self.offset {
                self.offset = self.selected;
            } else if self.selected >= self.offset + height {
                self.offset = self.selected + 1 - height;
            }
        }
        self.offset = self.offset.min(len.saturating_sub(height));
    }
}

/// Entrada de la pila de navegación.
#[derive(Debug, Clone, PartialEq)]
pub struct NavEntry {
    pub view: View,
    /// Selección guardada al entrar en una vista hija, para restaurarla al volver.
    pub selected: usize,
}

/// Estado del reproductor tal como lo muestra la interfaz.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerView {
    pub status: PlaybackStatus,
    pub position: Duration,
    pub duration: Option<Duration>,
    pub volume: f32,
    /// Lo que suena es un stream remoto.
    pub streaming: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SearchState {
    pub input: LineInput,
    /// Momento de la última edición pendiente de buscar.
    dirty_since: Option<Instant>,
}

/// Progreso del escaneo en segundo plano.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScanProgress {
    pub done: usize,
    pub total: usize,
    pub warnings: usize,
}

#[derive(Debug)]
pub struct App {
    pub focus: Pane,
    pub nav: Vec<NavEntry>,
    pub content: Content,
    pub list: ListState,
    /// Vista raíz activa (índice en [`ROOTS`]).
    pub root: usize,
    pub sidebar: ListState,
    /// Selección y desplazamiento del panel de la cola.
    pub queue_list: ListState,
    pub sort: Option<(Column, bool)>,
    pub search: Option<SearchState>,
    pub queue: Queue,
    /// Playlists conocidas (para completar nombres en la paleta).
    pub playlists: Vec<Playlist>,
    pub player: PlayerView,
    /// Posición que se está eligiendo arrastrando la barra de progreso.
    pub seek_drag: Option<Duration>,
    /// Fila que se está arrastrando para reordenar.
    pub drag: Option<RowDrag>,
    pub toasts: Toasts,
    pub scan: Option<ScanProgress>,
    pub track_count: u64,
    pub config_path: String,
    pub hits: HitMap,
    pub theme: Theme,
    pub themes: ThemeSet,
    pub overlay: Option<Overlay>,
    pub viz: VizState,
    /// Mostrar la carátula de la pista actual.
    pub covers: bool,
    pub cover: CoverView,
    /// Filas visibles del panel principal en el último render (para AvPág/RePág).
    pub page: usize,
    pub queue_page: usize,
    pub quit: bool,
    last_click: Option<(HitTarget, Instant)>,
    /// Se ha pedido reproducir una pista y aún no ha empezado (o fallado).
    awaiting_start: bool,
    /// Plugins, en el orden de la barra lateral.
    pub sources: Vec<Source>,
    pub calls: PluginCalls,
    pub downloads: Downloads,
    /// Teclas del modo normal (`keymap.toml`).
    pub keymap: Keymap,
    /// Salidas de audio conocidas (para completar `:device`).
    pub devices: Vec<OutputDevice>,
    /// Salida de audio en uso.
    pub device: String,
}

impl App {
    pub fn new(volume: f32, config_path: String) -> Self {
        Self {
            focus: Pane::Main,
            nav: vec![NavEntry {
                view: View::Songs,
                selected: 0,
            }],
            content: Content::default(),
            list: ListState::default(),
            root: 0,
            sidebar: ListState::default(),
            queue_list: ListState::default(),
            sort: None,
            search: None,
            queue: Queue::new(),
            playlists: Vec::new(),
            player: PlayerView {
                status: PlaybackStatus::Stopped,
                position: Duration::ZERO,
                duration: None,
                volume,
                streaming: false,
            },
            seek_drag: None,
            drag: None,
            toasts: Toasts::default(),
            scan: None,
            track_count: 0,
            config_path,
            hits: HitMap::default(),
            theme: Theme::default(),
            themes: ThemeSet::builtin(),
            overlay: None,
            viz: VizState::new(VizMode::Bars),
            covers: true,
            cover: CoverView::default(),
            page: 10,
            queue_page: 10,
            quit: false,
            last_click: None,
            awaiting_start: false,
            sources: Vec::new(),
            calls: PluginCalls::default(),
            downloads: Downloads::default(),
            keymap: Keymap::default(),
            devices: Vec::new(),
            device: String::new(),
        }
    }

    /// Acción con la que arranca la interfaz.
    pub fn initial_load(&self) -> Action {
        Action::Load {
            view: View::Songs,
            op: NavOp::Reset,
        }
    }

    pub fn view(&self) -> &View {
        &self
            .nav
            .last()
            .expect("la pila de navegación nunca está vacía")
            .view
    }

    pub fn current_track(&self) -> Option<&Track> {
        self.queue.current()
    }

    /// Se ha pedido reproducir y aún no suena (resolviendo o descargando el prebúfer).
    pub fn loading(&self) -> bool {
        self.awaiting_start && self.player.status == PlaybackStatus::Stopped
    }

    /// Posición que se muestra (la del arrastre, si se está arrastrando).
    pub fn shown_position(&self) -> Duration {
        self.seek_drag.unwrap_or(self.player.position)
    }

    pub fn info(&mut self, text: impl Into<String>) {
        self.toasts.push(Level::Info, text, Instant::now());
    }

    pub fn warn(&mut self, text: impl Into<String>) {
        self.toasts.push(Level::Warn, text, Instant::now());
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.toasts.push(Level::Error, text, Instant::now());
    }

    /// Cambia el tema (sin guardarlo).
    pub fn set_theme(&mut self, name: &str) -> Result<(), String> {
        let theme = self
            .themes
            .get(name)
            .ok_or_else(|| format!("no existe el tema «{name}»"))?;
        self.theme = theme.clone();
        Ok(())
    }

    /// Pide la carátula de la pista actual si hace falta: la del fichero o, en una pista de
    /// plugin, su miniatura.
    pub fn cover_actions(&mut self) -> Vec<Action> {
        let want = self
            .current_track()
            .filter(|_| self.covers)
            .and_then(|t| match &t.path {
                Some(path) if t.meta.has_cover => Some((t.id, Action::LoadCover(t.id, path.clone()))),
                None if t.uri.is_some() => Some((t.id, Action::LoadThumbnail(t.id))),
                _ => None,
            });
        match want {
            Some((id, action)) if self.cover.wants(id) => {
                self.cover.expect(Some(id));
                vec![action]
            }
            Some(_) => vec![],
            None => {
                self.cover.expect(None);
                vec![]
            }
        }
    }

    pub fn set_viz_mode(&mut self, mode: VizMode) -> Vec<Action> {
        self.viz.mode = mode;
        vec![Action::SaveSettings]
    }

    /// Intervalo hasta el próximo frame: rápido mientras el visualizador se mueve.
    pub fn frame_interval(&self) -> Duration {
        let animating =
            self.viz.visible() && (self.player.status == PlaybackStatus::Playing || !self.viz.is_idle());
        if animating { FRAME_FAST } else { FRAME_SLOW }
    }

    // ---------------------------------------------------------------- resultados de acciones

    /// Incorpora una vista recién cargada.
    pub fn apply_loaded(&mut self, view: View, op: NavOp, mut content: Content) {
        let prev_key = self.content.key(self.list.selected);
        let mut select = 0;
        match op {
            NavOp::Reset => {
                self.nav = vec![NavEntry { view, selected: 0 }];
                self.sort = None;
            }
            NavOp::Push => {
                if let Some(top) = self.nav.last_mut() {
                    top.selected = self.list.selected;
                }
                self.nav.push(NavEntry { view, selected: 0 });
                self.sort = None;
            }
            NavOp::ReplaceTop => {
                *self.nav.last_mut().expect("pila no vacía") = NavEntry { view, selected: 0 };
                self.sort = None;
            }
            NavOp::Pop => {
                if self.nav.len() > 1 {
                    self.nav.pop();
                }
                let top = self.nav.last_mut().expect("pila no vacía");
                top.view = view;
                select = top.selected;
                self.sort = None;
            }
            NavOp::Reload => {
                if let Some((col, asc)) = self.sort {
                    sort_content(&mut content, col, asc);
                }
                // En una playlist la misma pista puede estar repetida: vale la posición.
                select = match self.view() {
                    View::PlaylistTracks(..) => self.list.selected,
                    _ => prev_key
                        .and_then(|k| content.position(&k))
                        .unwrap_or(self.list.selected),
                };
            }
        }
        if let Content::Playlists(list) = &content {
            self.playlists = list.clone();
        }
        self.content = content;
        self.list.select(select, self.content.len());
    }

    /// No se pudo cargar una vista (p. ej. una búsqueda con la sintaxis mal).
    pub fn load_failed(&mut self, msg: String) {
        self.error(msg);
    }

    /// Pistas de una colección cargadas con [`Action::Collect`].
    pub fn apply_collected(&mut self, tracks: Vec<Track>, then: CollectThen) -> Vec<Action> {
        if tracks.is_empty() {
            self.info("No hay pistas");
            return vec![];
        }
        match then {
            CollectThen::PlayShuffled => {
                self.queue.replace_shuffled(tracks);
                self.play_current()
            }
            CollectThen::Append => {
                let n = tracks.len();
                self.queue.append(tracks);
                self.info(format!(
                    "{n} {} a la cola",
                    plural(n, "pista añadida", "pistas añadidas")
                ));
                vec![]
            }
            CollectThen::AddToPlaylist(name) => vec![Action::PlaylistAdd {
                name,
                tracks: tracks.iter().map(|t| t.id).collect(),
            }],
        }
    }

    /// Las playlists han cambiado (tras crear, renombrar, borrar o modificar una).
    pub fn playlists_changed(&mut self, list: Vec<Playlist>) -> Vec<Action> {
        // Los títulos de la ruta siguen al nombre nuevo.
        for e in &mut self.nav {
            if let View::PlaylistTracks(id, name) = &mut e.view
                && let Some(p) = list.iter().find(|p| p.id == *id)
            {
                name.clone_from(&p.name);
            }
        }
        self.playlists = list;
        match self.view() {
            View::PlaylistTracks(id, _) if !self.playlists.iter().any(|p| p.id == *id) => {
                vec![Action::Load {
                    view: View::Playlists,
                    op: NavOp::Reset,
                }]
            }
            View::Playlists | View::PlaylistTracks(..) => vec![self.reload()],
            _ => vec![],
        }
    }

    // ---------------------------------------------------------------- eventos

    pub fn update(&mut self, ev: AppEvent, now: Instant) -> Vec<Action> {
        match ev {
            AppEvent::Term(Event::Key(k)) if k.kind == KeyEventKind::Press => self.on_key(k, now),
            AppEvent::Term(Event::Mouse(m)) => self.on_mouse(m, now),
            AppEvent::Term(_) => vec![],
            AppEvent::Tick => self.on_tick(now),
            AppEvent::Player(e) => self.on_player(e),
            AppEvent::Scan(e) => self.on_scan(e),
            AppEvent::ScanFailed(msg) => {
                self.scan = None;
                self.error(format!("error en el escaneo: {msg}"));
                vec![]
            }
            AppEvent::Cover { id, image } => {
                self.cover.loaded(id, image);
                vec![]
            }
            AppEvent::Plugin(ev) => self.on_plugin(ev, now),
            AppEvent::Watch(ev) => self.on_watch(ev),
            AppEvent::Media(key) => self.on_media(key),
            AppEvent::Devices { list, show } => {
                self.devices = list;
                if show {
                    self.show_devices();
                }
                vec![]
            }
        }
    }

    fn on_tick(&mut self, now: Instant) -> Vec<Action> {
        self.toasts.expire(now);
        let due = self
            .search
            .as_ref()
            .and_then(|s| s.dirty_since)
            .is_some_and(|t| now.saturating_duration_since(t) >= SEARCH_DEBOUNCE)
            // En un plugin solo se busca al pulsar Enter (cada búsqueda es lenta).
            && self.view().plugin().is_none();
        if due { self.run_search() } else { vec![] }
    }

    fn on_key(&mut self, k: KeyEvent, now: Instant) -> Vec<Action> {
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            return self.quit();
        }
        match self.overlay {
            Some(Overlay::Help { .. }) => return self.on_help_key(k),
            Some(Overlay::Palette(_)) => return self.on_palette_key(k),
            Some(Overlay::Confirm { .. }) => return self.on_confirm_key(k),
            None => {}
        }
        if self.search.is_some() {
            return self.on_search_key(k, now);
        }
        match self.keymap.lookup(&k).cloned() {
            Some(Bound::Action(a)) => self.run_key_action(a),
            Some(Bound::Command(line)) => self.run_command_line(&line),
            None => vec![],
        }
    }

    /// Lo que hace cada acción del keymap en el modo normal.
    fn run_key_action(&mut self, a: KeyAction) -> Vec<Action> {
        match a {
            KeyAction::Quit => self.quit(),
            KeyAction::Down => self.move_selection(1),
            KeyAction::Up => self.move_selection(-1),
            KeyAction::PageDown => self.move_selection(self.page_of(self.focus) as isize),
            KeyAction::PageUp => self.move_selection(-(self.page_of(self.focus) as isize)),
            KeyAction::First => self.move_selection(isize::MIN / 2),
            KeyAction::Last => self.move_selection(isize::MAX / 2),
            KeyAction::NextPane => {
                self.focus = self.focus.next();
                vec![]
            }
            KeyAction::PrevPane => {
                self.focus = self.focus.prev();
                vec![]
            }
            KeyAction::Activate => self.activate(self.focus),
            KeyAction::Back => self.back(),
            KeyAction::TogglePause => self.toggle_pause(),
            KeyAction::Next => self.next(),
            KeyAction::Prev => self.prev(),
            KeyAction::SeekBack => self.seek_relative(-SEEK_STEP_MS),
            KeyAction::SeekForward => self.seek_relative(SEEK_STEP_MS),
            KeyAction::VolumeUp => self.change_volume(VOLUME_STEP),
            KeyAction::VolumeDown => self.change_volume(-VOLUME_STEP),
            KeyAction::Search => {
                self.search = Some(SearchState::default());
                vec![]
            }
            KeyAction::Rescan => vec![Action::Rescan],
            KeyAction::Help => {
                self.overlay = Some(Overlay::Help { scroll: 0 });
                vec![]
            }
            KeyAction::Palette => {
                self.overlay = Some(Overlay::Palette(PaletteState::default()));
                vec![]
            }
            KeyAction::CycleViz => self.cycle_viz(),
            KeyAction::Shuffle => self.toggle_shuffle(),
            KeyAction::Repeat => self.cycle_repeat(),
            KeyAction::Enqueue => self.enqueue_selected(),
            KeyAction::PlayShuffled => self.play_selected_shuffled(),
            KeyAction::MoveDown => self.move_selected(1),
            KeyAction::MoveUp => self.move_selected(-1),
            KeyAction::Remove => self.remove_selected(),
            KeyAction::Download => self.download_selected(),
            KeyAction::DownloadAll => self.download_view(),
            KeyAction::ClearFinished if *self.view() == View::Downloads => self.clear_finished_downloads(),
            KeyAction::ClearFinished => vec![],
            KeyAction::AddToPlaylist => {
                let mut p = PaletteState::default();
                p.input.set_text("playlist-add ");
                self.overlay = Some(Overlay::Palette(p));
                vec![]
            }
            KeyAction::Root(i) => {
                let i = usize::from(i);
                self.sidebar.select(i, ROOTS.len());
                self.focus = Pane::Main;
                self.open_root(i)
            }
        }
    }

    fn on_help_key(&mut self, k: KeyEvent) -> Vec<Action> {
        let Some(Overlay::Help { scroll }) = &mut self.overlay else {
            return vec![];
        };
        // El máximo se acota al dibujar (depende del alto).
        match k.code {
            KeyCode::Esc | KeyCode::Char('?' | 'q') | KeyCode::Enter => self.overlay = None,
            KeyCode::Char('j') | KeyCode::Down => *scroll += 1,
            KeyCode::Char('k') | KeyCode::Up => *scroll = scroll.saturating_sub(1),
            KeyCode::PageDown | KeyCode::Char(' ') => *scroll += 10,
            KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
            KeyCode::Char('g') | KeyCode::Home => *scroll = 0,
            KeyCode::Char('G') | KeyCode::End => *scroll = usize::MAX / 2,
            _ => {}
        }
        vec![]
    }

    fn on_confirm_key(&mut self, k: KeyEvent) -> Vec<Action> {
        match k.code {
            KeyCode::Char('s' | 'S' | 'y' | 'Y') | KeyCode::Enter => match self.overlay.take() {
                Some(Overlay::Confirm { action, .. }) => vec![action],
                _ => vec![],
            },
            KeyCode::Char('n' | 'N' | 'q') | KeyCode::Esc => {
                self.overlay = None;
                vec![]
            }
            _ => vec![],
        }
    }

    /// Pide confirmación antes de `action`.
    pub fn confirm(&mut self, msg: impl Into<String>, action: Action) {
        self.overlay = Some(Overlay::Confirm {
            msg: msg.into(),
            action,
        });
    }

    fn cycle_viz(&mut self) -> Vec<Action> {
        let mode = self.viz.mode.next();
        self.info(format!("Visualizador: {}", mode.label()));
        self.set_viz_mode(mode)
    }

    fn on_search_key(&mut self, k: KeyEvent, now: Instant) -> Vec<Action> {
        let search = self.search.as_mut().expect("búsqueda abierta");
        match k.code {
            KeyCode::Esc => {
                self.search = None;
                if matches!(self.view(), View::Results(_)) && self.nav.len() > 1 {
                    return self.back();
                }
                vec![]
            }
            KeyCode::Enter => {
                let pending = search.dirty_since.is_some();
                let actions = if pending { self.run_search() } else { vec![] };
                self.search = None;
                if matches!(self.view(), View::Results(_)) || !actions.is_empty() {
                    self.focus = Pane::Main;
                }
                actions
            }
            KeyCode::Up => self.move_pane(Pane::Main, -1),
            KeyCode::Down => self.move_pane(Pane::Main, 1),
            _ => {
                if search.input.handle_key(k) {
                    search.dirty_since = Some(now);
                }
                vec![]
            }
        }
    }

    /// Lanza la búsqueda con el texto actual.
    fn run_search(&mut self) -> Vec<Action> {
        let Some(search) = self.search.as_mut() else {
            return vec![];
        };
        search.dirty_since = None;
        let q = search.input.text().trim().to_owned();
        if let Some(plugin) = self.view().plugin().map(str::to_owned) {
            if q.is_empty() {
                return vec![];
            }
            return self.plugin_search(&plugin, &q).unwrap_or_else(|e| {
                self.error(e);
                vec![]
            });
        }
        let in_results = matches!(self.view(), View::Results(_));
        if q.is_empty() {
            // Búsqueda vacía: volver a donde se estaba.
            return if in_results && self.nav.len() > 1 {
                self.back()
            } else {
                vec![]
            };
        }
        let op = if in_results {
            NavOp::ReplaceTop
        } else {
            NavOp::Push
        };
        vec![Action::Load {
            view: View::Results(q),
            op,
        }]
    }

    fn on_mouse(&mut self, m: MouseEvent, now: Instant) -> Vec<Action> {
        let hit = self.hits.at(m.column, m.row);
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let Some((rect, target)) = hit else {
                    return vec![];
                };
                let double = self.is_double_click(target, now);
                self.click(target, rect, m.column, double)
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if self.seek_drag.is_some()
                    && let (Some(rect), Some(dur)) =
                        (self.hits.rect_of(HitTarget::Progress), self.player.duration)
                {
                    self.seek_drag = Some(dur.mul_f64(ratio_at(rect, m.column)));
                }
                if self.drag.is_some() {
                    self.drag_over(m.row, hit.map(|h| h.1));
                }
                vec![]
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some(pos) = self.seek_drag.take() {
                    return vec![Action::Seek(pos)];
                }
                match self.drag.take() {
                    Some(d) if d.from != d.over => self.drop_row(d),
                    _ => vec![],
                }
            }
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                let dir: isize = if m.kind == MouseEventKind::ScrollDown {
                    1
                } else {
                    -1
                };
                if let Some(Overlay::Help { scroll }) = &mut self.overlay {
                    *scroll = scroll.saturating_add_signed(dir * WHEEL_STEP as isize);
                    return vec![];
                }
                if let Some(Overlay::Palette(p)) = &mut self.overlay {
                    p.selected = p.selected.saturating_add_signed(dir);
                    return vec![];
                }
                match hit.map(|h| h.1) {
                    // Rueda hacia arriba = más volumen (al revés que en las listas).
                    Some(HitTarget::Volume | HitTarget::VolumeBar) => {
                        self.change_volume(-VOLUME_STEP * dir as f32)
                    }
                    Some(t) => {
                        if let Some(pane) = t.pane() {
                            self.scroll_pane(pane, dir * WHEEL_STEP as isize);
                        }
                        vec![]
                    }
                    None => vec![],
                }
            }
            _ => vec![],
        }
    }

    fn is_double_click(&mut self, target: HitTarget, now: Instant) -> bool {
        match self.last_click.take() {
            Some((t, at)) if t == target && now.saturating_duration_since(at) <= DOUBLE_CLICK => true,
            _ => {
                self.last_click = Some((target, now));
                false
            }
        }
    }

    fn click(&mut self, target: HitTarget, rect: Rect, x: u16, double: bool) -> Vec<Action> {
        match target {
            HitTarget::Pane(p) | HitTarget::Tab(p) => {
                self.focus = p;
                vec![]
            }
            HitTarget::SidebarItem(i) => {
                self.focus = Pane::Sidebar;
                self.sidebar.select(i, self.sidebar_len());
                self.open_root(i)
            }
            HitTarget::Row(i) => {
                self.focus = Pane::Main;
                self.list.select(i, self.content.len());
                if double {
                    return self.activate(Pane::Main);
                }
                if self.playlist_open().is_some() && self.sort.is_none() {
                    self.drag = Some(RowDrag {
                        pane: Pane::Main,
                        from: i,
                        over: i,
                    });
                }
                vec![]
            }
            HitTarget::QueueRow(i) => {
                self.focus = Pane::Queue;
                self.queue_list.select(i, self.queue.len());
                if double {
                    return self.activate(Pane::Queue);
                }
                self.drag = Some(RowDrag {
                    pane: Pane::Queue,
                    from: i,
                    over: i,
                });
                vec![]
            }
            HitTarget::Shuffle => self.toggle_shuffle(),
            HitTarget::Repeat => self.cycle_repeat(),
            HitTarget::Header(col) => {
                self.focus = Pane::Main;
                self.toggle_sort(col);
                vec![]
            }
            HitTarget::Progress => {
                if self.player.status != PlaybackStatus::Stopped
                    && let Some(dur) = self.player.duration
                {
                    self.seek_drag = Some(dur.mul_f64(ratio_at(rect, x)));
                }
                vec![]
            }
            HitTarget::VolumeBar => self.set_volume(ratio_at(rect, x) as f32 * VOLUME_MAX),
            HitTarget::Volume => vec![],
            HitTarget::PlayPause => self.toggle_pause(),
            HitTarget::Prev => self.prev(),
            HitTarget::Next => self.next(),
            HitTarget::SearchBox => vec![],
            HitTarget::Toast(id) => {
                self.toasts.dismiss(id);
                vec![]
            }
            HitTarget::Backdrop => {
                self.overlay = None;
                vec![]
            }
            HitTarget::Overlay => vec![],
            HitTarget::PaletteItem(i) => {
                self.palette_select(i);
                if double { self.palette_run() } else { vec![] }
            }
            HitTarget::Visualizer => self.cycle_viz(),
            HitTarget::Cover => vec![],
        }
    }

    fn on_player(&mut self, ev: PlayerEvent) -> Vec<Action> {
        match ev {
            PlayerEvent::Loading(_) => vec![],
            PlayerEvent::Started { duration, locator } => {
                self.player.streaming = matches!(locator, MediaLocator::Url(_));
                self.awaiting_start = false;
                self.queue.on_started();
                self.player.status = PlaybackStatus::Playing;
                self.player.position = Duration::ZERO;
                self.player.duration = duration;
                self.follow_current();
                self.cover_actions()
            }
            PlayerEvent::Position(p) => {
                self.player.position = p;
                vec![]
            }
            PlayerEvent::Paused => {
                self.player.status = PlaybackStatus::Paused;
                vec![]
            }
            PlayerEvent::Resumed => {
                self.player.status = PlaybackStatus::Playing;
                vec![]
            }
            PlayerEvent::Stopped => {
                self.player.status = PlaybackStatus::Stopped;
                self.player.position = Duration::ZERO;
                vec![]
            }
            PlayerEvent::TrackEnded => {
                self.player.status = PlaybackStatus::Stopped;
                if self.queue.on_track_end().is_some() {
                    self.play_current()
                } else {
                    vec![]
                }
            }
            PlayerEvent::VolumeChanged(v) => {
                self.player.volume = v;
                vec![]
            }
            PlayerEvent::DeviceChanged(name) => {
                if !self.device.is_empty() && self.device != name {
                    self.info(format!("Salida de audio: {name}"));
                }
                self.device = name;
                vec![]
            }
            PlayerEvent::DeviceLost(name) => {
                self.warn(format!(
                    "Se ha desconectado «{name}»; se usa la salida predeterminada"
                ));
                vec![]
            }
            PlayerEvent::Error(msg) => self.playback_failed(msg),
        }
    }

    /// Teclas multimedia y botones del panel de medios del sistema.
    fn on_media(&mut self, key: MediaKey) -> Vec<Action> {
        let playing = self.player.status == PlaybackStatus::Playing;
        match key {
            MediaKey::Toggle => self.toggle_pause(),
            MediaKey::Play if self.player.status == PlaybackStatus::Paused => vec![Action::TogglePause],
            MediaKey::Play if self.player.status == PlaybackStatus::Stopped => self.toggle_pause(),
            MediaKey::Pause | MediaKey::Stop if playing => vec![Action::TogglePause],
            MediaKey::Play | MediaKey::Pause | MediaKey::Stop => vec![],
            MediaKey::Next => self.next(),
            MediaKey::Previous => self.prev(),
            MediaKey::SeekBy(ms) => self.seek_relative(ms),
            MediaKey::SetPosition(_) if self.player.status == PlaybackStatus::Stopped => vec![],
            MediaKey::SetPosition(p) => vec![Action::Seek(p)],
        }
    }

    /// La biblioteca ha cambiado porque cambiaron las carpetas de música.
    fn on_watch(&mut self, ev: WatchEvent) -> Vec<Action> {
        match ev {
            WatchEvent::Changed(stats) => {
                self.info(watch_summary(&stats));
                // Solo se recargan las vistas de la biblioteca (no las de plugins o descargas).
                match self.view() {
                    View::Source(_)
                    | View::PluginResults { .. }
                    | View::PluginCollections { .. }
                    | View::Downloads => {
                        vec![]
                    }
                    _ => vec![self.reload()],
                }
            }
            WatchEvent::Error(msg) => {
                self.error(format!("vigilancia de carpetas: {msg}"));
                vec![]
            }
        }
    }

    /// Muestra las salidas de audio: la paleta con `device ` escrito (lista y autocompleta) y
    /// un toast con la que está en uso.
    fn show_devices(&mut self) {
        if self.devices.is_empty() {
            self.warn("No se encontraron salidas de audio");
            return;
        }
        if !self.device.is_empty() {
            self.info(format!("Salida actual: {}", self.device));
        }
        let mut p = PaletteState::default();
        p.input.set_text("device ");
        self.overlay = Some(Overlay::Palette(p));
    }

    fn on_scan(&mut self, ev: ScanEvent) -> Vec<Action> {
        match ev {
            ScanEvent::Started { total } => {
                self.scan = Some(ScanProgress {
                    done: 0,
                    total,
                    warnings: 0,
                });
                vec![]
            }
            ScanEvent::Progress { done, total, .. } => {
                let s = self.scan.get_or_insert_default();
                s.done = done;
                s.total = total;
                vec![]
            }
            ScanEvent::Warning { .. } => {
                self.scan.get_or_insert_default().warnings += 1;
                vec![]
            }
            ScanEvent::Finished(stats) => {
                self.scan = None;
                let mut msg = format!(
                    "Escaneo terminado: {} nuevas · {} actualizadas · {} eliminadas",
                    stats.added, stats.updated, stats.removed
                );
                if stats.failed > 0 {
                    msg += &format!(" · {} con errores", stats.failed);
                }
                if stats.cancelled {
                    msg = "Escaneo cancelado".into();
                }
                self.info(msg);
                vec![self.reload()]
            }
        }
    }

    // ---------------------------------------------------------------- operaciones

    fn quit(&mut self) -> Vec<Action> {
        self.quit = true;
        vec![Action::Quit]
    }

    pub fn reload(&self) -> Action {
        Action::Load {
            view: self.view().clone(),
            op: NavOp::Reload,
        }
    }

    fn page_of(&self, pane: Pane) -> usize {
        match pane {
            Pane::Queue => self.queue_page,
            _ => self.page,
        }
        .max(1)
    }

    fn move_selection(&mut self, delta: isize) -> Vec<Action> {
        self.move_pane(self.focus, delta)
    }

    fn move_pane(&mut self, pane: Pane, delta: isize) -> Vec<Action> {
        match pane {
            Pane::Sidebar => self.sidebar.move_by(delta, self.sidebar_len()),
            Pane::Main => self.list.move_by(delta, self.content.len()),
            Pane::Queue => self.queue_list.move_by(delta, self.queue.len()),
        }
        vec![]
    }

    fn scroll_pane(&mut self, pane: Pane, delta: isize) {
        match pane {
            Pane::Sidebar => self.sidebar.move_by(delta.signum(), self.sidebar_len()),
            Pane::Main => self.list.scroll(delta, self.content.len(), self.page),
            Pane::Queue => self.queue_list.scroll(delta, self.queue.len(), self.queue_page),
        }
    }

    fn open_root(&mut self, i: usize) -> Vec<Action> {
        let Some((_, view)) = ROOTS.get(i) else {
            return self.open_source(i - ROOTS.len());
        };
        self.root = i;
        self.search = None;
        vec![Action::Load {
            view: view.clone(),
            op: NavOp::Reset,
        }]
    }

    /// `Enter` (o doble clic) sobre el elemento seleccionado de `pane`.
    fn activate(&mut self, pane: Pane) -> Vec<Action> {
        match pane {
            Pane::Sidebar => {
                self.focus = Pane::Main;
                self.open_root(self.sidebar.selected)
            }
            Pane::Main => {
                let i = self.list.selected;
                match &self.content {
                    Content::Collections(_) => return self.activate_collection(),
                    Content::Downloads(_) => return self.activate_download(),
                    _ => {}
                }
                if let Content::Tracks(tracks) = &self.content {
                    if i >= tracks.len() {
                        return vec![];
                    }
                    self.queue.replace(tracks.clone(), i);
                    self.play_current()
                } else if let Some(view) = self.content.child(i) {
                    vec![Action::Load {
                        view,
                        op: NavOp::Push,
                    }]
                } else {
                    vec![]
                }
            }
            Pane::Queue => {
                if self.queue.jump(self.queue_list.selected).is_some() {
                    self.play_current()
                } else {
                    vec![]
                }
            }
        }
    }

    /// Vuelve a la vista anterior de la pila.
    fn back(&mut self) -> Vec<Action> {
        if self.nav.len() < 2 {
            return vec![];
        }
        vec![Action::Load {
            view: self.nav[self.nav.len() - 2].view.clone(),
            op: NavOp::Pop,
        }]
    }

    fn play_current(&mut self) -> Vec<Action> {
        let Some(track) = self.queue.current() else {
            return vec![];
        };
        match track.path.clone() {
            Some(path) => {
                self.awaiting_start = true;
                self.follow_current();
                vec![Action::Play(MediaLocator::File(path))]
            }
            None => self.resolve_current(),
        }
    }

    /// Reproduce una pista sola (sustituye la cola).
    pub fn play_now(&mut self, track: Track) -> Vec<Action> {
        self.queue.replace(vec![track], 0);
        self.play_current()
    }

    /// No se pudo empezar la pista pedida: se avisa y, si se estaba esperando a que
    /// empezara, se intenta con la siguiente.
    fn playback_failed(&mut self, msg: String) -> Vec<Action> {
        self.error(msg);
        if !std::mem::take(&mut self.awaiting_start) {
            return vec![];
        }
        self.player.status = PlaybackStatus::Stopped;
        if !self.queue.on_failed() {
            self.error("demasiadas pistas seguidas sin poder reproducirse; se para");
            return vec![];
        }
        if self.queue.next_manual().is_some() {
            self.play_current()
        } else {
            vec![]
        }
    }

    /// La selección de la cola sigue a la pista actual (si no se está usando la cola).
    fn follow_current(&mut self) {
        if self.focus != Pane::Queue
            && let Some(i) = self.queue.index()
        {
            self.queue_list.select(i, self.queue.len());
        }
    }

    fn toggle_pause(&mut self) -> Vec<Action> {
        if self.player.status != PlaybackStatus::Stopped {
            return vec![Action::TogglePause];
        }
        if self.queue.current().is_some() {
            self.play_current()
        } else if matches!(self.content, Content::Tracks(_)) {
            self.activate(Pane::Main)
        } else {
            vec![]
        }
    }

    fn next(&mut self) -> Vec<Action> {
        if self.queue.next_manual().is_some() {
            self.play_current()
        } else {
            self.info("No hay más pistas en la cola");
            vec![]
        }
    }

    fn prev(&mut self) -> Vec<Action> {
        let playing = self.player.status != PlaybackStatus::Stopped;
        if playing && self.player.position >= RESTART_THRESHOLD {
            return vec![Action::Seek(Duration::ZERO)];
        }
        if self.queue.back().is_some() {
            self.play_current()
        } else if playing {
            vec![Action::Seek(Duration::ZERO)]
        } else {
            vec![]
        }
    }

    fn seek_relative(&mut self, delta_ms: i64) -> Vec<Action> {
        if self.player.status == PlaybackStatus::Stopped {
            vec![]
        } else {
            vec![Action::SeekRelative(delta_ms)]
        }
    }

    fn change_volume(&mut self, delta: f32) -> Vec<Action> {
        self.set_volume(self.player.volume + delta)
    }

    fn set_volume(&mut self, v: f32) -> Vec<Action> {
        // Se redondea a pasos del 1 % para que ±5 % dé valores redondos.
        let v = ((v * 100.0).round() / 100.0).clamp(0.0, VOLUME_MAX);
        self.player.volume = v;
        vec![Action::Volume(v)]
    }

    fn toggle_sort(&mut self, col: Column) {
        if self.playlist_open().is_some() {
            self.info("Las playlists se muestran en su orden (J/K para cambiarlo)");
            return;
        }
        let asc = match self.sort {
            Some((c, asc)) if c == col => !asc,
            _ => true,
        };
        let key = self.content.key(self.list.selected);
        if sort_content(&mut self.content, col, asc) {
            self.sort = Some((col, asc));
            let i = key.and_then(|k| self.content.position(&k)).unwrap_or(0);
            self.list.select(i, self.content.len());
        }
    }

    // ---------------------------------------------------------------- cola y playlists

    fn toggle_shuffle(&mut self) -> Vec<Action> {
        self.set_shuffle(!self.queue.shuffle())
    }

    pub fn set_shuffle(&mut self, on: bool) -> Vec<Action> {
        self.queue.set_shuffle(on);
        self.follow_current();
        self.info(if on { "Aleatorio: sí" } else { "Aleatorio: no" });
        vec![Action::SaveQueue]
    }

    fn cycle_repeat(&mut self) -> Vec<Action> {
        self.set_repeat(self.queue.repeat().cycle())
    }

    pub fn set_repeat(&mut self, repeat: Repeat) -> Vec<Action> {
        self.queue.set_repeat(repeat);
        self.info(match repeat {
            Repeat::Off => "Repetir: no",
            Repeat::All => "Repetir: toda la cola",
            Repeat::One => "Repetir: una pista",
        });
        vec![Action::SaveQueue]
    }

    /// Playlist abierta en el panel principal.
    pub fn playlist_open(&self) -> Option<PlaylistId> {
        match self.view() {
            View::PlaylistTracks(id, _) => Some(*id),
            _ => None,
        }
    }

    /// Playlist sobre la que actúan los comandos: la abierta o la seleccionada en la lista
    /// de playlists.
    pub fn selected_playlist(&self) -> Option<(PlaylistId, String)> {
        if let View::PlaylistTracks(id, name) = self.view() {
            return Some((*id, name.clone()));
        }
        match &self.content {
            Content::Playlists(v) => v.get(self.list.selected).map(|p| (p.id, p.name.clone())),
            _ => None,
        }
    }

    /// Lo seleccionado como colección: una pista (de la lista o de la cola) o la vista hija
    /// de la fila (artista, álbum, género, año, playlist).
    fn selection(&self) -> Option<Selection> {
        match self.focus {
            Pane::Queue => self
                .queue
                .get(self.queue_list.selected)
                .map(|t| Selection::Track(Box::new(t.clone()))),
            Pane::Main => match &self.content {
                Content::Tracks(v) => v
                    .get(self.list.selected)
                    .map(|t| Selection::Track(Box::new(t.clone()))),
                c => c.child(self.list.selected).map(Selection::Collection),
            },
            Pane::Sidebar => None,
        }
    }

    /// `a`: añade la pista o la colección seleccionada a la cola.
    fn enqueue_selected(&mut self) -> Vec<Action> {
        match self.selection() {
            Some(Selection::Track(t)) if self.focus != Pane::Queue => {
                self.info(format!("Añadida a la cola: {}", t.display_title()));
                self.queue.append(vec![*t]);
                vec![]
            }
            Some(Selection::Collection(view)) => vec![Action::Collect {
                view,
                then: CollectThen::Append,
            }],
            _ => vec![],
        }
    }

    /// `A`: reproduce en orden aleatorio la colección seleccionada (o la lista visible).
    fn play_selected_shuffled(&mut self) -> Vec<Action> {
        if self.focus != Pane::Main {
            return vec![];
        }
        if let Content::Tracks(v) = &self.content {
            if v.is_empty() {
                return vec![];
            }
            self.queue.replace_shuffled(v.clone());
            return self.play_current();
        }
        match self.content.child(self.list.selected) {
            Some(view) => vec![Action::Collect {
                view,
                then: CollectThen::PlayShuffled,
            }],
            None => vec![],
        }
    }

    /// Destino para `playlist-add`: las pistas seleccionadas o la colección.
    pub fn add_selection_to_playlist(&mut self, name: &str) -> Result<Vec<Action>, String> {
        match self.selection() {
            Some(Selection::Track(t)) => Ok(vec![Action::PlaylistAdd {
                name: name.to_owned(),
                tracks: vec![t.id],
            }]),
            Some(Selection::Collection(View::PlaylistTracks(id, _)))
                if self.playlists.iter().any(|p| p.id == id && p.name == name) =>
            {
                Err("no se puede añadir una playlist a sí misma".into())
            }
            Some(Selection::Collection(view)) => Ok(vec![Action::Collect {
                view,
                then: CollectThen::AddToPlaylist(name.to_owned()),
            }]),
            None => Err("selecciona una pista o una colección".into()),
        }
    }

    /// `J` / `K`: mueve la fila seleccionada de la cola o de la playlist abierta.
    fn move_selected(&mut self, delta: isize) -> Vec<Action> {
        let (pane, from, len) = match self.focus {
            Pane::Queue => (Pane::Queue, self.queue_list.selected, self.queue.len()),
            Pane::Main if self.playlist_open().is_some() => {
                (Pane::Main, self.list.selected, self.content.len())
            }
            _ => return vec![],
        };
        let to = from.saturating_add_signed(delta);
        if to >= len || to == from {
            return vec![];
        }
        self.drop_row(RowDrag { pane, from, over: to })
    }

    /// Termina un reordenado (teclado o arrastre).
    fn drop_row(&mut self, d: RowDrag) -> Vec<Action> {
        match d.pane {
            Pane::Queue => {
                if self.queue.move_item(d.from, d.over) {
                    self.queue_list.select(d.over, self.queue.len());
                }
                vec![]
            }
            Pane::Main => {
                let Some(id) = self.playlist_open() else {
                    return vec![];
                };
                let Content::Tracks(v) = &mut self.content else {
                    return vec![];
                };
                if d.from >= v.len() || d.over >= v.len() {
                    return vec![];
                }
                let t = v.remove(d.from);
                v.insert(d.over, t);
                self.list.select(d.over, v.len());
                vec![Action::PlaylistMove {
                    id,
                    from: d.from,
                    to: d.over,
                }]
            }
            Pane::Sidebar => vec![],
        }
    }

    /// Arrastrando una fila: marca el destino y desplaza la lista en los bordes.
    fn drag_over(&mut self, y: u16, target: Option<HitTarget>) {
        let Some(mut d) = self.drag else {
            return;
        };
        match (d.pane, target) {
            (Pane::Queue, Some(HitTarget::QueueRow(j))) | (Pane::Main, Some(HitTarget::Row(j))) => d.over = j,
            (pane, _) => {
                // Fuera de las filas: por encima o por debajo del panel, se desplaza.
                if let Some(r) = self.hits.rect_of(HitTarget::Pane(pane)) {
                    let (len, list) = match pane {
                        Pane::Queue => (self.queue.len(), &mut self.queue_list),
                        _ => (self.content.len(), &mut self.list),
                    };
                    if y <= r.y + 1 {
                        d.over = d.over.saturating_sub(1);
                        list.select(d.over, len);
                    } else if y + 1 >= r.bottom() {
                        d.over = (d.over + 1).min(len.saturating_sub(1));
                        list.select(d.over, len);
                    }
                }
            }
        }
        self.drag = Some(d);
    }

    /// `x` / `Supr`: quita de la cola o de la playlist; sobre una playlist, la borra (con
    /// confirmación).
    fn remove_selected(&mut self) -> Vec<Action> {
        match self.focus {
            Pane::Queue => {
                if let Some(t) = self.queue.remove(self.queue_list.selected) {
                    self.queue_list.select(self.queue_list.selected, self.queue.len());
                    self.info(format!("Quitada de la cola: {}", t.display_title()));
                }
                vec![]
            }
            Pane::Main => {
                if *self.view() == View::Downloads {
                    return self.cancel_selected_download();
                }
                if let Some(id) = self.playlist_open() {
                    let i = self.list.selected;
                    if let Content::Tracks(v) = &mut self.content
                        && i < v.len()
                    {
                        v.remove(i);
                        self.list.select(i, v.len());
                        return vec![Action::PlaylistRemove { id, pos: i }];
                    }
                    return vec![];
                }
                if let Content::Playlists(v) = &self.content
                    && let Some(p) = v.get(self.list.selected)
                {
                    let msg = format!("¿Borrar la playlist «{}»? ({} pistas)", p.name, p.tracks);
                    let action = Action::PlaylistDelete(p.id);
                    self.confirm(msg, action);
                }
                vec![]
            }
            Pane::Sidebar => vec![],
        }
    }

    /// Texto de la barra de búsqueda, si está abierta.
    pub fn search_text(&self) -> Option<&str> {
        self.search.as_ref().map(|s| s.input.text())
    }

    /// Columnas antes del cursor de la barra de búsqueda.
    pub fn search_cursor(&self) -> Option<usize> {
        self.search.as_ref().map(|s| s.input.cursor_width())
    }
}

/// Lo seleccionado, como colección para la cola o una playlist.
enum Selection {
    Track(Box<Track>),
    Collection(View),
}

pub fn plural<'a>(n: usize, one: &'a str, many: &'a str) -> &'a str {
    if n == 1 { one } else { many }
}

/// Ordena una lista de pistas por `col`. Devuelve `false` si el contenido no son pistas.
fn sort_content(content: &mut Content, col: Column, asc: bool) -> bool {
    let Content::Tracks(tracks) = content else {
        return false;
    };
    let text = |t: &Track| -> String {
        match col {
            Column::Title => fold(&t.display_title()),
            Column::Artist => fold(t.display_artist()),
            Column::Album => fold(t.display_album()),
            _ => String::new(),
        }
    };
    let num = |t: &Track| -> Option<u64> {
        match col {
            Column::No => t
                .meta
                .track_no
                .map(|n| u64::from(t.meta.disc_no.unwrap_or(1)) * 10_000 + u64::from(n)),
            Column::Year => t.meta.year.map(|y| y.max(0) as u64),
            Column::Duration => t.meta.duration.map(|d| d.as_millis() as u64),
            _ => None,
        }
    };
    let numeric = matches!(col, Column::No | Column::Year | Column::Duration);
    tracks.sort_by(|a, b| {
        let ord = if numeric {
            // Los que no tienen valor, siempre al final.
            match (num(a), num(b)) {
                (Some(x), Some(y)) => x.cmp(&y),
                (Some(_), None) => return Ordering::Less,
                (None, Some(_)) => return Ordering::Greater,
                (None, None) => Ordering::Equal,
            }
        } else {
            text(a).cmp(&text(b))
        };
        if asc { ord } else { ord.reverse() }
    });
    true
}

#[cfg(test)]
mod tests;
