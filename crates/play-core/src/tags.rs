//! Lectura de metadatos de un fichero de audio.
//!
//! Se usa `lofty`; para los formatos que no entiende (Matroska/WebM) o si falla, se recurre a
//! un probe de symphonia, que da la duración y, si los hay, los tags del contenedor.

use std::fs::File;
use std::path::Path;
use std::time::Duration;

use lofty::file::{AudioFile, TaggedFileExt};
use lofty::tag::{Accessor, ItemKey, Tag};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, RawTag, RawValue, StandardTag};

use crate::model::TrackMeta;

/// Nombres de fichero que se consideran carátula de la carpeta (sin distinguir mayúsculas).
const COVER_NAMES: &[&str] = &["cover", "folder", "front", "album", "albumart"];
const COVER_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp"];

/// Lee los metadatos de `path`, incluida la carátula de la carpeta. El error es un mensaje
/// para mostrar al usuario.
pub fn read_metadata(path: &Path) -> Result<TrackMeta, String> {
    let mut meta = read_tags(path)?;
    if !meta.has_cover {
        meta.has_cover = folder_cover(path).is_some();
    }
    Ok(meta)
}

/// Como [`read_metadata`], pero `has_cover` solo refleja la imagen incrustada (el escaneo
/// comprueba la carátula de cada carpeta una sola vez).
pub fn read_tags(path: &Path) -> Result<TrackMeta, String> {
    read_lofty(path).or_else(|lofty_err| {
        read_symphonia(path).map_err(|sym_err| {
            format!("no es un fichero de audio válido ({lofty_err}; symphonia: {sym_err})")
        })
    })
}

/// Carátula de la carpeta del fichero (`cover.jpg`, `folder.png`…), si existe.
pub fn folder_cover(path: &Path) -> Option<std::path::PathBuf> {
    let dir = path.parent()?;
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            let stem = p.file_stem().and_then(|s| s.to_str()).map(str::to_lowercase);
            let ext = p.extension().and_then(|s| s.to_str()).map(str::to_lowercase);
            matches!((stem, ext), (Some(s), Some(e))
            if COVER_NAMES.contains(&s.as_str()) && COVER_EXTS.contains(&e.as_str()))
        })
}

/// Texto limpio: sin espacios sobrantes ni caracteres nulos; vacío → `None`.
fn clean(s: &str) -> Option<String> {
    let s = s.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    (!s.is_empty()).then(|| s.to_owned())
}

/// Primer año de 4 cifras que aparezca en el texto («1975», «1975-11-21», «21/11/1975»).
fn parse_year(s: &str) -> Option<i32> {
    let bytes = s.as_bytes();
    (0..bytes.len().saturating_sub(3))
        .find(|&i| {
            bytes[i..i + 4].iter().all(u8::is_ascii_digit)
                && !bytes.get(i + 4).is_some_and(u8::is_ascii_digit)
                && (i == 0 || !bytes[i - 1].is_ascii_digit())
        })
        .and_then(|i| s[i..i + 4].parse().ok())
        .filter(|y| (1000..=2999).contains(y))
}

fn read_lofty(path: &Path) -> Result<TrackMeta, String> {
    let tagged = lofty::read_from_path(path).map_err(|e| e.to_string())?;
    let duration = tagged.properties().duration();
    let mut meta = TrackMeta {
        duration: (!duration.is_zero()).then_some(duration),
        ..Default::default()
    };
    // Primero la etiqueta principal del formato; las demás solo rellenan huecos.
    let primary = tagged.primary_tag();
    let tags = primary.into_iter().chain(
        tagged
            .tags()
            .iter()
            .filter(|t| Some(t.tag_type()) != primary.map(Tag::tag_type)),
    );
    for tag in tags {
        fill_from_lofty(&mut meta, tag);
    }
    Ok(meta)
}

fn fill_from_lofty(meta: &mut TrackMeta, tag: &Tag) {
    let set = |field: &mut Option<String>, value: Option<&str>| {
        if field.is_none() {
            *field = value.and_then(clean);
        }
    };
    set(&mut meta.title, tag.title().as_deref());
    set(&mut meta.artist, tag.artist().as_deref());
    set(&mut meta.album, tag.album().as_deref());
    set(&mut meta.genre, tag.genre().as_deref());
    set(&mut meta.album_artist, tag.get_string(ItemKey::AlbumArtist));
    if meta.year.is_none() {
        meta.year = tag
            .date()
            .map(|d| i32::from(d.year))
            .filter(|&y| y > 0)
            .or_else(|| {
                [
                    ItemKey::RecordingDate,
                    ItemKey::Year,
                    ItemKey::ReleaseDate,
                    ItemKey::OriginalReleaseDate,
                ]
                .into_iter()
                .find_map(|k| tag.get_string(k).and_then(parse_year))
            });
    }
    if meta.track_no.is_none() {
        meta.track_no = tag.track().filter(|&n| n > 0);
    }
    if meta.disc_no.is_none() {
        meta.disc_no = tag.disk().filter(|&n| n > 0);
    }
    meta.has_cover |= !tag.pictures().is_empty();
}

