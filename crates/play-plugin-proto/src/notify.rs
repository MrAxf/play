//! Notificaciones del plugin al host.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const PROGRESS: &str = "progress";
pub const LOG: &str = "log";
pub const LIBRARY_ADD: &str = "library_add";

/// Avance de un trabajo (`download`…).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub job: u64,
    /// 0–100; `None` si no se sabe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pct: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msg: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Debug,
    #[default]
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Log {
    #[serde(default)]
    pub level: LogLevel,
    pub msg: String,
}

/// Un fichero nuevo para la biblioteca (una descarga terminada).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryAdd {
    pub path: PathBuf,
}
