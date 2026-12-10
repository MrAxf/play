//! Subcomandos sin interfaz: `scan`, `search`, `plugins`, `--file` y `--url`.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use crossbeam_channel::{Receiver, select, unbounded};
use play_audio::{AudioEngine, MediaLocator, PlayerEvent, RemoteMedia, SampleTap};
use play_core::{AppDirs, Config, Library, ScanEvent, Scanner, Track};
use play_plugin_host::proto::{DownloadParams, ResolveParams, SearchKind, SearchParams};
use play_plugin_host::{Call, HostEvent, Manifest, PluginHost, PluginStatus, Reply};

use crate::util::{fmt_dur, fmt_opt, pad, truncate};

pub fn scan(dirs: &AppDirs, roots: Vec<PathBuf>) -> Result<()> {
    let config_path = dirs.config_file();
    let config = Config::load_or_create(&config_path)?;
    let roots = if roots.is_empty() {
        config.music_dirs.clone()
    } else {
        roots
    };
    if roots.is_empty() {
        bail!(
            "no hay carpetas que escanear: pásalas como argumento o añádelas a music_dirs en {}",
            config_path.display()
        );
    }
    for r in &roots {
        println!("escaneando {}", r.display());
    }

    let mut lib = Library::open(&dirs.library_db())?;
    let started = Instant::now();
    let mut last_print: Option<Instant> = None;
    let mut on_line = false; // hay una línea de progreso sin terminar
    let stats = Scanner::new(&config.extensions).scan(&mut lib, &roots, |ev| match ev {
        ScanEvent::Started { total } => println!("{total} ficheros de audio"),
        ScanEvent::Progress { done, total, path } => {
            if done == total || last_print.is_none_or(|t| t.elapsed() >= Duration::from_millis(100)) {
                last_print = Some(Instant::now());
                let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
                print!("\r\x1b[2K[{done}/{total}] {}", truncate(&name, 60));
                std::io::stdout().flush().ok();
                on_line = true;
            }
        }
        ScanEvent::Warning { path, msg } => {
            if std::mem::take(&mut on_line) {
                println!();
            }
            eprintln!("aviso: {}: {msg}", path.display());
        }
        ScanEvent::Finished(_) => {
            if std::mem::take(&mut on_line) {
                println!();
            }
        }
    })?;

    println!(
        "añadidas {} · actualizadas {} · sin cambios {} · eliminadas {} · con errores {} — {} pistas en la biblioteca ({:.1} s)",
        stats.added,
        stats.updated,
        stats.unchanged,
        stats.removed,
        stats.failed,
        lib.count()?,
        started.elapsed().as_secs_f64()
    );
    Ok(())
}

/// Volumen y salida de audio de la reproducción sin interfaz.
#[derive(Debug, Clone)]
pub struct Output {
    pub volume: f32,
    pub device: Option<String>,
}

/// `play devices`: las salidas de audio.
pub fn devices(config_device: Option<&str>) -> Result<()> {
    let list = play_audio::output_devices().context("no se pudieron enumerar las salidas de audio")?;
    if list.is_empty() {
        println!("no hay salidas de audio");
    }
    let names: Vec<&str> = list.iter().map(|d| d.name.as_str()).collect();
    let chosen = config_device.and_then(|w| play_audio::find_device(&names, w));
    for (i, d) in list.iter().enumerate() {
        let mark = if d.is_default { "*" } else { " " };
        let note = if chosen == Some(i) {
            "  ← audio_device"
        } else {
            ""
        };
        println!("{mark} {}{note}", d.name);
    }
    if let (Some(w), None) = (config_device, chosen) {
        println!("\naviso: audio_device = «{w}» no coincide con ninguna; se usa la predeterminada (*)");
    }
    Ok(())
}

pub fn search(dirs: &AppDirs, query: &str, limit: usize, play: Option<&Output>) -> Result<()> {
    let lib = Library::open(&dirs.library_db())?;
    if lib.count()? == 0 {
        bail!("la biblioteca está vacía: ejecuta antes `play scan [CARPETA...]`");
    }
    let results = lib.search(query)?;
    if results.is_empty() {
        println!("sin resultados");
        return Ok(());
    }
    print_tracks(&results[..results.len().min(limit)]);
    if results.len() > limit {
        println!(
            "… {} resultados (se muestran {limit}; usa --limit)",
            results.len()
        );
    } else {
        println!("{} resultados", results.len());
    }

    if let Some(out) = play {
        let path = results[0]
            .path
            .as_deref()
            .context("el primer resultado no es un fichero local")?;
        return play_file(path, out);
    }
    Ok(())
}

