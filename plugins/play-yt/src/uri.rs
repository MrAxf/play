//! URIs del plugin y URLs de YouTube.
//!
//! - `yt:ID`: un vídeo (lo que se guarda en la biblioteca y en las playlists).
//! - `ytpl:ID`: una playlist.
//! - Cualquier otra URL `http(s)` de YouTube (canal, `@usuario`…) se acepta tal cual en `browse`.

/// A qué apunta un uri o una URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Video(String),
    Playlist(String),
    /// Otra página (canal, pestaña…): se abre con `--flat-playlist`.
    Page(String),
}

impl Target {
    /// URL para pasársela a yt-dlp.
    pub fn url(&self) -> String {
        match self {
            Target::Video(id) => video_url(id),
            Target::Playlist(id) => format!("https://www.youtube.com/playlist?list={id}"),
            Target::Page(url) => url.clone(),
        }
    }
}

pub fn video_uri(id: &str) -> String {
    format!("yt:{id}")
}

pub fn playlist_uri(id: &str) -> String {
    format!("ytpl:{id}")
}

pub fn video_url(id: &str) -> String {
    format!("https://www.youtube.com/watch?v={id}")
}

/// Miniatura de un vídeo (existe siempre, 480×360).
pub fn thumbnail(id: &str) -> String {
    format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")
}

/// ¿Parece una URL (y no una consulta de búsqueda)?
pub fn is_url(s: &str) -> bool {
    let s = s.trim();
    s.starts_with("http://")
        || s.starts_with("https://")
        || s.starts_with("www.youtube.com/")
        || s.starts_with("youtube.com/")
        || s.starts_with("music.youtube.com/")
        || s.starts_with("youtu.be/")
}

/// Interpreta un uri del plugin o una URL de YouTube.
pub fn parse(s: &str) -> Option<Target> {
    let s = s.trim();
    if let Some(id) = s.strip_prefix("yt:") {
        return valid_id(id).then(|| Target::Video(id.into()));
    }
    if let Some(id) = s.strip_prefix("ytpl:") {
        return valid_id(id).then(|| Target::Playlist(id.into()));
    }
    if !is_url(s) {
        return None;
    }
    let url = if s.contains("://") {
        s.to_string()
    } else {
        format!("https://{s}")
    };
    let rest = url.split_once("://").map_or(url.as_str(), |(_, r)| r);
    let (host, path_query) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.trim_start_matches("www.").trim_start_matches("m.");
    let (path, query) = path_query.split_once('?').unwrap_or((path_query, ""));
    let path = path.trim_end_matches('/');

    if host == "youtu.be" {
        let id = path.split('/').next().unwrap_or("");
        return valid_id(id).then(|| Target::Video(id.into()));
    }
    if !(host == "youtube.com" || host == "music.youtube.com") {
        return Some(Target::Page(url));
    }
    if path == "watch"
        && let Some(id) = param(query, "v").filter(|id| valid_id(id))
    {
        return Some(Target::Video(id));
    }
    if let Some(id) = path
        .strip_prefix("shorts/")
        .or_else(|| path.strip_prefix("live/"))
        .or_else(|| path.strip_prefix("embed/"))
    {
        return valid_id(id).then(|| Target::Video(id.into()));
    }
    if path == "playlist"
        && let Some(id) = param(query, "list").filter(|id| valid_id(id))
    {
        return Some(Target::Playlist(id));
    }
    Some(Target::Page(url))
}

fn param(query: &str, name: &str) -> Option<String> {
    query
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Codifica un texto para ponerlo en la query de una URL.
pub fn encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(id: &str) -> Option<Target> {
        Some(Target::Video(id.into()))
    }

    #[test]
    fn uris_propios() {
        assert_eq!(parse("yt:FGBhQbmPwH8"), video("FGBhQbmPwH8"));
        assert_eq!(parse("ytpl:PLabc_-1"), Some(Target::Playlist("PLabc_-1".into())));
        assert_eq!(parse("yt:"), None);
        assert_eq!(parse("yt:a b"), None);
        assert_eq!(parse("daft punk"), None);
    }

    #[test]
    fn urls_de_video() {
        for url in [
            "https://www.youtube.com/watch?v=FGBhQbmPwH8",
            "https://youtube.com/watch?feature=x&v=FGBhQbmPwH8&list=PL1",
            "https://m.youtube.com/watch?v=FGBhQbmPwH8",
            "https://music.youtube.com/watch?v=FGBhQbmPwH8",
            "youtu.be/FGBhQbmPwH8",
            "https://youtu.be/FGBhQbmPwH8?t=10",
            "https://www.youtube.com/shorts/FGBhQbmPwH8",
            "www.youtube.com/watch?v=FGBhQbmPwH8",
        ] {
            assert_eq!(parse(url), video("FGBhQbmPwH8"), "{url}");
        }
    }

    #[test]
    fn urls_de_playlist_y_otras() {
        assert_eq!(
            parse("https://www.youtube.com/playlist?list=PLXIclLvfETS3A"),
            Some(Target::Playlist("PLXIclLvfETS3A".into()))
        );
        assert_eq!(
            parse("https://www.youtube.com/@mimilofichill/videos"),
            Some(Target::Page(
                "https://www.youtube.com/@mimilofichill/videos".into()
            ))
        );
        assert_eq!(
            Target::Playlist("PL1".into()).url(),
            "https://www.youtube.com/playlist?list=PL1"
        );
        assert!(is_url("https://soundcloud.com/x"));
    }

    #[test]
    fn codificar_consulta() {
        assert_eq!(encode_query("lofi hip-hop & más"), "lofi+hip-hop+%26+m%C3%A1s");
    }
}
