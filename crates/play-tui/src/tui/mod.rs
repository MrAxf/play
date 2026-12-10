//! Interfaz de terminal: bucle de eventos y ejecución de las acciones de [`App`].

mod app;
mod cover;
mod event;
mod hit;
mod input;
pub(crate) mod keymap;
mod layout;
mod media;
mod theme;
mod toast;
mod ui;
mod view;
mod viz;

use std::collections::{HashMap, VecDeque};
use std::io::stdout;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, Sender, after, select, unbounded};
use play_audio::{AudioEngine, SampleTap, VOLUME_MAX};
use play_core::{
    AppDirs, Config, Library, LibraryWatcher, PlaylistId, QueueState, ScanEvent, Scanner, Track,
};
use play_plugin_host::PluginHost;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{DisableMouseCapture, EnableMouseCapture};
use ratatui::crossterm::execute;

pub(crate) use app::locator_for;
use app::{Action, App, DownloadConfig, Source, plural};
use event::AppEvent;
use theme::ThemeSet;
use viz::VizMode;

/// Eventos que se procesan de golpe antes de volver a dibujar.
const MAX_BATCH: usize = 256;
/// Intervalo mínimo entre eventos de progreso del escaneo.
const SCAN_PROGRESS_EVERY: Duration = Duration::from_millis(80);
/// Clave de `settings` donde se guarda la cola.
const QUEUE_KEY: &str = "queue";

/// Abre la interfaz.
pub fn run(dirs: &AppDirs, volume: f32, device: Option<String>) -> Result<()> {
    let config_path = dirs.config_file();
    let config = Config::load_or_create(&config_path)?;
    let lib = Library::open(&dirs.library_db())?;
    let device = device.or_else(|| config.audio_device.clone());
    let (engine, player_rx) = AudioEngine::spawn(device).context("no se pudo iniciar el audio")?;
    let volume = volume.clamp(0.0, VOLUME_MAX);
    engine.set_volume(volume)?;

    let (tx, rx) = unbounded();
    event::spawn_player_forwarder(player_rx, tx.clone());

    let mut app = App::new(volume, config_path.display().to_string());
    apply_settings(&mut app, dirs, &config);
    let (keymap, warnings) = keymap::Keymap::load(&dirs.keymap_file());
    app.keymap = keymap;
    for w in warnings {
        tracing::warn!("{w}");
        app.warn(w);
    }
    let host = start_plugins(&mut app, dirs, &config, &tx);
    let mut rt = Runtime {
        host,
        tap: engine.tap(),
        covers: cover::CoverLoader::spawn(dirs.covers_cache(), tx.clone())
            .map_err(|e| tracing::error!(error = %e, "no se pudo iniciar el cargador de carátulas"))
            .ok(),
        lib,
        engine,
        config,
        db_path: dirs.library_db(),
        playlists_dir: dirs.playlists_dir(),
        tx: tx.clone(),
        scan_cancel: None,
        watcher: None,
        media: None,
        media_cover: MediaCover::default(),
        covers_dir: dirs.covers_cache(),
    };
    if rt.config.media_keys {
        rt.media = media::MediaKeys::spawn(tx.clone());
    }
    let first = app.initial_load();
    rt.dispatch(&mut app, vec![first, Action::ListDevices { show: false }]);
    rt.restore_queue(&mut app);
    if let Ok(list) = rt.lib.playlists() {
        app.playlists = list;
    }
    if rt.config.scan_on_start {
        rt.start_scan(&mut app, false);
    }
    rt.start_watch();

    let mut terminal = init_terminal()?;
    // Antes de leer la entrada: la consulta de gráficos espera la respuesta del terminal.
    app.cover.picker = Some(cover::picker_for(&rt.config.covers));
    let actions = app.cover_actions();
    rt.dispatch(&mut app, actions);
    event::spawn_input_reader(tx);
    let res = main_loop(&mut terminal, &mut app, &mut rt, &rx);
    restore_terminal();
    rt.save_queue(&mut app);
    rt.shutdown(&app);
    res
}

