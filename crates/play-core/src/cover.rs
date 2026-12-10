//! Bytes de la carátula de una pista: imagen incrustada o carátula de la carpeta.

use std::fs::File;
use std::path::Path;

use lofty::file::TaggedFileExt;
use lofty::picture::PictureType;
use symphonia::core::formats::FormatOptions;
use symphonia::core::formats::probe::Hint;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, StandardVisualKey};

use crate::tags::folder_cover;

/// La imagen (codificada: JPEG, PNG…) que mejor sirve de carátula para `path`: primero la
/// incrustada (preferiblemente la portada), luego la de la carpeta.
pub fn cover_bytes(path: &Path) -> Option<Vec<u8>> {
    embedded_lofty(path)
        .or_else(|| embedded_symphonia(path))
        .or_else(|| std::fs::read(folder_cover(path)?).ok())
}

fn embedded_lofty(path: &Path) -> Option<Vec<u8>> {
    let tagged = lofty::read_from_path(path).ok()?;
    let pictures: Vec<_> = tagged.tags().iter().flat_map(|t| t.pictures()).collect();
    pictures
        .iter()
        .find(|p| p.pic_type() == PictureType::CoverFront)
        .or_else(|| pictures.first())
        .map(|p| p.data().to_vec())
}

/// Para lo que lofty no lee (Matroska/WebM).
fn embedded_symphonia(path: &Path) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .ok()?;
    let rev = format.metadata().skip_to_latest()?.clone();
    let visuals: Vec<_> = std::iter::once(&rev.media)
        .chain(rev.per_track.iter().map(|t| &t.metadata))
        .flat_map(|m| m.visuals.iter())
        .collect();
    visuals
        .iter()
        .find(|v| v.usage == Some(StandardVisualKey::FrontCover))
        .or_else(|| visuals.first())
        .map(|v| v.data.to_vec())
}

#[cfg(test)]
mod tests {
    use lofty::config::WriteOptions;
    use lofty::picture::{MimeType, Picture};
    use lofty::tag::{Tag, TagExt, TagType};

    use super::*;

    /// WAV mínimo válido (PCM 16 bits mono, 100 muestras de silencio).
    fn write_wav(path: &Path) {
        let data_len: u32 = 200;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes()); // PCM
        b.extend_from_slice(&1u16.to_le_bytes()); // mono
        b.extend_from_slice(&8000u32.to_le_bytes());
        b.extend_from_slice(&16000u32.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        b.resize(b.len() + data_len as usize, 0);
        std::fs::write(path, b).unwrap();
    }

    fn picture(kind: PictureType, data: &[u8]) -> Picture {
        Picture::unchecked(data.to_vec())
            .pic_type(kind)
            .mime_type(MimeType::Png)
            .build()
    }

    #[test]
    fn prefiere_la_portada_incrustada() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("a.wav");
        write_wav(&wav);
        assert_eq!(cover_bytes(&wav), None);

        std::fs::write(dir.path().join("Cover.JPG"), b"carpeta").unwrap();
        assert_eq!(cover_bytes(&wav).as_deref(), Some(&b"carpeta"[..]));

        let mut tag = Tag::new(TagType::Id3v2);
        tag.push_picture(picture(PictureType::Artist, b"artista"));
        tag.push_picture(picture(PictureType::CoverFront, b"portada"));
        tag.save_to_path(&wav, WriteOptions::default()).unwrap();
        assert_eq!(cover_bytes(&wav).as_deref(), Some(&b"portada"[..]));
    }

    #[test]
    fn fichero_inexistente() {
        assert_eq!(cover_bytes(Path::new("/no/existe/x.flac")), None);
    }
}