fn print_tracks(tracks: &[Track]) {
    const W_ARTIST: usize = 24;
    const W_ALBUM: usize = 28;
    const W_TITLE: usize = 40;
    println!(
        "{}  {}  {:>4}  {}  {:>5}",
        pad("ARTISTA", W_ARTIST),
        pad("ÁLBUM", W_ALBUM),
        "Nº",
        pad("TÍTULO", W_TITLE),
        "DUR."
    );
    for t in tracks {
        let no = match (t.meta.disc_no, t.meta.track_no) {
            (Some(d), Some(n)) if d > 1 => format!("{d}.{n:02}"),
            (_, Some(n)) => n.to_string(),
            _ => String::new(),
        };
        println!(
            "{}  {}  {:>4}  {}  {:>5}",
            pad(t.display_artist(), W_ARTIST),
            pad(t.display_album(), W_ALBUM),
            no,
            pad(&t.display_title(), W_TITLE),
            fmt_opt(t.meta.duration)
        );
    }
}

/// Órdenes que se pueden escribir mientras suena.
enum Input {
    TogglePause,
    SeekTo(f64),
    Forward,
    Back,
    Volume(f32),
    Quit,
    Help,
    Unknown,
}

fn parse_input(line: &str) -> Input {
    let mut parts = line.split_whitespace();
    let cmd = parts.next().unwrap_or("");
    let arg = parts.next();
    match (cmd, arg) {
        ("p", _) => Input::TogglePause,
        ("f", _) => Input::Forward,
        ("b", _) => Input::Back,
        ("q", _) => Input::Quit,
        ("?" | "h", _) => Input::Help,
        ("s", Some(a)) => a.parse().map(Input::SeekTo).unwrap_or_else(|_| Input::Unknown),
        ("v", Some(a)) => a.parse().map(Input::Volume).unwrap_or_else(|_| Input::Unknown),
        _ => Input::Unknown,
    }
}

const HELP: &str =
    "órdenes (+ Enter): p pausa/reanudar · f/b ±5 s · s <seg> saltar · v <0-1.5> volumen · q salir";

pub fn play_file(path: &Path, out: &Output) -> Result<()> {
    if !path.is_file() {
        bail!("no existe el fichero {}", path.display());
    }
    play(MediaLocator::File(path.to_path_buf()), out)
}

/// `play --url`: reproduce un audio remoto por streaming.
pub fn play_url(url: &str, out: &Output) -> Result<()> {
    play(MediaLocator::Url(RemoteMedia::new(url)), out)
}

/// Reproduce sin interfaz, con órdenes por stdin.
fn play(locator: MediaLocator, out: &Output) -> Result<()> {
    let (engine, events) = AudioEngine::spawn(out.device.clone()).context("no se pudo iniciar el audio")?;
    engine.set_volume(out.volume)?;
    engine.play(locator)?;

    let input = spawn_stdin_reader();
    let tap = engine.tap();
    println!("{HELP}");

    loop {
        select! {
            recv(events) -> ev => match ev.context("el motor de audio se ha detenido")? {
                PlayerEvent::Loading(locator) => println!("… cargando {locator}"),
                PlayerEvent::Started { locator, duration } => {
                    println!("▶ {locator} ({})", fmt_opt(duration));
                }
                PlayerEvent::Position(pos) => {
                    let st = engine.state();
                    print!("\r{} / {}  vol {:>3.0}%  nivel {}   ",
                        fmt_dur(pos), fmt_opt(st.duration), st.volume * 100.0, level_meter(&tap));
                    std::io::stdout().flush().ok();
                }
                PlayerEvent::Paused => println!("\n⏸ en pausa"),
                PlayerEvent::Resumed => println!("\n▶ reanudado"),
                PlayerEvent::VolumeChanged(v) => println!("\nvolumen {:.0}%", v * 100.0),
                PlayerEvent::DeviceChanged(name) => println!("salida: {name}"),
                PlayerEvent::DeviceLost(name) => {
                    println!("\nse ha desconectado {name}; se usa la salida predeterminada");
                }
                PlayerEvent::Stopped => break,
                PlayerEvent::TrackEnded => {
                    println!("\n■ fin de la pista");
                    break;
                }
                PlayerEvent::Error(e) => {
                    let st = engine.state();
                    eprintln!("\nerror: {e}");
                    if st.status == play_audio::PlaybackStatus::Stopped {
                        bail!("no se pudo reproducir");
                    }
                }
            },
            recv(input) -> line => {
                let Ok(line) = line else { break }; // stdin cerrado
                match parse_input(&line) {
                    Input::TogglePause => engine.toggle_pause()?,
                    Input::Forward => engine.seek_relative(5_000)?,
                    Input::Back => engine.seek_relative(-5_000)?,
                    Input::SeekTo(s) if s >= 0.0 && s.is_finite() => engine.seek(Duration::from_secs_f64(s))?,
                    Input::Volume(v) => engine.set_volume(v)?,
                    Input::Quit => break,
                    Input::Help => println!("\n{HELP}"),
                    Input::SeekTo(_) | Input::Unknown => {
                        if !line.trim().is_empty() {
                            println!("\n¿«{}»? {HELP}", line.trim());
                        }
                    }
                }
            }
        }
    }
    engine.stop().ok();
    println!();
    Ok(())
}

