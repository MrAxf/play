//! Lectura y escritura de playlists M3U / M3U8 (sin acceso a la BD).

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use crate::model::Track;

/// A qué apunta una entrada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Fichero local (ya resuelto contra la carpeta de la playlist y normalizado).
    Path(PathBuf),
    /// URI (`yt:ID`, `https://…`).
    Uri(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M3uEntry {
    pub target: Target,
    /// Texto de `#EXTINF` tras la coma.
    pub title: Option<String>,
    pub duration: Option<Duration>,
}

/// Lee una playlist. Acepta UTF-8 (con o sin BOM) y, si no lo es, Latin-1 (los `.m3u`
/// antiguos). Las rutas relativas se resuelven contra `base_dir`.
pub fn parse(bytes: &[u8], base_dir: &Path) -> Vec<M3uEntry> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let text = match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    };
    let mut out = Vec::new();
    let mut info: Option<(Option<Duration>, Option<String>)> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix('#') {
            if let Some(ext) = rest.strip_prefix("EXTINF:") {
                let (secs, title) = ext.split_once(',').unwrap_or((ext, ""));
                // `#EXTINF:123 tvg-id="…",Título`: la duración es lo primero.
                let secs = secs.split_whitespace().next().unwrap_or("");
                let duration = secs
                    .parse::<f64>()
                    .ok()
                    .filter(|s| *s > 0.0 && s.is_finite())
                    .map(Duration::from_secs_f64);
                let title = Some(title.trim().to_owned()).filter(|t| !t.is_empty());
                info = Some((duration, title));
            }
            continue;
        }
        let (duration, title) = info.take().unwrap_or((None, None));
        out.push(M3uEntry {
            target: target(line, base_dir),
            title,
            duration,
        });
    }
    out
}

fn target(line: &str, base_dir: &Path) -> Target {
    if let Some(rest) = line.strip_prefix("file://") {
        let decoded = percent_decode(rest);
        // `file:///C:/x` → `C:/x`; `file:///home/x` → `/home/x`; `file://host/x` se deja tal cual.
        let path = match decoded.strip_prefix('/') {
            Some(p) if has_drive(p) => p.to_owned(),
            _ => decoded,
        };
        return Target::Path(normalize(&base_dir.join(path)));
    }
    if is_uri(line) {
        return Target::Uri(line.to_owned());
    }
    Target::Path(normalize(&base_dir.join(line)))
}

