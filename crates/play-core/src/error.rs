use std::io;
use std::path::PathBuf;

use crate::model::PlaylistId;
use crate::query::ParseError;

/// Errores de `play-core`.
///
/// Cada mensaje ya incluye el del error que envuelve, así que este no se expone como
/// `source()` (si no, anyhow lo repetiría en «Caused by»).
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("error de la base de datos: {0}")]
    Db(rusqlite::Error),
    #[error("no se pudo actualizar el esquema de la base de datos: {0}")]
    Migration(rusqlite_migration::Error),
    #[error("error de E/S en {}: {err}", path.display())]
    Io { path: PathBuf, err: io::Error },
    #[error("{}: {msg}", path.display())]
    Tags { path: PathBuf, msg: String },
    #[error("consulta no válida: {0}")]
    Query(ParseError),
    #[error("configuración no válida en {}: {msg}", path.display())]
    Config { path: PathBuf, msg: String },
    #[error("no se pudo resolver el directorio de datos del usuario")]
    NoDirs,
    #[error("ya existe una playlist llamada «{0}»")]
    PlaylistExists(String),
    #[error("la playlist no existe")]
    PlaylistNotFound(PlaylistId),
    #[error("el nombre de la playlist no puede estar vacío")]
    EmptyName,
    #[error("no se pueden vigilar las carpetas: {0}")]
    Watch(String),
}

impl CoreError {
    pub(crate) fn io(path: impl Into<PathBuf>, err: io::Error) -> Self {
        CoreError::Io {
            path: path.into(),
            err,
        }
    }
}

impl From<rusqlite::Error> for CoreError {
    fn from(e: rusqlite::Error) -> Self {
        CoreError::Db(e)
    }
}

impl From<rusqlite_migration::Error> for CoreError {
    fn from(e: rusqlite_migration::Error) -> Self {
        CoreError::Migration(e)
    }
}

impl From<ParseError> for CoreError {
    fn from(e: ParseError) -> Self {
        CoreError::Query(e)
    }
}

pub type Result<T, E = CoreError> = std::result::Result<T, E>;
