//! `play-yt`: plugin de YouTube para play, sobre yt-dlp y ffmpeg.
//!
//! - `search`: vídeos (`ytsearchN:`) o playlists (`kind = collection`); una URL se abre con
//!   `browse`.
//! - `browse`: playlists (`ytpl:ID`), canales y cualquier URL que entienda yt-dlp.
//! - `resolve`: URL directa del mejor audio (Opus si hay), con caché hasta que caduca.
//! - `download`: extrae el audio con metadatos limpios y carátula cuadrada incrustada.
//!
//! `[config]` de `plugin.toml` (todo opcional): `yt_dlp` y `ffmpeg` (rutas a los programas),
//! `cookies_from_browser` (p. ej. `"firefox"`, para vídeos con restricción de edad) y
//! `search_limit`.

mod progress;
mod uri;
mod ytdlp;

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::Mutex;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use play_plugin_sdk::proto::*;
use play_plugin_sdk::{Context, Plugin};
use serde_json::Value;

use crate::progress::Line;
use crate::uri::Target;
use crate::ytdlp::{Resolved, Runner};

/// Margen con el que se da por caducada una URL resuelta.
const EXPIRY_MARGIN: u64 = 5 * 60;
/// Espera máxima a que YouTube sirva una URL (`available_at`); el host corta a los 30 s.
const MAX_AVAILABLE_WAIT: Duration = Duration::from_secs(20);
/// Máximo de elementos al abrir una playlist o un canal.
const BROWSE_LIMIT: u32 = 500;
/// Cada cuánto se mira si han cancelado una descarga.
const CANCEL_POLL: Duration = Duration::from_millis(200);

struct Settings {
    runner: Runner,
    search_limit: Option<u32>,
    cache_dir: PathBuf,
}

#[derive(Default)]
struct YouTube {
    settings: Mutex<Option<Settings>>,
    /// `id → (resultado, caduca en s Unix)`.
    resolved: Mutex<HashMap<String, (Resolved, u64)>>,
    /// Procesos de descargas en curso (para matarlos al cancelar o al salir).
    children: Mutex<HashMap<u64, u32>>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Cuánto falta para `available_at` (con medio segundo de margen), con tope.
fn available_wait(available_at: Option<u64>, now: Duration) -> Option<Duration> {
    let at = Duration::from_secs(available_at?) + Duration::from_millis(500);
    at.checked_sub(now)
        .filter(|d| !d.is_zero())
        .map(|d| d.min(MAX_AVAILABLE_WAIT))
}

/// En vídeos con anuncio YouTube da 403 hasta que «pasa» el anuncio: se espera a entonces.
fn wait_available(available_at: Option<u64>, ctx: &Context) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    if let Some(wait) = available_wait(available_at, now) {
        ctx.log(
            LogLevel::Debug,
            format!("esperando {:.1} s a que YouTube sirva el audio", wait.as_secs_f32()),
        );
        thread::sleep(wait);
    }
}

fn install_hint() -> &'static str {
    if cfg!(windows) {
        "instálalo con `winget install yt-dlp.yt-dlp` (trae ffmpeg) o `scoop install yt-dlp ffmpeg`"
    } else if cfg!(target_os = "macos") {
        "instálalo con `brew install yt-dlp ffmpeg`"
    } else {
        "instálalo con el gestor de paquetes (o `pipx install yt-dlp`) junto con ffmpeg"
    }
}

/// Comprueba que un programa arranca con `arg` y devuelve la primera línea de su salida.
fn probe(program: &OsString, arg: &str) -> Option<String> {
    let mut cmd = std::process::Command::new(program);
    cmd.arg(arg).stdin(Stdio::null());
    ytdlp::no_window(&mut cmd);
    let out = cmd.output().ok().filter(|o| o.status.success())?;
    Some(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string(),
    )
}

impl YouTube {
    fn settings<T>(&self, f: impl FnOnce(&Settings) -> T) -> Result<T, RpcError> {
        let guard = self.settings.lock().unwrap();
        let s = guard
            .as_ref()
            .ok_or_else(|| RpcError::internal("el plugin no está inicializado"))?;
        Ok(f(s))
    }

    fn runner(&self) -> Result<Runner, RpcError> {
        self.settings(|s| s.runner.clone())
    }