/// Descubre y arranca los plugins; sus eventos llegan al canal de la aplicación.
fn start_plugins(
    app: &mut App,
    dirs: &AppDirs,
    config: &Config,
    tx: &Sender<AppEvent>,
) -> Option<PluginHost> {
    let (manifests, errors) = crate::plugins::discover(dirs, config);
    for e in errors {
        tracing::warn!("{e}");
        app.warn(e);
    }
    let tx = tx.clone();
    let host = crate::plugins::start(dirs, config, manifests, move |ev| {
        let _ = tx.send(AppEvent::Plugin(ev));
    })?;
    app.sources = host
        .plugins()
        .into_iter()
        .map(|p| Source {
            name: p.name,
            status: p.status,
        })
        .collect();
    Some(host)
}

/// Tema, visualizador y carátulas de `config.toml`.
fn apply_settings(app: &mut App, dirs: &AppDirs, config: &Config) {
    let (themes, errors) = ThemeSet::load(&dirs.themes_dir());
    app.themes = themes;
    for e in errors {
        tracing::warn!("{e}");
        app.warn(e);
    }
    if let Err(e) = app.set_theme(&config.theme) {
        app.error(format!("{e}; se usa «{}»", theme::DEFAULT));
    }
    match VizMode::parse(&config.visualizer) {
        Some(m) => app.viz.mode = m,
        None => app.error(format!(
            "visualizer = «{}» no es válido (bars, mirror, wave u off)",
            config.visualizer
        )),
    }
    app.covers = config.covers != "off";
    app.downloads.config = DownloadConfig {
        dir: config.downloads_dir(),
        format: config.download_format.clone(),
        concurrency: config.download_concurrency.max(1) as usize,
    };
}

fn init_terminal() -> Result<DefaultTerminal> {
    // ratatui instala un hook que restaura el terminal; este (que se ejecuta después) desactiva
    // además la captura del ratón.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), DisableMouseCapture);
        hook(info);
    }));
    let terminal = ratatui::try_init().context("no se pudo preparar el terminal")?;
    execute!(stdout(), EnableMouseCapture).context("no se pudo activar el ratón")?;
    Ok(terminal)
}

fn restore_terminal() {
    let _ = execute!(stdout(), DisableMouseCapture);
    ratatui::restore();
}

fn main_loop(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    rt: &mut Runtime,
    rx: &Receiver<AppEvent>,
) -> Result<()> {
    let mut next_tick = Instant::now();
    let mut last_feed = Instant::now();
    while !app.quit {
        // El visualizador se alimenta justo antes de dibujar.
        let now = Instant::now();
        if app.viz.visible() {
            let dt = now.saturating_duration_since(last_feed).as_secs_f32();
            rt.tap.snapshot(app.viz.sample_buf());
            app.viz.feed_buffered(rt.tap.sample_rate(), dt);
        }
        last_feed = now;
        terminal.draw(|f| ui::render(app, f))?;
        let now = Instant::now();
        if next_tick <= now {
            next_tick = now + app.frame_interval();
        }
        let first = select! {
            recv(rx) -> ev => ev.context("canal de eventos cerrado")?,
            recv(after(next_tick.saturating_duration_since(now))) -> _ => {
                next_tick = Instant::now() + app.frame_interval();
                AppEvent::Tick
            }
        };
        let mut ev = Some(first);
        let mut n = 0;
        while let Some(e) = ev {
            let actions = app.update(e, Instant::now());
            rt.dispatch(app, actions);
            n += 1;
            ev = if n < MAX_BATCH && !app.quit {
                rx.try_recv().ok()
            } else {
                None
            };
        }
        rt.update_media(app);
    }
    Ok(())
}

