//! Peticiones del host al plugin: nombres y parámetros/resultados de cada una.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const INITIALIZE: &str = "initialize";
pub const SEARCH: &str = "search";
pub const BROWSE: &str = "browse";
pub const RESOLVE: &str = "resolve";
pub const DOWNLOAD: &str = "download";
pub const CANCEL: &str = "cancel";
pub const SHUTDOWN: &str = "shutdown";

/// Lo que sabe hacer un plugin (cada una corresponde a un método).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Capability {
    Search,
    Browse,
    Resolve,
    Download,
}

impl Capability {
    pub const ALL: [Capability; 4] = [
        Capability::Search,
        Capability::Browse,
        Capability::Resolve,
        Capability::Download,
    ];

    pub fn method(self) -> &'static str {
        match self {
            Capability::Search => SEARCH,
            Capability::Browse => BROWSE,
            Capability::Resolve => RESOLVE,
            Capability::Download => DOWNLOAD,
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.method() == s)
    }
}

/// `initialize`: la primera petición; el plugin comprueba sus dependencias.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InitializeParams {
    pub protocol_version: u32,
    pub host_version: String,
    /// La tabla `[config]` de `plugin.toml`.
    #[serde(default)]
    pub config: Value,
    /// Carpeta de caché propia del plugin.
    pub cache_dir: PathBuf,
    /// Carpeta de datos propia del plugin.
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InitializeResult {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub capabilities: Vec<Capability>,
}

/// Qué se busca.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchKind {
    #[default]
    Track,
    Collection,
    Any,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchParams {
    pub query: String,
    #[serde(default)]
    pub kind: SearchKind,
    #[serde(default = "default_limit")]
    pub limit: u32,
}

fn default_limit() -> u32 {
    30
}

/// Tipo de un resultado.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    #[default]
    Track,
    /// Playlist, álbum, canal…: se abre con `browse`.
    Collection,
}

/// Un resultado de `search` o `browse`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Item {
    /// Identificador estable dentro del plugin (`yt:ID`…).
    pub uri: String,
    #[serde(default)]
    pub kind: ItemKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// URL o ruta de una miniatura.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SearchResult {
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrowseParams {
    pub uri: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BrowseResult {
    pub title: String,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolveParams {
    pub uri: String,
}

/// De dónde leer el audio de una pista.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ResolveResult {
    /// `http(s)://…`, `file://…` o una ruta local.
    pub url: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Formato o extensión (`opus`, `m4a`…), si se sabe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
}

/// `download`: la respuesta llega al terminar; mientras tanto el plugin envía `progress` con
/// el mismo `job`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadParams {
    pub uri: String,
    pub dest_dir: PathBuf,
    /// Identificador del trabajo (para `progress` y `cancel`).
    pub job: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadResult {
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CancelParams {
    pub job: u64,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn capacidades_en_minusculas() {
        assert_eq!(
            serde_json::to_value(Capability::Resolve).unwrap(),
            json!("resolve")
        );
        assert_eq!(Capability::parse("download"), Some(Capability::Download));
        assert_eq!(Capability::parse("otra"), None);
    }

    #[test]
    fn valores_por_defecto() {
        let p: SearchParams = serde_json::from_value(json!({"query": "x"})).unwrap();
        assert_eq!(p.kind, SearchKind::Track);
        assert_eq!(p.limit, 30);
        let i: Item = serde_json::from_value(json!({"uri": "a:1", "title": "t"})).unwrap();
        assert_eq!(i.kind, ItemKind::Track);
        assert_eq!(i.artist, None);
    }

    #[test]
    fn ida_y_vuelta() {
        let r = ResolveResult {
            url: "file:///x.flac".into(),
            headers: [("User-Agent".to_string(), "play".to_string())].into(),
            format: Some("flac".into()),
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(serde_json::from_value::<ResolveResult>(v).unwrap(), r);
        let d = DownloadParams {
            uri: "e:1".into(),
            dest_dir: "/tmp".into(),
            job: 4,
            format: None,
        };
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(serde_json::from_value::<DownloadParams>(v).unwrap(), d);
    }
}