    fn listing(&self, target: &Target, limit: u32) -> Result<(String, Vec<Item>), RpcError> {
        let end = limit.to_string();
        let url = target.url();
        let mut args = vec!["--flat-playlist", "-J", "--playlist-end", end.as_str()];
        if matches!(target, Target::Video(_)) {
            args.push("--no-playlist");
        }
        args.push(&url);
        Ok(ytdlp::parse_listing(&self.runner()?.json(&args)?))
    }

    fn kill(&self, job: u64) {
        if let Some(pid) = self.children.lock().unwrap().remove(&job) {
            kill_tree(pid);
        }
    }
}

/// Mata un proceso y sus hijos (yt-dlp lanza ffmpeg).
fn kill_tree(pid: u32) {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = std::process::Command::new("taskkill");
        c.args(["/T", "/F", "/PID", &pid.to_string()]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        // yt-dlp se lanza en su propio grupo de procesos: se mata el grupo entero.
        let mut c = std::process::Command::new("kill");
        c.args(["-KILL", "--", &format!("-{pid}")]);
        c
    };
    ytdlp::no_window(&mut cmd);
    let _ = cmd.stdout(Stdio::null()).stderr(Stdio::null()).status();
}

/// Argumentos de formato y conversión para `download` según el formato pedido.
fn format_args(format: &str) -> Result<Vec<&'static str>, RpcError> {
    Ok(match format {
        "opus" => vec![
            "-f",
            "bestaudio[acodec=opus]/bestaudio",
            "-x",
            "--audio-format",
            "opus",
        ],
        "m4a" => vec![
            "-f",
            "bestaudio[ext=m4a]/bestaudio",
            "-x",
            "--audio-format",
            "m4a",
        ],
        "mp3" => vec![
            "-f",
            "bestaudio",
            "-x",
            "--audio-format",
            "mp3",
            "--audio-quality",
            "0",
        ],
        "flac" => vec!["-f", "bestaudio", "-x", "--audio-format", "flac"],
        "best" => vec!["-f", "bestaudio", "-x"],
        other => {
            return Err(RpcError::invalid_params(format!(
                "formato de descarga desconocido: {other} (opus, m4a, mp3, flac o best)"
            )));
        }
    })
}

/// Metadatos limpios: artista del título «Artista - Título» o del canal (sin « - Topic»),
/// título sin «(Official Video)» y similares, y sin género (es la categoría del vídeo) ni
/// descripción.
const METADATA_ARGS: &[&str] = &[
    "--embed-metadata",
    "--embed-thumbnail",
    "--convert-thumbnails",
    "jpg",
    // Carátula cuadrada (las miniaturas son 16:9).
    "--ppa",
    "ThumbnailsConvertor+ffmpeg_o:-vf crop=ih:ih",
    "--parse-metadata",
    "%(artist,channel,uploader)s:%(meta_artist)s",
    "--parse-metadata",
    "title:%(meta_artist)s - %(meta_title)s",
    "--replace-in-metadata",
    "meta_artist",
    " - Topic$",
    "",
    "--replace-in-metadata",
    "meta_title",
    r"\s*[\(\[][^\)\]]*(Official|Oficial|Lyric|Audio|Video|Vídeo|Visualizer|HD|4K)[^\)\]]*[\)\]]",
    "",
    "--parse-metadata",
    ":(?P<meta_genre>)",
    "--parse-metadata",
    ":(?P<meta_synopsis>)",
    "--parse-metadata",
    ":(?P<meta_description>)",
];

/// Escapa `%` para usar una ruta dentro de una plantilla de salida de yt-dlp.
fn template_path(p: &Path) -> String {
    p.display().to_string().replace('%', "%%")
}