/// Ejecuta las acciones: audio, biblioteca y escaneo.
struct Runtime {
    host: Option<PluginHost>,
    lib: Library,
    tap: SampleTap,
    covers: Option<cover::CoverLoader>,
    engine: AudioEngine,
    config: Config,
    db_path: PathBuf,
    /// Destino por defecto de las playlists exportadas.
    playlists_dir: PathBuf,
    tx: Sender<AppEvent>,
    scan_cancel: Option<Arc<AtomicBool>>,
    /// Vigilancia de las carpetas de música (si `watch = true`).
    watcher: Option<LibraryWatcher>,
    /// Teclas multimedia y panel de medios del sistema (si `media_keys = true`).
    media: Option<media::MediaKeys>,
    media_cover: MediaCover,
    covers_dir: PathBuf,
}

/// Carátula que se manda al panel de medios para la pista actual.
#[derive(Debug, Default)]
struct MediaCover {
    id: Option<play_core::TrackId>,
    url: Option<String>,
    since: Option<Instant>,
    /// Ya se sabe (o se ha dejado de buscar).
    done: bool,
}

/// Tiempo que se espera a que la carátula de la pista llegue a la caché.
const MEDIA_COVER_WAIT: Duration = Duration::from_secs(10);

impl Runtime {
    fn dispatch(&mut self, app: &mut App, actions: Vec<Action>) {
        // Una acción puede generar otras (cargar una colección → reproducirla).
        let mut pending: VecDeque<Action> = actions.into();
        while let Some(action) = pending.pop_front() {
            let res = match action {
                Action::Load { view, op } => {
                    let loaded = match view {
                        view::View::Downloads => Ok(app.downloads_content()),
                        _ => view.load(&self.lib),
                    };
                    match loaded {
                        Ok(content) => {
                            app.apply_loaded(view, op, content);
                            if let Ok(n) = self.lib.count() {
                                app.track_count = n;
                            }
                        }
                        Err(e) => app.load_failed(e.to_string()),
                    }
                    Ok(())
                }
                Action::Play(locator) => self.engine.play(locator),
                Action::PlayTrack(id) => {
                    match self.lib.track(id) {
                        Ok(Some(t)) => pending.extend(app.play_now(t)),
                        Ok(None) => app.error("la pista ya no está en la biblioteca"),
                        Err(e) => app.error(e.to_string()),
                    }
                    Ok(())
                }
                Action::TogglePause => self.engine.toggle_pause(),
                Action::Seek(pos) => self.engine.seek(pos),
                Action::SeekRelative(ms) => self.engine.seek_relative(ms),
                Action::Volume(v) => self.engine.set_volume(v),
                Action::Rescan => {
                    self.start_scan(app, true);
                    // Se relee config.toml: las carpetas o `watch` pueden haber cambiado.
                    self.start_watch();
                    Ok(())
                }
                Action::LoadCover(id, path) => {
                    if let Some(c) = &self.covers {
                        c.request(id, cover::CoverSource::File(path));
                    }
                    Ok(())
                }
                Action::LoadThumbnail(id) => {
                    match (&self.covers, self.lib.thumbnail(id)) {
                        (Some(c), Ok(Some(url))) => c.request(id, cover::CoverSource::Url(url)),
                        _ => app.cover.loaded(id, None),
                    }
                    Ok(())
                }
                Action::SaveSettings => {
                    self.save_settings(app);
                    Ok(())
                }
                Action::SetDevice(name) => {
                    self.save_device(app, name.clone());
                    self.engine.set_device(name)
                }
                Action::ListDevices { show } => {
                    let tx = self.tx.clone();
                    // Enumerar las salidas puede tardar: en otro hilo.
                    std::thread::Builder::new()
                        .name("play-devices".into())
                        .spawn(move || {
                            let list = play_audio::output_devices().unwrap_or_else(|e| {
                                tracing::warn!(error = %e, "no se pudieron enumerar las salidas");
                                Vec::new()
                            });
                            let _ = tx.send(AppEvent::Devices { list, show });
                        })
                        .map(|_| ())
                        .map_err(|e| play_audio::AudioError::Device(e.to_string()))
                }
                Action::Collect { view, then } => {
                    match view.tracks(&self.lib) {
                        Ok(tracks) => pending.extend(app.apply_collected(tracks, then)),
                        Err(e) => app.error(e.to_string()),
                    }
                    Ok(())
                }
                Action::SaveQueue => {
                    self.save_queue(app);
                    Ok(())
                }
                Action::PluginCall { plugin, call, tag } => {
                    let res = match &self.host {
                        Some(h) => h.call(&plugin, call, tag).map_err(|e| e.to_string()),
                        None => Err(format!("no hay ningún plugin «{plugin}»")),
                    };
                    if let Err(e) = res {
                        pending.extend(app.plugin_call_failed(tag, e));
                    }
                    Ok(())
                }
                Action::PluginCancel { plugin, job } => {
                    if let Some(Err(e)) = self.host.as_ref().map(|h| h.cancel(&plugin, job)) {
                        app.error(e.to_string());
                    }
                    Ok(())
                }
                Action::PluginRestart(name) => {
                    match self.host.as_ref().map(|h| h.restart(&name)) {
                        Some(Ok(())) => app.info(format!("Reiniciando {name}…")),
                        Some(Err(e)) => app.error(e.to_string()),
                        None => app.error(format!("no hay ningún plugin «{name}»")),
                    }
                    Ok(())
                }
                Action::StoreRemote {
                    plugin,
                    query,
                    items,
                    op,
                } => {
                    match self.lib.upsert_remote(&plugin, &items) {
                        Ok(tracks) => {
                            if tracks.is_empty() {
                                app.info(format!("{plugin}: sin resultados para «{query}»"));
                            }
                            let ids = tracks.iter().map(|t| t.id).collect();
                            let view = view::View::PluginResults { plugin, query, ids };
                            app.apply_loaded(view, op, view::Content::Tracks(tracks));
                        }
                        Err(e) => app.error(e.to_string()),
                    }
                    Ok(())
                }
                Action::IndexFile(path) => {
                    match self.lib.index_file(&path) {
                        Ok(t) => {
                            app.info(format!("Añadida a la biblioteca: {}", t.display_title()));
                            pending.push_back(app.reload());
                        }
                        Err(e) => app.error(format!("no se pudo indexar: {e}")),
                    }
                    Ok(())
                }
                Action::LinkDownload { remote, path } => {
                    match self.lib.link_download(remote, &path) {
                        Ok(local) => pending.extend(app.download_linked(remote, local)),
                        Err(e) => app.error(format!("descargada, pero no se pudo indexar: {e}")),
                    }
                    Ok(())
                }
                Action::Quit => Ok(()),
                other => {
                    pending.extend(self.playlist_action(app, other));
                    Ok(())
                }
            };
            if let Err(e) = res {
                tracing::error!(error = %e, "error del motor de audio");
                app.error(format!("audio: {e}"));
            }
        }
    }