/// `esquema:` de al menos dos letras (`yt:`, `https:`), para no confundirlo con `C:\`.
fn is_uri(s: &str) -> bool {
    let Some((scheme, _)) = s.split_once(':') else {
        return false;
    };
    scheme.len() >= 2
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn has_drive(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(hex) = b.get(i + 1..i + 3)
            && let Ok(hex) = std::str::from_utf8(hex)
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Quita `.` y resuelve `..` sin tocar el disco.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !out.has_root() {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Escribe una playlist M3U8 (UTF-8, `\n`). Las rutas bajo `dest_dir` se escriben relativas
/// (la carpeta se puede mover entera); el resto, absolutas.
pub fn write(tracks: &[Track], dest_dir: &Path) -> String {
    let mut out = String::from("#EXTM3U\n");
    for t in tracks {
        let line = match (&t.path, &t.uri) {
            (Some(p), _) => p
                .strip_prefix(dest_dir)
                .unwrap_or(p)
                .to_string_lossy()
                .into_owned(),
            (None, Some(uri)) => uri.clone(),
            (None, None) => continue,
        };
        let secs = t.meta.duration.map_or(-1, |d| d.as_secs() as i64);
        let title = match &t.meta.artist {
            Some(a) => format!("{a} - {}", t.display_title()),
            None => t.display_title(),
        };
        out.push_str(&format!("#EXTINF:{secs},{title}\n{line}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TrackMeta;

    fn base() -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(r"C:\musica\listas")
        } else {
            PathBuf::from("/musica/listas")
        }
    }

    fn paths(entries: &[M3uEntry]) -> Vec<Target> {
        entries.iter().map(|e| e.target.clone()).collect()
    }

    #[test]
    fn lee_extinf_rutas_relativas_y_uris() {
        let text = "\u{FEFF}#EXTM3U\r\n#EXTINF:354,Queen - Bohemian Rhapsody\r\n../Queen/01.flac\r\n\r\n# comentario\r\n./suelta.mp3\r\nyt:dQw4w9WgXcQ\r\nhttps://ejemplo.org/a.mp3\r\n";
        let e = parse(text.as_bytes(), &base());
        assert_eq!(e.len(), 4);
        assert_eq!(e[0].title.as_deref(), Some("Queen - Bohemian Rhapsody"));
        assert_eq!(e[0].duration, Some(Duration::from_secs(354)));
        let musica = base().parent().unwrap().to_path_buf();
        assert_eq!(
            paths(&e),
            [
                Target::Path(musica.join("Queen").join("01.flac")),
                Target::Path(base().join("suelta.mp3")),
                Target::Uri("yt:dQw4w9WgXcQ".into()),
                Target::Uri("https://ejemplo.org/a.mp3".into()),
            ]
        );
        assert_eq!((e[1].title.as_deref(), e[1].duration), (None, None));
    }

    #[test]
    fn rutas_absolutas_y_file_uri() {
        let (abs, file) = if cfg!(windows) {
            (r"D:\Música\a.flac", "file:///D:/M%C3%BAsica/a.flac")
        } else {
            ("/srv/Música/a.flac", "file:///srv/M%C3%BAsica/a.flac")
        };
        let text = format!("{abs}\n{file}\n");
        let e = parse(text.as_bytes(), &base());
        let expected = Target::Path(PathBuf::from(abs));
        assert_eq!(e[0].target, expected);
        assert_eq!(normalize_target(&e[1].target), normalize_target(&expected));
    }

    fn normalize_target(t: &Target) -> String {
        match t {
            Target::Path(p) => p.to_string_lossy().replace('\\', "/"),
            Target::Uri(u) => u.clone(),
        }
    }

    #[test]
    fn latin1() {
        let bytes = b"#EXTINF:10,Canci\xF3n\ncanci\xF3n.mp3\n";
        let e = parse(bytes, &base());
        assert_eq!(e[0].title.as_deref(), Some("Canción"));
        assert_eq!(e[0].target, Target::Path(base().join("canción.mp3")));
    }

    #[test]
    fn ida_y_vuelta() {
        let dir = base();
        let mk = |id, path: Option<PathBuf>, uri: Option<&str>, artist: Option<&str>| Track {
            id,
            path,
            uri: uri.map(Into::into),
            source: "local".into(),
            meta: TrackMeta {
                title: Some(format!("Tema {id}")),
                artist: artist.map(Into::into),
                duration: Some(Duration::from_secs(100 + id as u64)),
                ..Default::default()
            },
            added_at: 0,
        };
        let outside = if cfg!(windows) {
            r"E:\otra\b.flac"
        } else {
            "/otra/b.flac"
        };
        let tracks = [
            mk(1, Some(dir.join("sub").join("a.flac")), None, Some("Björk")),
            mk(2, Some(PathBuf::from(outside)), None, None),
            mk(3, None, Some("yt:abc"), Some("X")),
        ];
        let text = write(&tracks, &dir);
        assert!(text.starts_with("#EXTM3U\n#EXTINF:101,Björk - Tema 1\n"));
        assert!(!text.contains(&dir.to_string_lossy().into_owned()));
        let back = parse(text.as_bytes(), &dir);
        assert_eq!(
            paths(&back),
            [
                Target::Path(dir.join("sub").join("a.flac")),
                Target::Path(PathBuf::from(outside)),
                Target::Uri("yt:abc".into()),
            ]
        );
        assert_eq!(back[1].title.as_deref(), Some("Tema 2"));
    }

    #[test]
    fn normaliza() {
        assert_eq!(normalize(Path::new("a/./b/../c")), PathBuf::from("a/c"));
        assert_eq!(normalize(Path::new("../x")), PathBuf::from("../x"));
        assert!(!is_uri(r"C:\x.flac"));
        assert!(is_uri("yt:abc"));
    }
}