impl Plugin for YouTube {
    fn initialize(&self, p: InitializeParams, ctx: &Context) -> Result<InitializeResult, RpcError> {
        let cfg = &p.config;
        let get = |k: &str| cfg.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
        let program: OsString = get("yt_dlp").unwrap_or("yt-dlp").into();
        let Some(version) = probe(&program, "--version") else {
            return Err(RpcError::missing_dependency(format!(
                "falta yt-dlp: {}",
                install_hint()
            )));
        };
        // `ffmpeg` puede ser el ejecutable o su carpeta (como `--ffmpeg-location`).
        let ffmpeg: OsString = match get("ffmpeg") {
            Some(p) if Path::new(p).is_dir() => Path::new(p).join("ffmpeg").into(),
            Some(p) => p.into(),
            None => "ffmpeg".into(),
        };
        if probe(&ffmpeg, "-version").is_none() {
            return Err(RpcError::missing_dependency(format!(
                "falta ffmpeg (lo necesita yt-dlp para extraer el audio): {}",
                install_hint()
            )));
        }
        let mut runner = Runner::new(program);
        if let Some(path) = get("ffmpeg") {
            runner.base_args.extend(["--ffmpeg-location".into(), path.into()]);
        }
        if let Some(browser) = get("cookies_from_browser") {
            runner
                .base_args
                .extend(["--cookies-from-browser".into(), browser.into()]);
        }
        let search_limit = cfg
            .get("search_limit")
            .and_then(Value::as_u64)
            .map(|n| n.clamp(1, 100) as u32);
        *self.settings.lock().unwrap() = Some(Settings {
            runner,
            search_limit,
            cache_dir: p.cache_dir,
        });
        ctx.log(LogLevel::Info, format!("yt-dlp {version}"));
        Ok(InitializeResult {
            name: "youtube".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            capabilities: Capability::ALL.to_vec(),
        })
    }

    fn search(&self, p: SearchParams, ctx: &Context) -> Result<SearchResult, RpcError> {
        let query = p.query.trim();
        if query.is_empty() {
            return Ok(SearchResult { items: Vec::new() });
        }
        if uri::is_url(query) {
            let items = self.browse(BrowseParams { uri: query.into() }, ctx)?.items;
            return Ok(SearchResult { items });
        }
        // `search_limit` en la config manda sobre lo que pida el host.
        let limit = self
            .settings(|s| s.search_limit)?
            .unwrap_or(p.limit)
            .clamp(1, 100);
        let target = match p.kind {
            SearchKind::Collection => Target::Page(format!(
                // `sp` = filtro «Playlists» (codificado dos veces: yt-dlp lo decodifica).
                "https://www.youtube.com/results?search_query={}&sp=EgIQAw%253D%253D",
                uri::encode_query(query)
            )),
            SearchKind::Track | SearchKind::Any => Target::Page(format!("ytsearch{limit}:{query}")),
        };
        let (_, items) = self.listing(&target, limit)?;
        Ok(SearchResult { items })
    }

    fn browse(&self, p: BrowseParams, _ctx: &Context) -> Result<BrowseResult, RpcError> {
        let target = uri::parse(&p.uri)
            .ok_or_else(|| RpcError::invalid_params(format!("no es un uri de YouTube: {}", p.uri)))?;
        let (title, items) = self.listing(&target, BROWSE_LIMIT)?;
        Ok(BrowseResult { title, items })
    }

    fn resolve(&self, p: ResolveParams, ctx: &Context) -> Result<ResolveResult, RpcError> {
        let Some(Target::Video(id)) = uri::parse(&p.uri) else {
            return Err(RpcError::invalid_params(format!("no es un vídeo: {}", p.uri)));
        };
        let cached = self
            .resolved
            .lock()
            .unwrap()
            .get(&id)
            .filter(|(_, expires)| *expires > now_secs() + EXPIRY_MARGIN)
            .map(|(r, _)| r.clone());
        let r = match cached {
            Some(r) => r,
            None => {
                let url = uri::video_url(&id);
                let v = self.runner()?.json(&[
                    "--no-playlist",
                    "-f",
                    "bestaudio[acodec=opus]/bestaudio",
                    "--print",
                    "%(.{url,ext,http_headers,protocol,available_at})j",
                    &url,
                ])?;
                let r = ytdlp::parse_resolve(&v)?;
                // Sin `expire` se cachea una hora.
                let expires = ytdlp::expire_of(&r.result.url).unwrap_or(now_secs() + 3600);
                self.resolved.lock().unwrap().insert(id, (r.clone(), expires));
                r
            }
        };
        wait_available(r.available_at, ctx);
        Ok(r.result)
    }

