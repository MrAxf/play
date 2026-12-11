//! Ejecución de yt-dlp y conversión de su JSON a los tipos del protocolo.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::process::{Command, Stdio};

use play_plugin_sdk::proto::{Item, ItemKind, ResolveResult, RpcError};
use serde_json::Value;

use crate::uri;

/// Cómo lanzar yt-dlp.
#[derive(Debug, Clone)]
pub struct Runner {
    pub program: OsString,
    /// Argumentos comunes a todas las llamadas.
    pub base_args: Vec<OsString>,
}

impl Runner {
    pub fn new(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
            base_args: ["--ignore-config", "--no-warnings", "--encoding", "utf-8"]
                .into_iter()
                .map(Into::into)
                .collect(),
        }
    }

    /// Un `Command` con los argumentos comunes, sin ventana en Windows.
    pub fn command(&self) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.args(&self.base_args).stdin(Stdio::null());
        no_window(&mut cmd);
        cmd
    }

    /// Ejecuta yt-dlp y devuelve su stdout, o el error que haya escrito.
    pub fn run(&self, args: &[&str]) -> Result<String, RpcError> {
        let out = self
            .command()
            .args(args)
            .output()
            .map_err(|e| RpcError::internal(format!("no se pudo lanzar yt-dlp: {e}")))?;
        if !out.status.success() {
            return Err(RpcError::internal(error_message(&String::from_utf8_lossy(
                &out.stderr,
            ))));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Ejecuta yt-dlp y parsea su stdout como JSON (una sola línea o documento).
    pub fn json(&self, args: &[&str]) -> Result<Value, RpcError> {
        let out = self.run(args)?;
        serde_json::from_str(out.trim())
            .map_err(|e| RpcError::internal(format!("respuesta de yt-dlp ilegible: {e}")))
    }
}

/// Lo más útil del stderr de yt-dlp: sus líneas `ERROR:` (sin el prefijo) o la última línea.
pub fn error_message(stderr: &str) -> String {
    let errors: Vec<&str> = stderr
        .lines()
        .filter_map(|l| l.trim().strip_prefix("ERROR:"))
        .map(str::trim)
        .collect();
    let msg = if errors.is_empty() {
        stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim()
            .to_string()
    } else {
        errors.join("; ")
    };
    if msg.is_empty() {
        "yt-dlp falló sin decir por qué".into()
    } else {
        msg
    }
}

#[cfg(windows)]
pub fn no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub fn no_window(_cmd: &mut Command) {}

/// Quita el « - Topic» de los canales autogenerados de YouTube Music.
pub fn clean_artist(s: &str) -> String {
    s.trim().trim_end_matches(" - Topic").trim().to_string()
}

fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
}

/// Títulos que YouTube pone a los vídeos que ya no se pueden ver.
fn unavailable(title: &str) -> bool {
    matches!(
        title,
        "[Deleted video]" | "[Private video]" | "[Unavailable video]"
    )
}

/// Un elemento de `entries` (o un vídeo suelto) como [`Item`].
pub fn entry_to_item(e: &Value) -> Option<Item> {
    let id = str_field(e, "id")?;
    let title = str_field(e, "title").unwrap_or(id);
    if unavailable(title) {
        return None;
    }
    let artist = str_field(e, "artist")
        .or_else(|| str_field(e, "channel"))
        .or_else(|| str_field(e, "uploader"))
        // La búsqueda plana a veces no trae el canal: «Artista - Título».
        .or_else(|| {
            title
                .split_once(" - ")
                .map(|(a, _)| a)
                .filter(|a| !a.trim().is_empty())
        })
        .map(clean_artist);
    let url = str_field(e, "url")
        .or_else(|| str_field(e, "webpage_url"))
        .unwrap_or("");
    let ie = str_field(e, "ie_key")
        .or_else(|| str_field(e, "extractor_key"))
        .unwrap_or("");
    let is_video = ie == "Youtube"
        || (ie.is_empty() && str_field(e, "_type").is_none_or(|t| t == "video"))
        || matches!(uri::parse(url), Some(uri::Target::Video(_)));

    if is_video {
        let duration_ms = e
            .get("duration")
            .and_then(Value::as_f64)
            .filter(|d| *d > 0.0)
            .map(|d| (d * 1000.0) as u64);
        Some(Item {
            uri: uri::video_uri(id),
            kind: ItemKind::Track,
            title: title.to_string(),
            artist,
            album: str_field(e, "album").map(str::to_string),
            duration_ms,
            thumbnail: Some(uri::thumbnail(id)),
        })
    } else {
        let uri = match uri::parse(url) {
            Some(uri::Target::Playlist(pl)) => uri::playlist_uri(&pl),
            _ if !url.is_empty() => url.to_string(),
            _ => uri::playlist_uri(id),
        };
        Some(Item {
            uri,
            kind: ItemKind::Collection,
            title: title.to_string(),
            artist,
            album: None,
            duration_ms: None,
            thumbnail: None,
        })
    }
}

/// Resultado de `--flat-playlist -J`: título y elementos (o un vídeo suelto).
pub fn parse_listing(v: &Value) -> (String, Vec<Item>) {
    let title = str_field(v, "title").unwrap_or("YouTube").to_string();
    match v.get("entries").and_then(Value::as_array) {
        Some(entries) => (title, entries.iter().filter_map(entry_to_item).collect()),
        None => (title, entry_to_item(v).into_iter().collect()),
    }
}

/// Una URL de audio resuelta.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub result: ResolveResult,
    /// Desde cuándo (s Unix) sirve YouTube la URL: con anuncios, da 403 hasta que «pasa» el
    /// anuncio (yt-dlp espera solo al descargar; aquí hay que esperar a mano).
    pub available_at: Option<u64>,
}

