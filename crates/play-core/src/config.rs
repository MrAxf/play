use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};

/// Extensiones que se indexan por defecto (todas las que decodifica `play-audio`).
pub const DEFAULT_EXTENSIONS: &[&str] = &[
    "flac", "mp3", "m4a", "mp4", "aac", "ogg", "oga", "opus", "webm", "mkv", "mka", "wav", "aif", "aiff",
];

/// Contenido de `config.toml`. Los campos que falten toman su valor por defecto.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Carpetas de música que se escanean.
    pub music_dirs: Vec<PathBuf>,
    /// Extensiones de fichero (sin punto, en minúsculas) que se indexan.
    pub extensions: Vec<String>,
    /// Reescanear las carpetas en segundo plano al abrir la interfaz.
    pub scan_on_start: bool,
    /// Tema de colores: uno incluido (`default`, `tokyo-night`, `gruvbox`, `catppuccin`) o el
    /// nombre de un fichero de `<config>/themes/<nombre>.toml`.
    pub theme: String,
    /// Modo del visualizador: `bars`, `mirror`, `wave` u `off`.
    pub visualizer: String,
    /// Carátulas: `auto` (detecta el protocolo del terminal), `sixel`, `kitty`, `iterm2`,
    /// `halfblocks` u `off`.
    pub covers: String,
    /// Carpetas extra donde buscar plugins (`<carpeta>/<plugin>/plugin.toml`), además de
    /// `<config>/plugins`.
    pub plugin_dirs: Vec<PathBuf>,
    /// Plugins que no se arrancan (por nombre).
    pub disabled_plugins: Vec<String>,
    /// Carpeta de las descargas de plugins. Por defecto `<primera carpeta de música>/YouTube`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_dir: Option<PathBuf>,
    /// Formato de audio de las descargas: `opus` (sin recodificar desde YouTube), `m4a`, `mp3`,
    /// `flac` o `best` (el original, sin convertir).
    pub download_format: String,
    /// Descargas simultáneas.
    pub download_concurrency: u32,
    /// Salida de audio (nombre o parte del nombre; `play devices` las lista). Sin valor, la
    /// predeterminada del sistema.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_device: Option<String>,
    /// Vigilar las carpetas de música y actualizar la biblioteca al momento.
    pub watch: bool,
    /// Teclas multimedia y panel de medios del sistema (SMTC, MPRIS).
    pub media_keys: bool,
}

impl Default for Config {
    fn default() -> Self {
        let music_dirs = directories::UserDirs::new()
            .and_then(|u| u.audio_dir().map(Path::to_path_buf))
            .into_iter()
            .collect();
        Self {
            music_dirs,
            extensions: DEFAULT_EXTENSIONS.iter().map(|e| e.to_string()).collect(),
            scan_on_start: true,
            theme: "default".into(),
            visualizer: "bars".into(),
            covers: "auto".into(),
            plugin_dirs: Vec::new(),
            disabled_plugins: Vec::new(),
            download_dir: None,
            download_format: "opus".into(),
            download_concurrency: 2,
            audio_device: None,
            watch: true,
            media_keys: true,
        }
    }
}

impl Config {
    /// Carpeta donde se guardan las descargas (ver [`Config::download_dir`]).
    pub fn downloads_dir(&self) -> PathBuf {
        if let Some(d) = &self.download_dir {
            return d.clone();
        }
        let base = self
            .music_dirs
            .first()
            .cloned()
            .or_else(|| directories::UserDirs::new().and_then(|u| u.audio_dir().map(Path::to_path_buf)));
        base.unwrap_or_else(|| PathBuf::from(".")).join("YouTube")
    }

    /// Lee la configuración; si el fichero no existe, devuelve la de por defecto.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).map_err(|msg| CoreError::Config {
                path: path.into(),
                msg,
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(CoreError::io(path, e)),
        }
    }

    /// Como [`Config::load`], pero si el fichero no existe lo crea con los valores por defecto
    /// para que el usuario tenga algo que editar.
    pub fn load_or_create(path: &Path) -> Result<Self> {
        if path.exists() {
            return Self::load(path);
        }
        let config = Self::default();
        config.save(path)?;
        Ok(config)
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let mut config: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        for ext in &mut config.extensions {
            *ext = ext.trim_start_matches('.').to_lowercase();
        }
        Ok(config)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| CoreError::io(dir, e))?;
        }
        let text = toml::to_string_pretty(self).map_err(|e| CoreError::Config {
            path: path.into(),
            msg: e.to_string(),
        })?;
        std::fs::write(path, text).map_err(|e| CoreError::io(path, e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn campos_ausentes_toman_el_valor_por_defecto() {
        let c = Config::parse("music_dirs = ['/musica']").unwrap();
        assert_eq!(c.music_dirs, vec![PathBuf::from("/musica")]);
        assert_eq!(c.extensions.len(), DEFAULT_EXTENSIONS.len());
        assert!(c.scan_on_start);
        // Un config.toml de antes de la fase 4 sigue cargando.
        assert_eq!(c.theme, "default");
        assert_eq!(c.visualizer, "bars");
        assert_eq!(c.covers, "auto");
        assert!(c.plugin_dirs.is_empty() && c.disabled_plugins.is_empty());
        // …y uno de antes de la fase 7.
        assert_eq!(c.download_dir, None);
        assert_eq!(c.downloads_dir(), PathBuf::from("/musica").join("YouTube"));
        assert_eq!(c.download_format, "opus");
        assert_eq!(c.download_concurrency, 2);
        // …y uno de antes de la fase 8.
        assert_eq!(c.audio_device, None);
        assert!(c.watch && c.media_keys);
    }

    #[test]
    fn normaliza_extensiones() {
        let c = Config::parse("extensions = ['.FLAC', 'Mp3']").unwrap();
        assert_eq!(c.extensions, ["flac", "mp3"]);
    }

    #[test]
    fn ida_y_vuelta() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/config.toml");
        let c = Config {
            music_dirs: vec!["/a".into(), "/b c".into()],
            extensions: vec!["flac".into()],
            scan_on_start: false,
            theme: "gruvbox".into(),
            visualizer: "wave".into(),
            covers: "off".into(),
            plugin_dirs: vec!["/p".into()],
            disabled_plugins: vec!["youtube".into()],
            download_dir: Some("/descargas".into()),
            download_format: "mp3".into(),
            download_concurrency: 3,
            audio_device: Some("Auriculares (USB)".into()),
            watch: false,
            media_keys: false,
        };
        c.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), c);
        assert_eq!(c.downloads_dir(), PathBuf::from("/descargas"));
    }

    #[test]
    fn toml_roto_da_error() {
        assert!(Config::parse("music_dirs = 3").is_err());
    }
}