fn read_symphonia(path: &Path) -> Result<TrackMeta, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| e.to_string())?;

    let track = format
        .default_track(TrackType::Audio)
        .ok_or("no tiene pistas de audio")?
        .clone();
    let rate = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .and_then(|a| a.sample_rate);
    let to_std =
        |t: symphonia::core::units::Time| Duration::from_nanos(u64::try_from(t.as_nanos()).unwrap_or(0));
    let duration = track
        .time_base
        .zip(track.duration)
        .and_then(|(tb, d)| tb.calc_duration(d))
        .map(to_std)
        .or_else(|| {
            track
                .num_frames
                .zip(rate)
                .map(|(n, r)| Duration::from_secs_f64(n as f64 / f64::from(r)))
        })
        .or_else(|| {
            let info = format.media_info();
            info.time_base
                .zip(info.duration)
                .and_then(|(tb, d)| tb.calc_duration(d))
                .map(to_std)
        })
        .filter(|d| !d.is_zero());

    let mut meta = TrackMeta {
        duration,
        ..Default::default()
    };
    if let Some(rev) = format.metadata().skip_to_latest() {
        let per_track = rev.per_track.iter().map(|t| &t.metadata);
        for container in std::iter::once(&rev.media).chain(per_track) {
            meta.has_cover |= !container.visuals.is_empty();
            // Primero por la clave cruda y luego por la estándar (ver `fill_from_raw`).
            for tag in &container.tags {
                fill_from_raw(&mut meta, &tag.raw);
            }
            for tag in &container.tags {
                if let Some(std) = &tag.std {
                    fill_from_symphonia(&mut meta, std);
                }
            }
        }
    }
    Ok(meta)
}

/// Mapea un tag por su clave cruda. Hace falta para Matroska/WebM: ffmpeg (y yt-dlp, que lo
/// usa) escribe los tags del fichero como globales sin nivel, y symphonia los interpreta como
/// de nivel «álbum» (`ALBUM@ARTIST` → artista del álbum, `ALBUM@ALBUM` sin mapear…). Se
/// ignora el prefijo de nivel y se usa el nombre del campo.
///
/// El título que pone ffmpeg va en la cabecera del segmento, que symphonia no expone: esas
/// pistas se quedan sin título y se muestran con el nombre del fichero.
fn fill_from_raw(meta: &mut TrackMeta, raw: &RawTag) {
    let RawValue::String(value) = &raw.value else {
        return;
    };
    let key = raw
        .key
        .rsplit('@')
        .next()
        .unwrap_or(&raw.key)
        .to_ascii_uppercase();
    let set = |field: &mut Option<String>| {
        if field.is_none() {
            *field = clean(value);
        }
    };
    let number = |field: &mut Option<u32>| {
        if field.is_none() {
            *field = value
                .split('/')
                .next()
                .and_then(|n| n.trim().parse().ok())
                .filter(|&n| n > 0);
        }
    };
    match key.as_str() {
        "TITLE" => set(&mut meta.title),
        "ARTIST" => set(&mut meta.artist),
        "ALBUM_ARTIST" | "ALBUMARTIST" => set(&mut meta.album_artist),
        "ALBUM" => set(&mut meta.album),
        "GENRE" => set(&mut meta.genre),
        "DATE" | "DATE_RELEASED" | "DATE_RECORDED" | "YEAR" => {
            if meta.year.is_none() {
                meta.year = parse_year(value);
            }
        }
        "TRACK" | "TRACKNUMBER" | "PART_NUMBER" => number(&mut meta.track_no),
        "DISC" | "DISCNUMBER" => number(&mut meta.disc_no),
        _ => {}
    }
}

fn fill_from_symphonia(meta: &mut TrackMeta, tag: &StandardTag) {
    let set = |field: &mut Option<String>, value: &str| {
        if field.is_none() {
            *field = clean(value);
        }
    };
    match tag {
        StandardTag::TrackTitle(v) => set(&mut meta.title, v),
        StandardTag::Artist(v) => set(&mut meta.artist, v),
        StandardTag::AlbumArtist(v) => set(&mut meta.album_artist, v),
        StandardTag::Album(v) => set(&mut meta.album, v),
        StandardTag::Genre(v) => set(&mut meta.genre, v),
        StandardTag::RecordingDate(v) | StandardTag::ReleaseDate(v) | StandardTag::OriginalReleaseDate(v) => {
            if meta.year.is_none() {
                meta.year = parse_year(v);
            }
        }
        StandardTag::TrackNumber(n) if meta.track_no.is_none() => {
            meta.track_no = u32::try_from(*n).ok().filter(|&n| n > 0);
        }
        StandardTag::DiscNumber(n) if meta.disc_no.is_none() => {
            meta.disc_no = u32::try_from(*n).ok().filter(|&n| n > 0);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anios() {
        assert_eq!(parse_year("1975"), Some(1975));
        assert_eq!(parse_year("1975-11-21"), Some(1975));
        assert_eq!(parse_year("21/11/1975"), Some(1975));
        assert_eq!(parse_year("12345"), None);
        assert_eq!(parse_year("75"), None);
        assert_eq!(parse_year("0000"), None);
        assert_eq!(parse_year(""), None);
    }

    #[test]
    fn limpia_texto() {
        assert_eq!(clean("  Queen \0"), Some("Queen".into()));
        assert_eq!(clean("   "), None);
    }

    #[test]
    fn caratula_de_la_carpeta() {
        let dir = tempfile::tempdir().unwrap();
        let song = dir.path().join("a.flac");
        assert_eq!(folder_cover(&song), None);
        std::fs::write(dir.path().join("Folder.JPG"), b"x").unwrap();
        assert_eq!(folder_cover(&song), Some(dir.path().join("Folder.JPG")));
    }

    #[test]
    fn fichero_falso_da_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("falso.mp3");
        std::fs::write(&path, b"esto no es audio").unwrap();
        assert!(read_metadata(&path).is_err());
    }
}