    /// Operaciones con playlists. Tras cada una se refresca la lista de playlists de `App`.
    fn playlist_action(&mut self, app: &mut App, action: Action) -> Vec<Action> {
        let lib = &mut self.lib;
        let res: play_core::Result<Option<String>> = match action {
            Action::PlaylistAdd { name, tracks } => (|| {
                let (id, created) = match lib.playlist_by_name(&name)? {
                    Some(p) => (p.id, false),
                    None => (lib.create_playlist(&name)?, true),
                };
                lib.add_to_playlist(id, &tracks)?;
                let n = tracks.len();
                let what = plural(n, "pista añadida", "pistas añadidas");
                Ok(Some(if created {
                    format!("Playlist «{name}» creada: {n} {what}")
                } else {
                    format!("{n} {what} a «{name}»")
                }))
            })(),
            Action::PlaylistCreate(name) => lib
                .create_playlist(&name)
                .map(|_| Some(format!("Playlist «{}» creada", name.trim()))),
            Action::PlaylistRename { id, name } => lib
                .rename_playlist(id, &name)
                .map(|_| Some(format!("Playlist renombrada a «{}»", name.trim()))),
            Action::PlaylistDelete(id) => {
                let name = lib
                    .playlist(id)
                    .ok()
                    .flatten()
                    .map(|p| p.name)
                    .unwrap_or_default();
                lib.delete_playlist(id)
                    .map(|_| Some(format!("Playlist «{name}» borrada")))
            }
            Action::PlaylistMove { id, from, to } => lib.move_in_playlist(id, from, to).map(|_| None),
            Action::PlaylistRemove { id, pos } => lib.remove_from_playlist(id, &[pos]).map(|_| None),
            Action::PlaylistImport(file) => {
                let name = file
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Importada".into());
                lib.import_m3u(&file, &name).map(|r| {
                    let mut msg = format!("Importada «{}»: {} pistas", r.name, r.matched);
                    if !r.missing.is_empty() {
                        msg += &format!(", {} no encontradas", r.missing.len());
                        for m in &r.missing {
                            tracing::warn!(entrada = %m, "pista de la playlist no encontrada");
                        }
                    }
                    Some(msg)
                })
            }
            Action::PlaylistExport { id, dest } => export(lib, &self.playlists_dir, id, dest)
                .map(|path| Some(format!("Exportada a {}", path.display()))),
            other => {
                tracing::error!(?other, "acción inesperada");
                Ok(None)
            }
        };
        match res {
            Ok(msg) => {
                if let Some(msg) = msg {
                    app.info(msg);
                }
            }
            Err(e) => {
                app.error(e.to_string());
                return vec![];
            }
        }
        match self.lib.playlists() {
            Ok(list) => app.playlists_changed(list),
            Err(e) => {
                app.error(e.to_string());
                vec![]
            }
        }
    }

