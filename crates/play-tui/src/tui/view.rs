//! Vistas de la biblioteca (lo que muestra el panel principal) y su contenido.

use play_core::model::{UNKNOWN_ALBUM, UNKNOWN_ARTIST};
use play_core::{AlbumSummary, ArtistSummary, CountSummary, Library, Playlist, PlaylistId, Track, TrackId};
use play_plugin_host::proto::Item;

/// Qué se está mostrando en el panel principal.
#[derive(Debug, Clone, PartialEq)]
pub enum View {
    Songs,
    Artists,
    Albums,
    /// Álbumes de un artista (`None` = sin artista).
    ArtistAlbums(Option<String>),
    AlbumTracks {
        artist: Option<String>,
        album: Option<String>,
    },
    Genres,
    GenreTracks(Option<String>),
    Years,
    YearTracks(Option<i32>),
    /// Resultados de una búsqueda.
    Results(String),
    Playlists,
    /// Pistas de una playlist (con su nombre, para el título).
    PlaylistTracks(PlaylistId, String),
    /// Una fuente de plugin, antes de buscar en ella.
    Source(String),
    /// Resultados de una búsqueda en un plugin (ya guardados en la biblioteca con `uri`), o
    /// el contenido de una de sus colecciones (`query` es entonces su título).
    PluginResults {
        plugin: String,
        query: String,
        ids: Vec<TrackId>,
    },
    /// Colecciones (playlists, canales…) que ha devuelto un plugin; se abren con `browse`.
    PluginCollections {
        plugin: String,
        query: String,
        items: Vec<Item>,
    },
    /// Descargas de plugins (el contenido lo pone `App`, no la biblioteca).
    Downloads,
}

/// Vistas raíz de la barra lateral, en orden.
pub const ROOTS: [(&str, View); 6] = [
    ("Canciones", View::Songs),
    ("Artistas", View::Artists),
    ("Álbumes", View::Albums),
    ("Géneros", View::Genres),
    ("Años", View::Years),
    ("Playlists", View::Playlists),
];

impl View {
    /// Nombre corto para la ruta de navegación.
    pub fn title(&self) -> String {
        match self {
            View::Songs => "Canciones".into(),
            View::Artists => "Artistas".into(),
            View::Albums => "Álbumes".into(),
            View::ArtistAlbums(a) => a.as_deref().unwrap_or(UNKNOWN_ARTIST).into(),
            View::AlbumTracks { album, .. } => album.as_deref().unwrap_or(UNKNOWN_ALBUM).into(),
            View::Genres => "Géneros".into(),
            View::GenreTracks(g) => g.as_deref().unwrap_or("Sin género").into(),
            View::Years => "Años".into(),
            View::YearTracks(y) => y.map_or_else(|| "Sin año".into(), |y| y.to_string()),
            View::Results(q) => format!("Búsqueda «{q}»"),
            View::Playlists => "Playlists".into(),
            View::PlaylistTracks(_, name) => name.clone(),
            View::Source(name) => name.clone(),
            View::PluginResults { query, .. } => format!("«{query}»"),
            View::PluginCollections { query, .. } => format!("Colecciones «{query}»"),
            View::Downloads => "Descargas".into(),
        }
    }

    /// Lee de la biblioteca lo que muestra esta vista.
    pub fn load(&self, lib: &Library) -> play_core::Result<Content> {
        Ok(match self {
            View::Songs => Content::Tracks(lib.all_tracks()?),
            View::Artists => Content::Artists(lib.artists()?),
            View::Albums => Content::Albums(lib.albums(None)?),
            View::ArtistAlbums(a) => Content::Albums(lib.artist_albums(a.as_deref())?),
            View::AlbumTracks { artist, album } => {
                Content::Tracks(lib.album_tracks(artist.as_deref(), album.as_deref())?)
            }
            View::Genres => Content::Genres(lib.genres()?),
            View::GenreTracks(g) => Content::Tracks(lib.genre_tracks(g.as_deref())?),
            View::Years => Content::Years(lib.years()?),
            View::YearTracks(y) => Content::Tracks(lib.year_tracks(*y)?),
            View::Results(q) => Content::Tracks(lib.search(q)?),
            View::Playlists => Content::Playlists(lib.playlists()?),
            View::PlaylistTracks(id, _) => Content::Tracks(lib.playlist_tracks(*id)?),
            View::Source(_) => Content::Tracks(Vec::new()),
            View::PluginResults { ids, .. } => Content::Tracks(lib.tracks_by_ids(ids)?),
            View::PluginCollections { items, .. } => Content::Collections(items.clone()),
            // Lo rellena el Runtime con `App::downloads_content`.
            View::Downloads => Content::Downloads(Vec::new()),
        })
    }

    /// Plugin de la vista, si es una fuente o sus resultados.
    pub fn plugin(&self) -> Option<&str> {
        match self {
            View::Source(name)
            | View::PluginResults { plugin: name, .. }
            | View::PluginCollections { plugin: name, .. } => Some(name),
            _ => None,
        }
    }