    fn download(&self, p: DownloadParams, ctx: &Context) -> Result<DownloadResult, RpcError> {
        let Some(Target::Video(id)) = uri::parse(&p.uri) else {
            return Err(RpcError::invalid_params(format!("no es un vídeo: {}", p.uri)));
        };
        let format = p.format.as_deref().unwrap_or("opus");
        let (runner, cache_dir) = self.settings(|s| (s.runner.clone(), s.cache_dir.clone()))?;
        let tmp = cache_dir.join(format!("job-{}", p.job));
        std::fs::create_dir_all(&p.dest_dir)
            .map_err(|e| RpcError::internal(format!("{}: {e}", p.dest_dir.display())))?;
        let output = format!(
            "{}/%(meta_artist,artist,channel,uploader)s/%(meta_title,title)s.%(ext)s",
            template_path(&p.dest_dir)
        );
        let temp = format!("temp:{}", template_path(&tmp));

        let mut cmd = runner.command();
        cmd.args(format_args(format)?)
            .args(METADATA_ARGS)
            .args(["-o", &output, "-P", &temp])
            .args([
                "--newline",
                "--progress",
                "--progress-template",
                progress::TEMPLATE,
            ])
            .args(["--print", "after_move:filepath", "--no-simulate", "--no-playlist"])
            .arg(uri::video_url(&id))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        ctx.progress(p.job, Some(0.0), Some("empezando"));
        let mut child = cmd
            .spawn()
            .map_err(|e| RpcError::internal(format!("no se pudo lanzar yt-dlp: {e}")))?;
        self.children.lock().unwrap().insert(p.job, child.id());

        let result = self.follow(&mut child, p.job, ctx);
        self.children.lock().unwrap().remove(&p.job);
        let _ = std::fs::remove_dir_all(&tmp);
        let path = result?;
        Ok(DownloadResult { path })
    }

    fn shutdown(&self) {
        let jobs: Vec<u64> = self.children.lock().unwrap().keys().copied().collect();
        for job in jobs {
            self.kill(job);
        }
    }
}

impl YouTube {
    /// Sigue la salida de una descarga hasta que termina o la cancelan.
    fn follow(&self, child: &mut Child, job: u64, ctx: &Context) -> Result<PathBuf, RpcError> {
        let (tx, rx) = mpsc::channel();
        let stdout = child.stdout.take().expect("stdout en pipe");
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut stderr = child.stderr.take().expect("stderr en pipe");
        let errors = thread::spawn(move || {
            let mut s = String::new();
            let _ = stderr.read_to_string(&mut s);
            s
        });

        let mut path = None;
        let mut processing = false;
        loop {
            if ctx.is_cancelled(job) {
                self.kill(job);
                let _ = child.wait();
                return Err(RpcError::cancelled());
            }
            match rx.recv_timeout(CANCEL_POLL) {
                Ok(line) => match progress::parse(&line) {
                    Some(Line::Progress { done, total }) => {
                        let pct = progress::percent(done, total);
                        if total.is_some_and(|t| done >= t) {
                            if !processing {
                                processing = true;
                                ctx.progress(job, Some(progress::DOWNLOAD_SHARE), Some("procesando"));
                            }
                        } else {
                            ctx.progress(job, pct, Some("descargando"));
                        }
                    }
                    Some(Line::Path(p)) => path = Some(PathBuf::from(p)),
                    None => {}
                },
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        let status = child
            .wait()
            .map_err(|e| RpcError::internal(format!("yt-dlp: {e}")))?;
        let stderr = errors.join().unwrap_or_default();
        if ctx.is_cancelled(job) {
            return Err(RpcError::cancelled());
        }
        if !status.success() {
            return Err(RpcError::internal(ytdlp::error_message(&stderr)));
        }
        let path = path
            .filter(|p| p.is_file())
            .ok_or_else(|| RpcError::internal("yt-dlp terminó pero no dijo dónde dejó el fichero"))?;
        ctx.progress(job, Some(100.0), Some("terminado"));
        Ok(path)
    }
}

fn main() -> std::io::Result<()> {
    play_plugin_sdk::run(YouTube::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatos_de_descarga() {
        assert!(format_args("opus").unwrap().contains(&"opus"));
        assert!(!format_args("best").unwrap().contains(&"--audio-format"));
        assert!(format_args("wav").is_err());
    }

    #[test]
    fn espera_a_que_la_url_este_disponible() {
        let now = Duration::from_secs(1000);
        assert_eq!(available_wait(None, now), None);
        assert_eq!(available_wait(Some(900), now), None);
        assert_eq!(available_wait(Some(1004), now), Some(Duration::from_millis(4500)));
        assert_eq!(available_wait(Some(5000), now), Some(MAX_AVAILABLE_WAIT));
    }

    #[test]
    fn rutas_en_plantillas() {
        assert_eq!(template_path(Path::new("/m/100% hits")), "/m/100%% hits");
    }
}
