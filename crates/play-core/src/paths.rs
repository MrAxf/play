use std::path::{Path, PathBuf};

use directories::ProjectDirs;

use crate::error::{CoreError, Result};

/// Directorios de la aplicación: configuración, datos (biblioteca y logs) y caché.
#[derive(Debug, Clone)]
pub struct AppDirs {
    config: PathBuf,
    data: PathBuf,
    cache: PathBuf,
}

impl AppDirs {
    /// Directorios estándar del sistema (`ProjectDirs("", "", "play")`).
    pub fn new() -> Result<Self> {
        let dirs = ProjectDirs::from("", "", "play").ok_or(CoreError::NoDirs)?;
        Ok(Self {
            config: dirs.config_dir().to_path_buf(),
            data: dirs.data_local_dir().to_path_buf(),
            cache: dirs.cache_dir().to_path_buf(),
        })
    }

    /// Todo bajo una misma raíz (tests, instalaciones portables).
    pub fn from_root(root: &Path) -> Self {
        Self {
            config: root.join("config"),
            data: root.join("data"),
            cache: root.join("cache"),
        }
    }

    pub fn config_dir(&self) -> &Path {
        &self.config
    }

    pub fn config_file(&self) -> PathBuf {
        self.config.join("config.toml")
    }

    /// Atajos de teclado personalizados.
    pub fn keymap_file(&self) -> PathBuf {
        self.config.join("keymap.toml")
    }

    /// Temas de usuario (`<nombre>.toml`).
    pub fn themes_dir(&self) -> PathBuf {
        self.config.join("themes")
    }

    /// Plugins instalados (`<nombre>/plugin.toml`).
    pub fn plugins_dir(&self) -> PathBuf {
        self.config.join("plugins")
    }

    /// Carátulas redimensionadas.
    pub fn covers_cache(&self) -> PathBuf {
        self.cache.join("covers")
    }

    pub fn data_dir(&self) -> &Path {
        &self.data
    }

    pub fn library_db(&self) -> PathBuf {
        self.data.join("library.db")
    }

    /// Destino por defecto de las playlists exportadas (M3U8).
    pub fn playlists_dir(&self) -> PathBuf {
        self.data.join("playlists")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.data.join("logs")
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache
    }

    /// Crea los directorios si no existen.
    pub fn ensure(&self) -> Result<()> {
        for dir in [&self.config, &self.data, &self.logs_dir(), &self.cache] {
            std::fs::create_dir_all(dir).map_err(|e| CoreError::io(dir, e))?;
        }
        Ok(())
    }
}