    /// Reconstruye la cola guardada (sin reproducir).
    fn restore_queue(&mut self, app: &mut App) {
        let text = match self.lib.setting(QUEUE_KEY) {
            Ok(Some(t)) => t,
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(error = %e, "no se pudo leer la cola guardada");
                return;
            }
        };
        let state: QueueState = match text.parse() {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(error = %e, "cola guardada no válida");
                return;
            }
        };
        // Locales y de plugins, todas de una vez.
        let all: HashMap<i64, Track> = self
            .lib
            .tracks_by_ids(&state.ids)
            .unwrap_or_default()
            .into_iter()
            .map(|t| (t.id, t))
            .collect();
        app.queue.restore(&state, |id| all.get(&id).cloned());
        if let Some(i) = app.queue.index() {
            app.queue_list.select(i, app.queue.len());
        }
        // La carátula se pide después, cuando ya se sabe cómo dibujarla.
    }

    fn save_queue(&mut self, app: &mut App) {
        let text = app.queue.snapshot().to_string();
        if let Err(e) = self.lib.set_setting(QUEUE_KEY, &text) {
            tracing::error!(error = %e, "no se pudo guardar la cola");
            app.error(format!("no se pudo guardar la cola: {e}"));
        }
    }

    /// Guarda los ajustes visuales en `config.toml`, releyéndolo antes para no pisar lo que el
    /// usuario haya editado mientras tanto.
    fn save_settings(&mut self, app: &mut App) {
        let path = std::path::Path::new(&app.config_path);
        if let Ok(c) = Config::load(path) {
            self.config = c;
        }
        self.config.theme = app.theme.name.clone();
        self.config.visualizer = app.viz.mode.name().into();
        if !app.covers {
            self.config.covers = "off".into();
        } else if self.config.covers == "off" {
            self.config.covers = "auto".into();
        }
        if let Err(e) = self.config.save(path) {
            app.error(format!("no se pudo guardar la configuración: {e}"));
        }
    }

    /// Escanea `music_dirs` en un hilo con su propia conexión a la biblioteca.
    /// Publica en el panel de medios del sistema lo que suena.
    fn update_media(&mut self, app: &App) {
        if self.media.is_none() {
            return;
        }
        let info = media::MediaInfo::from_app(app).map(|mut i| {
            i.cover_url = self.media_cover_url(app);
            i
        });
        if let Some(m) = &mut self.media {
            m.update(info, Instant::now());
        }
    }

    /// La carátula de la pista actual para el panel de medios: la de la caché de carátulas
    /// (cuando el cargador la haya guardado) o la miniatura de un plugin.
    fn media_cover_url(&mut self, app: &App) -> Option<String> {
        let t = app.current_track()?;
        let now = Instant::now();
        if self.media_cover.id != Some(t.id) {
            self.media_cover = MediaCover {
                id: Some(t.id),
                since: Some(now),
                ..Default::default()
            };
        }
        let mc = &mut self.media_cover;
        if !mc.done {
            match (&t.path, &t.uri) {
                (Some(path), _) if t.meta.has_cover => {
                    let cached =
                        cover::cached_path(&self.covers_dir, &cover::CoverSource::File(path.clone()));
                    if cached.exists() {
                        mc.url = Some(media::file_url(&cached));
                        mc.done = true;
                    } else if mc.since.is_some_and(|s| now.duration_since(s) > MEDIA_COVER_WAIT) {
                        mc.done = true;
                    }
                }
                (None, Some(_)) => {
                    mc.url = self.lib.thumbnail(t.id).ok().flatten();
                    mc.done = true;
                }
                _ => mc.done = true,
            }
        }
        mc.url.clone()
    }

    /// (Re)empieza a vigilar las carpetas de música según la configuración.
    fn start_watch(&mut self) {
        self.watcher = None;
        if !self.config.watch || self.config.music_dirs.is_empty() {
            return;
        }
        let tx = self.tx.clone();
        match LibraryWatcher::spawn(
            &self.config.music_dirs,
            &self.config.extensions,
            &self.db_path,
            move |ev| {
                let _ = tx.send(AppEvent::Watch(ev));
            },
        ) {
            Ok((w, warnings)) => {
                for w in warnings {
                    tracing::warn!("{w}");
                }
                self.watcher = Some(w);
            }
            Err(e) => tracing::warn!(error = %e, "no se vigilan las carpetas de música"),
        }
    }

    /// Guarda la salida elegida en `config.toml` (releyéndolo antes, por si se editó a mano).
    fn save_device(&mut self, app: &mut App, name: Option<String>) {
        let path = std::path::Path::new(&app.config_path);
        if let Ok(c) = Config::load(path) {
            self.config = c;
        }
        self.config.audio_device = name;
        if let Err(e) = self.config.save(path) {
            app.error(format!("no se pudo guardar la configuración: {e}"));
        }
    }

    fn start_scan(&mut self, app: &mut App, explicit: bool) {
        if app.scan.is_some() {
            app.info("Ya hay un escaneo en marcha");
            return;
        }
        // Se relee la configuración por si el usuario acaba de editar music_dirs.
        if explicit && let Ok(c) = Config::load(std::path::Path::new(&app.config_path)) {
            self.config = c;
        }
        let roots = self.config.music_dirs.clone();
        if roots.is_empty() {
            if explicit {
                app.error(format!("No hay carpetas en music_dirs ({})", app.config_path));
            }
            return;
        }
        let scanner = Scanner::new(&self.config.extensions);
        self.scan_cancel = Some(scanner.cancel_handle());
        app.scan = Some(Default::default());
        let tx = self.tx.clone();
        let db = self.db_path.clone();
        let spawned = std::thread::Builder::new()
            .name("play-scan".into())
            .spawn(move || {
                let res = Library::open(&db).and_then(|mut lib| {
                    let mut last = None::<Instant>;
                    scanner.scan(&mut lib, &roots, |ev| {
                        if let ScanEvent::Progress { done, total, .. } = &ev {
                            let recent = last.is_some_and(|t| t.elapsed() < SCAN_PROGRESS_EVERY);
                            if recent && done != total {
                                return;
                            }
                            last = Some(Instant::now());
                        }
                        let _ = tx.send(AppEvent::Scan(ev));
                    })
                });
                if let Err(e) = res {
                    tracing::error!(error = %e, "escaneo fallido");
                    let _ = tx.send(AppEvent::ScanFailed(e.to_string()));
                }
            });
        if let Err(e) = spawned {
            app.scan = None;
            app.error(format!("no se pudo iniciar el escaneo: {e}"));
        }
    }

    fn shutdown(&mut self, app: &App) {
        // Si el escaneo sigue, se cancela (no borra nada a medias).
        if let Some(c) = &self.scan_cancel {
            c.store(true, Ordering::Relaxed);
        }
        let _ = self.engine.stop();
        if let Some(mut h) = self.host.take() {
            h.shutdown();
        }
        // Las pistas de plugins que no están en la cola ni en ninguna playlist sobran.
        let keep: Vec<_> = app.queue.iter().map(|t| t.id).collect();
        match self.lib.prune_remote(&keep) {
            Ok(n) if n > 0 => tracing::info!(n, "pistas de plugins sin usar borradas"),
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "no se pudieron limpiar las pistas de plugins"),
        }
    }
}