    /// Todas las pistas de la colección que representa la vista (para reproducirla o
    /// añadirla entera). Las vistas que no son colecciones de pistas dan una lista vacía.
    pub fn tracks(&self, lib: &Library) -> play_core::Result<Vec<Track>> {
        match self {
            View::ArtistAlbums(a) => lib.artist_tracks(a.as_deref()),
            _ => match self.load(lib)? {
                Content::Tracks(v) => Ok(v),
                _ => Ok(Vec::new()),
            },
        }
    }
}

/// Filas del panel principal.
#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Tracks(Vec<Track>),
    Artists(Vec<ArtistSummary>),
    Albums(Vec<AlbumSummary>),
    Genres(Vec<CountSummary<String>>),
    Years(Vec<CountSummary<i32>>),
    Playlists(Vec<Playlist>),
    /// Colecciones de un plugin.
    Collections(Vec<Item>),
    /// Trabajos de descarga (por su número de trabajo; el estado está en `App::downloads`).
    Downloads(Vec<u64>),
}

impl Default for Content {
    fn default() -> Self {
        Content::Tracks(Vec::new())
    }
}

/// Identifica una fila para conservar la selección al recargar.
#[derive(Debug, Clone, PartialEq)]
pub enum ItemKey {
    Track(TrackId),
    Name(Option<String>),
    Album(Option<String>, Option<String>),
    Year(Option<i32>),
    Playlist(PlaylistId),
    Uri(String),
    Job(u64),
}

impl Content {
    pub fn len(&self) -> usize {
        match self {
            Content::Tracks(v) => v.len(),
            Content::Artists(v) => v.len(),
            Content::Albums(v) => v.len(),
            Content::Genres(v) => v.len(),
            Content::Years(v) => v.len(),
            Content::Playlists(v) => v.len(),
            Content::Collections(v) => v.len(),
            Content::Downloads(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn key(&self, i: usize) -> Option<ItemKey> {
        Some(match self {
            Content::Tracks(v) => ItemKey::Track(v.get(i)?.id),
            Content::Artists(v) => ItemKey::Name(v.get(i)?.name.clone()),
            Content::Albums(v) => {
                let a = v.get(i)?;
                ItemKey::Album(a.artist.clone(), a.title.clone())
            }
            Content::Genres(v) => ItemKey::Name(v.get(i)?.value.clone()),
            Content::Years(v) => ItemKey::Year(v.get(i)?.value),
            Content::Playlists(v) => ItemKey::Playlist(v.get(i)?.id),
            Content::Collections(v) => ItemKey::Uri(v.get(i)?.uri.clone()),
            Content::Downloads(v) => ItemKey::Job(*v.get(i)?),
        })
    }

    pub fn position(&self, key: &ItemKey) -> Option<usize> {
        (0..self.len()).find(|&i| self.key(i).as_ref() == Some(key))
    }

    /// Vista a la que se entra al activar la fila `i` (`None` si es una pista).
    pub fn child(&self, i: usize) -> Option<View> {
        match self {
            // Las pistas se reproducen; las colecciones de plugins y las descargas se activan
            // aparte (hace falta el plugin).
            Content::Tracks(_) | Content::Collections(_) | Content::Downloads(_) => None,
            Content::Artists(v) => Some(View::ArtistAlbums(v.get(i)?.name.clone())),
            Content::Albums(v) => {
                let a = v.get(i)?;
                Some(View::AlbumTracks {
                    artist: a.artist.clone(),
                    album: a.title.clone(),
                })
            }
            Content::Genres(v) => Some(View::GenreTracks(v.get(i)?.value.clone())),
            Content::Years(v) => Some(View::YearTracks(v.get(i)?.value)),
            Content::Playlists(v) => {
                let p = v.get(i)?;
                Some(View::PlaylistTracks(p.id, p.name.clone()))
            }
        }
    }

    /// «12 pistas», «3 álbumes»…
    pub fn summary(&self) -> String {
        let n = self.len();
        let (one, many) = match self {
            Content::Tracks(_) => ("pista", "pistas"),
            Content::Artists(_) => ("artista", "artistas"),
            Content::Albums(_) => ("álbum", "álbumes"),
            Content::Genres(_) => ("género", "géneros"),
            Content::Years(_) => ("año", "años"),
            Content::Playlists(_) => ("playlist", "playlists"),
            Content::Collections(_) => ("colección", "colecciones"),
            Content::Downloads(_) => ("descarga", "descargas"),
        };
        format!("{n} {}", if n == 1 { one } else { many })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hijos_y_claves() {
        let c = Content::Artists(vec![
            ArtistSummary {
                name: Some("Queen".into()),
                albums: 2,
                tracks: 3,
            },
            ArtistSummary {
                name: None,
                albums: 1,
                tracks: 1,
            },
        ]);
        assert_eq!(c.child(0), Some(View::ArtistAlbums(Some("Queen".into()))));
        assert_eq!(c.child(1), Some(View::ArtistAlbums(None)));
        assert_eq!(c.child(2), None);
        assert_eq!(c.position(&ItemKey::Name(None)), Some(1));
        assert_eq!(c.summary(), "2 artistas");
        assert_eq!(View::ArtistAlbums(None).title(), UNKNOWN_ARTIST);
        assert_eq!(View::YearTracks(Some(1975)).title(), "1975");
    }
}