/// Resultado de `--print "%(.{url,ext,http_headers,protocol,available_at})j"`.
pub fn parse_resolve(v: &Value) -> Result<Resolved, RpcError> {
    let url =
        str_field(v, "url").ok_or_else(|| RpcError::internal("yt-dlp no devolvió ninguna URL de audio"))?;
    if str_field(v, "protocol").is_some_and(|p| p.starts_with("m3u8")) {
        return Err(RpcError::new(
            play_plugin_sdk::proto::error_codes::NOT_SUPPORTED,
            "las emisiones en directo no se pueden reproducir",
        ));
    }
    let headers: BTreeMap<String, String> = v
        .get("http_headers")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default();
    let available_at = v
        .get("available_at")
        .and_then(|a| a.as_u64().or_else(|| a.as_f64().map(|f| f.ceil() as u64)));
    Ok(Resolved {
        result: ResolveResult {
            url: url.to_string(),
            headers,
            format: str_field(v, "ext").map(str::to_string),
        },
        available_at,
    })
}

/// Caducidad (s desde la época Unix) de una URL firmada de googlevideo (`expire=`).
pub fn expire_of(url: &str) -> Option<u64> {
    let query = url.split_once('?')?.1;
    query
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == "expire")
        .and_then(|(_, v)| v.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Value {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn busqueda_de_videos() {
        let (_, items) = parse_listing(&fixture("search.json"));
        assert_eq!(items.len(), 3);
        let first = &items[0];
        assert_eq!(first.uri, "yt:FGBhQbmPwH8");
        assert_eq!(first.kind, ItemKind::Track);
        assert_eq!(first.title, "Daft Punk - One More Time (Official Video)");
        assert_eq!(first.artist.as_deref(), Some("Daft Punk"));
        assert_eq!(first.duration_ms, Some(322_000));
        assert_eq!(
            first.thumbnail.as_deref(),
            Some("https://i.ytimg.com/vi/FGBhQbmPwH8/hqdefault.jpg")
        );
    }

    #[test]
    fn busqueda_de_playlists() {
        let (_, items) = parse_listing(&fixture("playlist_search.json"));
        assert!(!items.is_empty());
        assert!(items.iter().all(|i| i.kind == ItemKind::Collection));
        assert_eq!(items[0].uri, "ytpl:PLk4h3YUm98lUrs_9U2cltm5enbhbSLZrv");
        assert_eq!(items[0].artist.as_deref(), Some("music for life"));
    }

    #[test]
    fn contenido_de_una_playlist() {
        let (title, items) = parse_listing(&fixture("playlist.json"));
        assert_eq!(
            title,
            "Lofi Hip Hop - Lofi beats to study - Study music / Relaxing Music"
        );
        assert_eq!(items.len(), 3);
        assert!(
            items
                .iter()
                .all(|i| i.kind == ItemKind::Track && i.uri.starts_with("yt:"))
        );
        assert_eq!(items[0].artist.as_deref(), Some("Mimi Lofi Chill"));
    }

    #[test]
    fn videos_borrados_y_privados_se_omiten() {
        let v = serde_json::json!({"title": "x", "entries": [
            {"id": "a", "title": "[Deleted video]", "ie_key": "Youtube"},
            {"id": "b", "title": "[Private video]", "ie_key": "Youtube"},
            {"id": "c", "title": "C", "ie_key": "Youtube", "channel": "Canal - Topic"},
        ]});
        let (_, items) = parse_listing(&v);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].artist.as_deref(), Some("Canal"));
    }

    #[test]
    fn un_video_suelto() {
        let v = serde_json::json!({"id": "FGBhQbmPwH8", "title": "T", "_type": "video", "duration": 1.5});
        let (_, items) = parse_listing(&v);
        assert_eq!(items[0].uri, "yt:FGBhQbmPwH8");
        assert_eq!(items[0].duration_ms, Some(1500));
    }

    #[test]
    fn resolver() {
        let Resolved { result: r, available_at } = parse_resolve(&fixture("resolve.json")).unwrap();
        assert_eq!(available_at, None);
        assert!(r.url.starts_with("https://"));
        assert_eq!(r.format.as_deref(), Some("webm"));
        assert!(r.headers.contains_key("User-Agent"));
        assert!(expire_of(&r.url).is_some());

        let live = serde_json::json!({"url": "https://x/a.m3u8", "protocol": "m3u8_native"});
        assert!(parse_resolve(&live).is_err());
        assert!(parse_resolve(&serde_json::json!({})).is_err());

        // Con anuncio: la URL no vale hasta `available_at`.
        let ad = serde_json::json!({"url": "https://x/a", "available_at": 1_796_972_382});
        assert_eq!(parse_resolve(&ad).unwrap().available_at, Some(1_796_972_382));
        let null = serde_json::json!({"url": "https://x/a", "available_at": null});
        assert_eq!(parse_resolve(&null).unwrap().available_at, None);
    }

    #[test]
    fn caducidad() {
        assert_eq!(
            expire_of("https://x/videoplayback?a=1&expire=1796930448&b=2"),
            Some(1_796_930_448)
        );
        assert_eq!(expire_of("https://x/videoplayback?a=1"), None);
    }

    #[test]
    fn mensajes_de_error() {
        let stderr = "[youtube] x: Downloading webpage\nERROR: [youtube] x: Video unavailable\n";
        assert_eq!(error_message(stderr), "[youtube] x: Video unavailable");
        assert_eq!(error_message("algo raro\n\n"), "algo raro");
        assert_eq!(error_message(""), "yt-dlp falló sin decir por qué");
    }
}