/// Exporta una playlist a `dest` o, si no se da, a `<dir>/<nombre>.m3u8`.
fn export(lib: &Library, dir: &Path, id: PlaylistId, dest: Option<PathBuf>) -> play_core::Result<PathBuf> {
    let dest = match dest {
        Some(d) if d.extension().is_none() && !d.is_dir() => d.with_extension("m3u8"),
        Some(d) if d.is_dir() => d.join(format!("{}.m3u8", file_name_for(lib, id))),
        Some(d) => d,
        None => dir.join(format!("{}.m3u8", file_name_for(lib, id))),
    };
    lib.export_m3u(id, &dest)
}

/// Nombre de fichero seguro a partir del nombre de la playlist.
fn file_name_for(lib: &Library, id: PlaylistId) -> String {
    let name = lib
        .playlist(id)
        .ok()
        .flatten()
        .map(|p| p.name)
        .unwrap_or_else(|| "playlist".into());
    name.chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect()
}

/// Datos de prueba compartidos por los tests de la interfaz.
#[cfg(test)]
pub(crate) mod fixtures {
    use std::time::Duration;

    use play_core::{Track, TrackMeta};

    pub fn track(id: i64, title: &str, artist: &str, album: &str, no: u32, secs: u64) -> Track {
        Track {
            id,
            path: Some(format!("/musica/{artist}/{album}/{no:02}.flac").into()),
            uri: None,
            source: "local".into(),
            meta: TrackMeta {
                title: Some(title.into()),
                artist: Some(artist.into()),
                album: Some(album.into()),
                year: Some(1975),
                track_no: Some(no),
                duration: Some(Duration::from_secs(secs)),
                ..Default::default()
            },
            added_at: 0,
        }
    }

    pub fn tracks() -> Vec<Track> {
        vec![
            track(1, "Death on Two Legs", "Queen", "A Night at the Opera", 1, 223),
            track(
                2,
                "Lazing on a Sunday Afternoon",
                "Queen",
                "A Night at the Opera",
                2,
                68,
            ),
            track(3, "Bohemian Rhapsody", "Queen", "A Night at the Opera", 11, 355),
            track(4, "Human Behaviour", "Björk", "Debut", 1, 252),
            track(5, "Canción sin álbum", "Los Raros", "Rarezas", 7, 181),
        ]
    }
}