fn spawn_stdin_reader() -> Receiver<String> {
    let (tx, rx) = unbounded();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

/// Medidor de nivel (RMS de los últimos ~46 ms) para comprobar que el tap recibe audio.
fn level_meter(tap: &SampleTap) -> String {
    let mut buf = [0.0f32; 2048];
    tap.snapshot(&mut buf);
    let rms = (buf.iter().map(|s| s * s).sum::<f32>() / buf.len() as f32).sqrt();
    let db = 20.0 * rms.max(1e-6).log10();
    // -60 dB → vacío, 0 dB → lleno.
    let filled = (((db + 60.0) / 60.0).clamp(0.0, 1.0) * 20.0).round() as usize;
    format!("{}{}", "█".repeat(filled), "·".repeat(20 - filled))
}

/// Espera máxima a que los plugins terminen de arrancar en la CLI.
const PLUGIN_START_WAIT: Duration = Duration::from_secs(15);

/// Arranca los plugins activos y espera a que cada uno esté listo o haya fallado.
fn start_plugins(
    dirs: &AppDirs,
    config: &Config,
) -> Result<(Vec<Manifest>, Option<PluginHost>, Receiver<HostEvent>)> {
    let (manifests, errors) = crate::plugins::discover(dirs, config);
    for e in errors {
        eprintln!("aviso: {e}");
    }
    let (tx, rx) = unbounded();
    let host = crate::plugins::start(dirs, config, manifests.clone(), move |ev| {
        let _ = tx.send(ev);
    });
    if let Some(h) = &host {
        let deadline = Instant::now() + PLUGIN_START_WAIT;
        let settled = |h: &PluginHost| {
            h.plugins().iter().all(|p| {
                matches!(
                    p.status,
                    PluginStatus::Ready(_) | PluginStatus::Failed(_) | PluginStatus::Stopped
                )
            })
        };
        while !settled(h) && rx.recv_deadline(deadline).is_ok() {}
    }
    Ok((manifests, host, rx))
}

/// `play plugins`: lista los plugins encontrados y su estado.
pub fn plugins(dirs: &AppDirs) -> Result<()> {
    let config = Config::load_or_create(&dirs.config_file())?;
    let (manifests, host, _rx) = start_plugins(dirs, &config)?;
    println!("carpetas de plugins:");
    for d in crate::plugins::plugin_dirs(dirs, &config) {
        let note = if d.is_dir() { "" } else { " (no existe)" };
        println!("  {}{note}", d.display());
    }
    if manifests.is_empty() {
        println!("no hay plugins: cada uno va en <carpeta>/<nombre>/plugin.toml");
        return Ok(());
    }
    println!();
    for m in &manifests {
        let info = host.as_ref().and_then(|h| h.info(&m.name));
        let (state, caps, version) = match &info {
            Some(i) => {
                let version = match &i.status {
                    PluginStatus::Ready(r) => format!(" {}", r.version),
                    _ => String::new(),
                };
                let caps: Vec<_> = i.capabilities.iter().map(|c| c.method()).collect();
                (i.status.describe(), caps.join(", "), version)
            }
            None => ("desactivado".into(), String::new(), String::new()),
        };
        println!("{}{version} — {state}", m.name);
        if !caps.is_empty() {
            println!("  capacidades: {caps}");
        }
        if m.file().is_file() {
            println!("  manifiesto:  {}", m.file().display());
        } else {
            println!("  manifiesto:  incluido en play");
        }
        println!("  comando:     {}", m.resolve_command().display());
    }
    Ok(())
}

/// Arranca los plugins, hace una petición a `plugin` y espera la respuesta (como mucho
/// `wait`; sin límite si es `None`). El progreso se escribe en stderr.
fn call_plugin(
    dirs: &AppDirs,
    plugin: &str,
    call: Call,
    wait: Option<Duration>,
) -> Result<(PluginHost, Reply)> {
    let config = Config::load_or_create(&dirs.config_file())?;
    let (_, host, rx) = start_plugins(dirs, &config)?;
    let host = host.context("no hay plugins activos")?;
    let info = host
        .info(plugin)
        .with_context(|| format!("no hay ningún plugin activo llamado «{plugin}»"))?;
    if !info.status.is_ready() {
        bail!("{plugin}: {}", info.status.describe());
    }
    host.call(plugin, call, 1)?;
    let deadline = wait.map(|w| Instant::now() + w);
    let mut progress_shown = false;
    let reply = loop {
        let ev = match deadline {
            Some(d) => rx.recv_deadline(d).ok(),
            None => rx.recv().ok(),
        };
        match ev {
            Some(HostEvent::Response { tag: 1, result, .. }) => {
                if progress_shown {
                    eprintln!();
                }
                break result?;
            }
            Some(HostEvent::Log { log, .. }) => eprintln!("{plugin}: {}", log.msg),
            Some(HostEvent::Progress { progress, .. }) => {
                let pct = progress.pct.map_or_else(|| "  ?".into(), |p| format!("{p:>3.0}"));
                eprint!("\r{pct} %  {:<30}", progress.msg.unwrap_or_default());
                std::io::stderr().flush().ok();
                progress_shown = true;
            }
            Some(_) => {}
            None => bail!("{plugin} no respondió"),
        }
    };
    Ok((host, reply))
}

/// `play plugins search <plugin> <consulta>`.
pub fn plugin_search(dirs: &AppDirs, plugin: &str, query: &str, limit: u32) -> Result<()> {
    let (kind, query) = match query.strip_prefix("playlist:") {
        Some(q) => (SearchKind::Collection, q.trim()),
        None => (SearchKind::Track, query),
    };
    let call = Call::Search(SearchParams {
        query: query.into(),
        kind,
        limit,
    });
    let (_host, reply) = call_plugin(dirs, plugin, call, Some(Duration::from_secs(60)))?;
    let Reply::Search(res) = reply else {
        bail!("respuesta inesperada de {plugin}");
    };
    if res.items.is_empty() {
        println!("sin resultados");
    }
    for (i, item) in res.items.iter().enumerate() {
        let artist = item.artist.as_deref().unwrap_or("");
        let dur = fmt_opt(item.duration_ms.map(Duration::from_millis));
        println!(
            "{:>3}. {}  {}  {:>6}  {}",
            i + 1,
            pad(&truncate(&item.title, 40), 40),
            pad(&truncate(artist, 24), 24),
            dur,
            item.uri
        );
    }
    Ok(())
}

/// `play plugins resolve <plugin> <uri> [--play]`: de dónde sale el audio de una pista.
pub fn plugin_resolve(dirs: &AppDirs, plugin: &str, uri: &str, play_out: Option<&Output>) -> Result<()> {
    let call = Call::Resolve(ResolveParams { uri: uri.into() });
    let (_host, reply) = call_plugin(dirs, plugin, call, Some(Duration::from_secs(60)))?;
    let Reply::Resolve(r) = reply else {
        bail!("respuesta inesperada de {plugin}");
    };
    println!("formato:   {}", r.format.as_deref().unwrap_or("?"));
    println!("cabeceras: {}", r.headers.len());
    println!("{}", r.url);
    match play_out {
        Some(out) => play(crate::tui::locator_for(r).map_err(anyhow::Error::msg)?, out),
        None => Ok(()),
    }
}

/// `play plugins download <plugin> <uri>`: descarga una pista y la añade a la biblioteca.
pub fn plugin_download(
    dirs: &AppDirs,
    plugin: &str,
    uri: &str,
    dest: Option<PathBuf>,
    format: Option<String>,
) -> Result<()> {
    let config = Config::load_or_create(&dirs.config_file())?;
    let dest = dest.unwrap_or_else(|| config.downloads_dir());
    let call = Call::Download(DownloadParams {
        uri: uri.into(),
        dest_dir: dest,
        job: 1,
        format: Some(format.unwrap_or_else(|| config.download_format.clone())),
    });
    let (_host, reply) = call_plugin(dirs, plugin, call, None)?;
    let Reply::Download(d) = reply else {
        bail!("respuesta inesperada de {plugin}");
    };
    println!("{}", d.path.display());
    let mut lib = Library::open(&dirs.library_db())?;
    let t = lib.index_file(&d.path)?;
    println!(
        "añadida a la biblioteca: {} — {}",
        t.display_artist(),
        t.display_title()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsea_ordenes() {
        assert!(matches!(parse_input("p"), Input::TogglePause));
        assert!(matches!(parse_input("s 61.5"), Input::SeekTo(s) if s == 61.5));
        assert!(matches!(parse_input("v 0.3"), Input::Volume(v) if v == 0.3));
        assert!(matches!(parse_input("v x"), Input::Unknown));
        assert!(matches!(parse_input("q"), Input::Quit));
    }
}
