use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use play_core::AppDirs;
use tracing_subscriber::EnvFilter;

mod cli;
mod plugins;
mod tui;
mod util;

/// Reproductor de música para el terminal.
#[derive(Parser, Debug)]
#[command(version, about)]
struct Cli {
    /// Reproduce un fichero sin interfaz (modo de prueba del motor de audio).
    #[arg(long, value_name = "RUTA", conflicts_with = "url")]
    file: Option<PathBuf>,

    /// Reproduce un audio remoto por streaming (URL directa http/https), sin interfaz.
    #[arg(long, value_name = "URL")]
    url: Option<String>,

    /// Volumen inicial (0.0–1.5).
    #[arg(long, default_value_t = 1.0, global = true)]
    volume: f32,

    /// Salida de audio (nombre o parte de él; `play devices` las lista). Por defecto, la de
    /// `audio_device` en config.toml o la predeterminada del sistema.
    #[arg(long, value_name = "SALIDA", global = true)]
    device: Option<String>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Escanea carpetas de música y actualiza la biblioteca.
    Scan {
        /// Carpetas a escanear (por defecto, las de `music_dirs` en config.toml).
        #[arg(value_name = "CARPETA")]
        dirs: Vec<PathBuf>,
    },
    /// Busca en la biblioteca.
    ///
    /// Sintaxis: artist:queen album:"a night" year:1975..1980 -genre:pop bohemian.
    /// Campos: artist (a), albumartist (aa), album (al), title (t), genre (g), year (y), path (p).
    Search {
        /// Máximo de resultados que se muestran.
        #[arg(long, short = 'n', default_value_t = 50)]
        limit: usize,
        /// Reproduce el primer resultado.
        #[arg(long)]
        play: bool,
        /// Consulta (las palabras sueltas se buscan de forma difusa). Las opciones van antes.
        #[arg(value_name = "CONSULTA", trailing_var_arg = true, allow_hyphen_values = true)]
        query: Vec<String>,
    },
    /// Lista las salidas de audio (* = la predeterminada del sistema).
    Devices,
    /// Imprime los atajos de teclado activos en formato keymap.toml (sirve de plantilla).
    Keys,
    /// Lista los plugins y su estado (o busca en uno).
    Plugins {
        #[command(subcommand)]
        action: Option<PluginsCommand>,
    },
}

#[derive(Subcommand, Debug)]
enum PluginsCommand {
    /// Busca en un plugin.
    Search {
        /// Máximo de resultados.
        #[arg(long, short = 'n', default_value_t = 20)]
        limit: u32,
        /// Nombre del plugin.
        plugin: String,
        #[arg(value_name = "CONSULTA", required = true, trailing_var_arg = true)]
        query: Vec<String>,
    },
    /// Pide a un plugin de dónde sale el audio de una pista (y opcionalmente lo reproduce).
    Resolve {
        /// Reproduce el resultado.
        #[arg(long)]
        play: bool,
        plugin: String,
        /// URI de la pista (p. ej. `yt:ID`).
        uri: String,
    },
    /// Descarga una pista con un plugin y la añade a la biblioteca.
    Download {
        /// Carpeta de destino (por defecto, `download_dir` de config.toml).
        #[arg(long, value_name = "CARPETA")]
        dest: Option<PathBuf>,
        /// Formato (`opus`, `m4a`, `mp3`, `flac` o `best`; por defecto, `download_format`).
        #[arg(long)]
        format: Option<String>,
        plugin: String,
        uri: String,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    let dirs = AppDirs::new()?;
    dirs.ensure()?;
    let log_dir = dirs.logs_dir();

    // Los logs van siempre a fichero: escribir en stdout rompería la TUI.
    let appender = tracing_appender::rolling::daily(&log_dir, "play.log");
    let (writer, _guard) = tracing_appender::non_blocking(appender);
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_env("PLAY_LOG").unwrap_or_else(|_| EnvFilter::new("info")))
        .with_writer(writer)
        .with_ansi(false)
        .init();

    tracing::info!(version = env!("CARGO_PKG_VERSION"), "play arrancado");

    let config_device = play_core::Config::load(&dirs.config_file())
        .ok()
        .and_then(|c| c.audio_device);
    let out = cli::Output {
        volume: cli.volume,
        device: cli.device.clone().or_else(|| config_device.clone()),
    };
    match cli.command {
        Some(Command::Devices) => cli::devices(out.device.as_deref()),
        Some(Command::Scan { dirs: roots }) => cli::scan(&dirs, roots),
        Some(Command::Search { query, limit, play }) => {
            cli::search(&dirs, &query.join(" "), limit, play.then_some(&out))
        }
        Some(Command::Keys) => {
            let (keymap, warnings) = tui::keymap::Keymap::load(&dirs.keymap_file());
            for w in warnings {
                eprintln!("aviso: {w}");
            }
            print!("{}", keymap.to_toml());
            Ok(())
        }
        Some(Command::Plugins { action: None }) => cli::plugins(&dirs),
        Some(Command::Plugins { action: Some(action) }) => match action {
            PluginsCommand::Search { limit, plugin, query } => {
                cli::plugin_search(&dirs, &plugin, &query.join(" "), limit)
            }
            PluginsCommand::Resolve { play, plugin, uri } => {
                cli::plugin_resolve(&dirs, &plugin, &uri, play.then_some(&out))
            }
            PluginsCommand::Download {
                dest,
                format,
                plugin,
                uri,
            } => cli::plugin_download(&dirs, &plugin, &uri, dest, format),
        },
        None => match (cli.file, cli.url) {
            (Some(path), _) => cli::play_file(&path, &out),
            (None, Some(url)) => cli::play_url(&url, &out),
            (None, None) => tui::run(&dirs, cli.volume, cli.device),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subcomandos() {
        let cli = Cli::try_parse_from(["play", "search", "-genre:pop", "artist:queen", "-x"]).unwrap();
        match cli.command {
            Some(Command::Search { query, limit, play }) => {
                assert_eq!(query, ["-genre:pop", "artist:queen", "-x"]);
                assert_eq!(limit, 50);
                assert!(!play);
            }
            other => panic!("{other:?}"),
        }
        let cli = Cli::try_parse_from(["play", "search", "--play", "-n", "5", "queen"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Search {
                limit: 5,
                play: true,
                ..
            })
        ));
        let cli = Cli::try_parse_from(["play", "scan", "a", "b"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Scan { dirs }) if dirs.len() == 2));
        let cli =
            Cli::try_parse_from(["play", "plugins", "search", "-n", "3", "echo", "hola", "mundo"]).unwrap();
        match cli.command {
            Some(Command::Plugins {
                action: Some(PluginsCommand::Search { limit, plugin, query }),
            }) => {
                assert_eq!((limit, plugin.as_str()), (3, "echo"));
                assert_eq!(query, ["hola", "mundo"]);
            }
            other => panic!("{other:?}"),
        }
        let cli = Cli::try_parse_from(["play", "plugins"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Plugins { action: None })));
        let cli = Cli::try_parse_from(["play", "--volume", "0.5"]).unwrap();
        assert!(cli.command.is_none() && cli.file.is_none() && cli.url.is_none());
        let cli = Cli::try_parse_from([
            "play", "plugins", "download", "--format", "mp3", "youtube", "yt:x",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Plugins {
                action: Some(PluginsCommand::Download { format: Some(f), .. })
            }) if f == "mp3"
        ));
        assert!(Cli::try_parse_from(["play", "--file", "a", "--url", "http://x"]).is_err());
    }
}
