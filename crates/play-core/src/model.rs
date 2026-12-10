use std::path::{Path, PathBuf};
use std::time::Duration;

/// Identificador de una pista en la biblioteca.
pub type TrackId = i64;

/// Identificador de una playlist.
pub type PlaylistId = i64;

/// Metadatos de una pista. Los campos vacíos se guardan como `None`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackMeta {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
    pub year: Option<i32>,
    pub track_no: Option<u32>,
    pub disc_no: Option<u32>,
    pub duration: Option<Duration>,
    /// Tiene carátula: imagen incrustada o `cover.jpg`/`folder.jpg`… en la carpeta.
    pub has_cover: bool,
}

/// Pista local lista para insertar o actualizar (resultado del escaneo).
#[derive(Debug, Clone, PartialEq)]
pub struct NewTrack {
    pub path: PathBuf,
    /// Fecha de modificación del fichero (ns desde la época Unix).
    pub mtime: i64,
    pub size: u64,
    pub meta: TrackMeta,
}

/// Pista de un plugin, para guardarla en la biblioteca ([`crate::Library::upsert_remote`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteTrack {
    /// Identificador del plugin (`yt:ID`…), único en toda la biblioteca.
    pub uri: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration: Option<Duration>,
    /// URL de la miniatura (carátula mientras suena).
    pub thumbnail: Option<String>,
}

/// Pista de la biblioteca.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub id: TrackId,
    /// Ruta del fichero (pistas locales).
    pub path: Option<PathBuf>,
    /// URI de plugin (`yt:ID`…).
    pub uri: Option<String>,
    /// `"local"` o el nombre del plugin.
    pub source: String,
    pub meta: TrackMeta,
    /// Momento en que se añadió (s desde la época Unix).
    pub added_at: i64,
}

pub const UNKNOWN_ARTIST: &str = "Artista desconocido";
pub const UNKNOWN_ALBUM: &str = "Álbum desconocido";

impl Track {
    /// Título para mostrar: el de los tags o, si no hay, el nombre del fichero.
    pub fn display_title(&self) -> String {
        if let Some(t) = &self.meta.title {
            return t.clone();
        }
        if let Some(stem) = self.path.as_deref().and_then(Path::file_stem) {
            return stem.to_string_lossy().into_owned();
        }
        self.uri.clone().unwrap_or_default()
    }

    pub fn display_artist(&self) -> &str {
        self.meta
            .artist
            .as_deref()
            .or(self.meta.album_artist.as_deref())
            .unwrap_or(UNKNOWN_ARTIST)
    }

    pub fn display_album(&self) -> &str {
        self.meta.album.as_deref().unwrap_or(UNKNOWN_ALBUM)
    }

    /// Artista con el que se agrupa el álbum (`album_artist`, o si no `artist`).
    pub fn group_artist(&self) -> Option<&str> {
        self.meta.album_artist.as_deref().or(self.meta.artist.as_deref())
    }
}

/// Resumen de un artista (agrupado por artista del álbum).
#[derive(Debug, Clone, PartialEq)]
pub struct ArtistSummary {
    /// `None` = pistas sin artista.
    pub name: Option<String>,
    pub albums: u32,
    pub tracks: u32,
}

/// Resumen de un álbum.
#[derive(Debug, Clone, PartialEq)]
pub struct AlbumSummary {
    /// Artista del álbum (`album_artist` o `artist`); `None` si no hay ninguno.
    pub artist: Option<String>,
    /// `None` = pistas sin álbum.
    pub title: Option<String>,
    pub year: Option<i32>,
    pub tracks: u32,
    pub duration: Duration,
}

/// Resumen de un género o de un año.
#[derive(Debug, Clone, PartialEq)]
pub struct CountSummary<T> {
    pub value: Option<T>,
    pub tracks: u32,
}

/// Playlist con su resumen.
#[derive(Debug, Clone, PartialEq)]
pub struct Playlist {
    pub id: PlaylistId,
    pub name: String,
    /// Momento en que se creó (s desde la época Unix).
    pub created_at: i64,
    pub tracks: u32,
    pub duration: Duration,
}
