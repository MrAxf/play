//! Biblioteca en SQLite.

mod playlists;
mod schema;

pub use playlists::ImportReport;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::error::{CoreError, Result};
use crate::model::{
    AlbumSummary, ArtistSummary, CountSummary, NewTrack, RemoteTrack, Track, TrackId, TrackMeta,
};
use crate::query::{self, Query};
use crate::text::fold;

/// Columnas de `tracks` en el orden que espera [`row_to_track`].
pub(crate) const TRACK_COLS: &str = "id, path, uri, source, title, artist, album_artist, album, genre, \
     year, track_no, disc_no, duration_ms, has_cover, added_at";

/// Orden por defecto de las listas de pistas: artista del álbum, año, álbum, disco, pista.
pub(crate) const DEFAULT_ORDER: &str = "fold(COALESCE(album_artist, artist, '')), year, \
     fold(COALESCE(album, '')), disc_no, track_no, fold(COALESCE(title, path, uri))";

/// Condición de las pistas locales. Las vistas y la búsqueda de la biblioteca solo muestran
/// estas; las de plugins (con `uri`) solo se ven en playlists, en la cola y en sus resultados.
pub(crate) const LOCAL: &str = "path IS NOT NULL";

/// Datos de una pista local que el escaneo necesita para saber si ha cambiado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexEntry {
    pub id: TrackId,
    pub mtime: i64,
    pub size: u64,
}

/// La biblioteca: una conexión a `library.db`.
///
/// Para escanear en segundo plano mientras la interfaz consulta, se abre otra `Library` sobre
/// el mismo fichero en el hilo del escaneo (la BD está en modo WAL).
pub struct Library {
    pub(crate) conn: Connection,
}

impl Library {
    /// Abre (o crea) la biblioteca en `path` y aplica las migraciones pendientes.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| CoreError::io(dir, e))?;
        }
        Self::init(Connection::open(path)?)
    }

    /// Biblioteca en memoria (tests).
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.create_scalar_function(
            "fold",
            1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| Ok(ctx.get::<Option<String>>(0)?.map(|s| fold(&s))),
        )?;
        schema::migrations().to_latest(&mut conn)?;
        Ok(Self { conn })
    }

    /// Número de pistas locales.
    pub fn count(&self) -> Result<u64> {
        let sql = format!("SELECT COUNT(*) FROM tracks WHERE {LOCAL}");
        let n: i64 = self.conn.query_row(&sql, [], |r| r.get(0))?;
        Ok(n as u64)
    }

    pub fn track(&self, id: TrackId) -> Result<Option<Track>> {
        let sql = format!("SELECT {TRACK_COLS} FROM tracks WHERE id = ?1");
        Ok(self.conn.query_row(&sql, [id], row_to_track).optional()?)
    }

    pub fn track_by_path(&self, path: &Path) -> Result<Option<Track>> {
        let sql = format!("SELECT {TRACK_COLS} FROM tracks WHERE path = ?1");
        Ok(self
            .conn
            .query_row(&sql, [path_key(path)], row_to_track)
            .optional()?)
    }

    /// Todas las pistas locales, en el orden por defecto.
    pub fn all_tracks(&self) -> Result<Vec<Track>> {
        self.tracks_where("1", [])
    }

    /// Artistas (por artista del álbum), con su número de álbumes y pistas.
    pub fn artists(&self) -> Result<Vec<ArtistSummary>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT COALESCE(album_artist, artist) AS a, COUNT(DISTINCT album), COUNT(*)
             FROM tracks WHERE {LOCAL} GROUP BY a ORDER BY a IS NULL, fold(a)"
        ))?;
        let rows = stmt.query_map([], |r| {
            Ok(ArtistSummary {
                name: r.get(0)?,
                albums: r.get(1)?,
                tracks: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Álbumes, de todos los artistas o solo de `artist` (artista del álbum).
    pub fn albums(&self, artist: Option<&str>) -> Result<Vec<AlbumSummary>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT COALESCE(album_artist, artist) AS a, album, MIN(year), COUNT(*),
                    COALESCE(SUM(duration_ms), 0)
             FROM tracks
             WHERE {LOCAL} AND (?1 IS NULL OR a = ?1)
             GROUP BY a, album
             ORDER BY a IS NULL, fold(a), MIN(year), album IS NULL, fold(album)"
        ))?;
        let rows = stmt.query_map([artist], |r| {
            Ok(AlbumSummary {
                artist: r.get(0)?,
                title: r.get(1)?,
                year: r.get(2)?,
                tracks: r.get(3)?,
                duration: Duration::from_millis(r.get::<_, i64>(4)?.max(0) as u64),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Pistas de un álbum, por disco y número de pista. `None` busca las que no tienen valor.
    pub fn album_tracks(&self, artist: Option<&str>, album: Option<&str>) -> Result<Vec<Track>> {
        self.tracks_where(
            "COALESCE(album_artist, artist) IS ?1 AND album IS ?2",
            rusqlite::params_from_iter([artist, album]),
        )
    }

    /// Álbumes de un artista (artista del álbum). `None` = los álbumes sin artista.
    pub fn artist_albums(&self, artist: Option<&str>) -> Result<Vec<AlbumSummary>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT COALESCE(album_artist, artist) AS a, album, MIN(year), COUNT(*),
                    COALESCE(SUM(duration_ms), 0)
             FROM tracks
             WHERE {LOCAL} AND a IS ?1
             GROUP BY a, album
             ORDER BY MIN(year), album IS NULL, fold(album)"
        ))?;
        let rows = stmt.query_map([artist], |r| {
            Ok(AlbumSummary {
                artist: r.get(0)?,
                title: r.get(1)?,
                year: r.get(2)?,
                tracks: r.get(3)?,
                duration: Duration::from_millis(r.get::<_, i64>(4)?.max(0) as u64),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Todas las pistas de un artista (artista del álbum). `None` = las que no tienen.
    pub fn artist_tracks(&self, artist: Option<&str>) -> Result<Vec<Track>> {
        self.tracks_where("COALESCE(album_artist, artist) IS ?1", [artist])
    }

    /// Pistas de un género. `None` busca las que no tienen género.
    pub fn genre_tracks(&self, genre: Option<&str>) -> Result<Vec<Track>> {
        self.tracks_where("genre IS ?1", [genre])
    }

    /// Pistas de un año. `None` busca las que no tienen año.
    pub fn year_tracks(&self, year: Option<i32>) -> Result<Vec<Track>> {
        self.tracks_where("year IS ?1", [year])
    }

    pub fn genres(&self) -> Result<Vec<CountSummary<String>>> {
        self.counts("genre", "ORDER BY value IS NULL, fold(value)")
    }

    /// Años, del más reciente al más antiguo.
    pub fn years(&self) -> Result<Vec<CountSummary<i32>>> {
        self.counts("year", "ORDER BY value IS NULL, value DESC")
    }

    fn counts<T: rusqlite::types::FromSql>(&self, col: &str, order: &str) -> Result<Vec<CountSummary<T>>> {
        let sql = format!("SELECT {col} AS value, COUNT(*) FROM tracks WHERE {LOCAL} GROUP BY value {order}");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], |r| {
            Ok(CountSummary {
                value: r.get(0)?,
                tracks: r.get(1)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Busca con la sintaxis de consultas (`artist:queen year:1975..1980 bohemian`).
    pub fn search(&self, text: &str) -> Result<Vec<Track>> {
        let q = query::parse(text)?;
        self.query(&q)
    }

    /// Ejecuta una consulta ya analizada.
    pub fn query(&self, q: &Query) -> Result<Vec<Track>> {
        query::execute(self, q)
    }

    /// Pistas locales que cumplen `cond`, en el orden por defecto.
    pub(crate) fn tracks_where(&self, cond: &str, params: impl rusqlite::Params) -> Result<Vec<Track>> {
        let sql =
            format!("SELECT {TRACK_COLS} FROM tracks WHERE {LOCAL} AND ({cond}) ORDER BY {DEFAULT_ORDER}");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params, row_to_track)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// `ruta → (id, mtime, tamaño)` de todas las pistas locales.
    pub fn local_index(&self) -> Result<HashMap<PathBuf, IndexEntry>> {
        let mut stmt = self.conn.prepare(
            "SELECT path, id, COALESCE(mtime, 0), COALESCE(size, 0) FROM tracks WHERE path IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                PathBuf::from(r.get::<_, String>(0)?),
                IndexEntry {
                    id: r.get(1)?,
                    mtime: r.get(2)?,
                    size: r.get::<_, i64>(3)?.max(0) as u64,
                },
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Inserta o actualiza pistas locales (por ruta) en una sola transacción.
    pub fn upsert_tracks(&mut self, tracks: &[NewTrack]) -> Result<()> {
        let now = unix_now();
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO tracks (path, source, title, artist, album_artist, album, genre, year,
                                     track_no, disc_no, duration_ms, has_cover, mtime, size, added_at)
                 VALUES (?1, 'local', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                 ON CONFLICT(path) DO UPDATE SET
                    title = excluded.title, artist = excluded.artist,
                    album_artist = excluded.album_artist, album = excluded.album,
                    genre = excluded.genre, year = excluded.year, track_no = excluded.track_no,
                    disc_no = excluded.disc_no, duration_ms = excluded.duration_ms,
                    has_cover = excluded.has_cover, mtime = excluded.mtime, size = excluded.size",
            )?;
            for t in tracks {
                let m = &t.meta;
                stmt.execute(params![
                    path_key(&t.path),
                    m.title,
                    m.artist,
                    m.album_artist,
                    m.album,
                    m.genre,
                    m.year,
                    m.track_no,
                    m.disc_no,
                    m.duration.map(|d| d.as_millis() as i64),
                    m.has_cover,
                    t.mtime,
                    t.size as i64,
                    now,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Pistas por id, en el orden dado (las que no existen se omiten). Locales y remotas.
    pub fn tracks_by_ids(&self, ids: &[TrackId]) -> Result<Vec<Track>> {
        let mut found: HashMap<TrackId, Track> = HashMap::with_capacity(ids.len());
        // Por tandas, para no pasar del límite de parámetros de SQLite.
        for chunk in ids.chunks(500) {
            let marks = vec!["?"; chunk.len()].join(",");
            let sql = format!("SELECT {TRACK_COLS} FROM tracks WHERE id IN ({marks})");
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(chunk), row_to_track)?;
            for t in rows {
                let t = t?;
                found.insert(t.id, t);
            }
        }
        Ok(ids.iter().filter_map(|id| found.get(id).cloned()).collect())
    }

    /// Inserta o actualiza pistas de un plugin (por `uri`, que conserva el id) y las devuelve
    /// en el mismo orden. Si ese `uri` ya es de una pista local (una descarga, ver
    /// [`Library::link_download`]), se devuelve la local sin tocarla.
    pub fn upsert_remote(&mut self, source: &str, tracks: &[RemoteTrack]) -> Result<Vec<Track>> {
        let now = unix_now();
        let tx = self.conn.transaction()?;
        let mut ids = Vec::with_capacity(tracks.len());
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO tracks (uri, source, title, artist, album, duration_ms, thumbnail, added_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(uri) DO UPDATE SET
                    source = excluded.source, title = excluded.title, artist = excluded.artist,
                    album = excluded.album, duration_ms = excluded.duration_ms,
                    thumbnail = excluded.thumbnail
                 WHERE path IS NULL
                 RETURNING id",
            )?;
            let mut by_uri = tx.prepare_cached("SELECT id FROM tracks WHERE uri = ?1")?;
            for t in tracks {
                let id: Option<TrackId> = stmt
                    .query_row(
                        params![
                            t.uri,
                            source,
                            t.title,
                            t.artist,
                            t.album,
                            t.duration.map(|d| d.as_millis() as i64),
                            t.thumbnail,
                            now,
                        ],
                        |r| r.get(0),
                    )
                    .optional()?;
                let id = match id {
                    Some(id) => id,
                    None => by_uri.query_row([&t.uri], |r| r.get(0))?,
                };
                ids.push(id);
            }
        }
        tx.commit()?;
        self.tracks_by_ids(&ids)
    }

    /// Miniatura (URL) de una pista de plugin, si la tiene.
    pub fn thumbnail(&self, id: TrackId) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT thumbnail FROM tracks WHERE id = ?1", [id], |r| r.get(0))
            .optional()?
            .flatten())
    }

    /// Una pista de plugin se ha descargado en `path`: indexa el fichero y sustituye la remota
    /// por la local (ver [`Library::relink`]). Devuelve la pista local.
    pub fn link_download(&mut self, remote: TrackId, path: &Path) -> Result<Track> {
        let local = self.index_file(path)?;
        self.relink(remote, local.id)?;
        Ok(self.track(local.id)?.unwrap_or(local))
    }

    /// Sustituye la pista remota `remote` por la local `local`: sus apariciones en playlists
    /// pasan a la local, la remota se borra y la local se queda con su `uri` (así, al volver
    /// a buscarla en el plugin, sale la local). No hace nada si `remote` ya no existe o es local.
    pub fn relink(&mut self, remote: TrackId, local: TrackId) -> Result<()> {
        if remote == local {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        let uri: Option<String> = tx
            .query_row(
                "SELECT uri FROM tracks WHERE id = ?1 AND path IS NULL",
                [remote],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if let Some(uri) = uri {
            tx.execute(
                "UPDATE playlist_items SET track_id = ?2 WHERE track_id = ?1",
                [remote, local],
            )?;
            tx.execute("DELETE FROM tracks WHERE id = ?1", [remote])?;
            tx.execute("UPDATE tracks SET uri = ?2 WHERE id = ?1", params![local, uri])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Borra las pistas de plugins que no están en ninguna playlist ni en `keep` (la cola).
    /// Devuelve cuántas se borraron.
    pub fn prune_remote(&mut self, keep: &[TrackId]) -> Result<usize> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "CREATE TEMP TABLE IF NOT EXISTS keep_ids (id INTEGER PRIMARY KEY)",
            [],
        )?;
        tx.execute("DELETE FROM keep_ids", [])?;
        {
            let mut stmt = tx.prepare_cached("INSERT OR IGNORE INTO keep_ids (id) VALUES (?1)")?;
            for id in keep {
                stmt.execute([id])?;
            }
        }
        let n = tx.execute(
            "DELETE FROM tracks WHERE path IS NULL
               AND id NOT IN (SELECT track_id FROM playlist_items)
               AND id NOT IN (SELECT id FROM keep_ids)",
            [],
        )?;
        tx.execute("DELETE FROM keep_ids", [])?;
        tx.commit()?;
        Ok(n)
    }

    /// Indexa un único fichero (p. ej. una descarga terminada) y devuelve la pista.
    pub fn index_file(&mut self, path: &Path) -> Result<Track> {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let md = std::fs::metadata(&path).map_err(|e| CoreError::io(&path, e))?;
        let meta = crate::tags::read_metadata(&path).map_err(|msg| CoreError::Tags {
            path: path.clone(),
            msg,
        })?;
        let mtime = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(0);
        self.upsert_tracks(&[NewTrack {
            path: path.clone(),
            mtime,
            size: md.len(),
            meta,
        }])?;
        self.track_by_path(&path)?
            .ok_or_else(|| CoreError::io(&path, std::io::Error::other("no se guardó")))
    }

    /// Cambia la ruta de una pista local (el fichero se ha movido o renombrado). Conserva el
    /// id, así que sigue en sus playlists. Si ya había otra pista con la ruta nueva, se borra.
    pub fn move_track(&mut self, id: TrackId, new_path: &Path) -> Result<()> {
        let key = path_key(new_path);
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM tracks WHERE path = ?1 AND id != ?2",
            params![key, id],
        )?;
        tx.execute(
            "UPDATE tracks SET path = ?2 WHERE id = ?1 AND path IS NOT NULL",
            params![id, key],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Borra pistas (y sus apariciones en playlists).
    pub fn remove_tracks(&mut self, ids: &[TrackId]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached("DELETE FROM tracks WHERE id = ?1")?;
            for id in ids {
                stmt.execute([id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}

/// Clave con la que se guarda una ruta en la BD.
pub(crate) fn path_key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(crate) fn row_to_track(r: &Row<'_>) -> rusqlite::Result<Track> {
    Ok(Track {
        id: r.get(0)?,
        path: r.get::<_, Option<String>>(1)?.map(PathBuf::from),
        uri: r.get(2)?,
        source: r.get(3)?,
        meta: TrackMeta {
            title: r.get(4)?,
            artist: r.get(5)?,
            album_artist: r.get(6)?,
            album: r.get(7)?,
            genre: r.get(8)?,
            year: r.get(9)?,
            track_no: r.get(10)?,
            disc_no: r.get(11)?,
            duration: r
                .get::<_, Option<i64>>(12)?
                .map(|ms| Duration::from_millis(ms.max(0) as u64)),
            has_cover: r.get(13)?,
        },
        added_at: r.get(14)?,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn track(path: &str, meta: TrackMeta) -> NewTrack {
        NewTrack {
            path: path.into(),
            mtime: 1,
            size: 100,
            meta,
        }
    }

    pub(crate) fn meta(artist: &str, album: &str, title: &str, year: i32, no: u32) -> TrackMeta {
        TrackMeta {
            title: Some(title.into()),
            artist: Some(artist.into()),
            album: Some(album.into()),
            year: Some(year),
            track_no: Some(no),
            duration: Some(Duration::from_secs(200)),
            ..Default::default()
        }
    }

    #[test]
    fn abrir_dos_veces_es_idempotente() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lib.db");
        let mut lib = Library::open(&path).unwrap();
        lib.upsert_tracks(&[track("/m/a.flac", TrackMeta::default())])
            .unwrap();
        drop(lib);
        let lib = Library::open(&path).unwrap();
        assert_eq!(lib.count().unwrap(), 1);
    }

    #[test]
    fn upsert_inserta_y_actualiza() {
        let mut lib = Library::open_in_memory().unwrap();
        lib.upsert_tracks(&[track("/m/a.flac", meta("Queen", "A Night", "Uno", 1975, 1))])
            .unwrap();
        let first = lib.track_by_path(Path::new("/m/a.flac")).unwrap().unwrap();
        assert_eq!(first.meta.title.as_deref(), Some("Uno"));
        assert_eq!(first.meta.duration, Some(Duration::from_secs(200)));
        assert_eq!(first.source, "local");

        let mut changed = track("/m/a.flac", meta("Queen", "A Night", "Uno bis", 1975, 1));
        changed.mtime = 2;
        lib.upsert_tracks(&[changed]).unwrap();
        let second = lib.track(first.id).unwrap().unwrap();
        assert_eq!(second.meta.title.as_deref(), Some("Uno bis"));
        assert_eq!(second.added_at, first.added_at);
        assert_eq!(lib.count().unwrap(), 1);
        assert_eq!(lib.local_index().unwrap()[Path::new("/m/a.flac")].mtime, 2);

        lib.remove_tracks(&[first.id]).unwrap();
        assert_eq!(lib.count().unwrap(), 0);
    }

    fn remote(uri: &str, title: &str) -> RemoteTrack {
        RemoteTrack {
            uri: uri.into(),
            title: Some(title.into()),
            artist: Some("Echo".into()),
            album: None,
            duration: Some(Duration::from_secs(60)),
            thumbnail: Some(format!("https://img/{uri}.jpg")),
        }
    }

    #[test]
    fn una_descarga_sustituye_a_la_remota() {
        let mut lib = Library::open_in_memory().unwrap();
        let r = lib
            .upsert_remote("yt", &[remote("yt:a", "A"), remote("yt:b", "B")])
            .unwrap();
        assert_eq!(
            lib.thumbnail(r[0].id).unwrap().as_deref(),
            Some("https://img/yt:a.jpg")
        );
        let pl = lib.create_playlist("Mezcla").unwrap();
        lib.add_to_playlist(pl, &[r[1].id, r[0].id, r[1].id]).unwrap();

        // La descarga de B ya indexada como pista local.
        lib.upsert_tracks(&[track("/m/YouTube/B.opus", meta("Canal", "", "B", 0, 0))])
            .unwrap();
        let local = lib
            .track_by_path(Path::new("/m/YouTube/B.opus"))
            .unwrap()
            .unwrap();
        lib.relink(r[1].id, local.id).unwrap();

        assert!(lib.track(r[1].id).unwrap().is_none());
        let ids: Vec<_> = lib.playlist_tracks(pl).unwrap().iter().map(|t| t.id).collect();
        assert_eq!(ids, [local.id, r[0].id, local.id]);
        let local = lib.track(local.id).unwrap().unwrap();
        assert_eq!(local.uri.as_deref(), Some("yt:b"));
        assert_eq!(local.display_title(), "B");

        // Volver a buscarla en el plugin devuelve la local, sin tocar sus metadatos.
        let again = lib
            .upsert_remote("yt", &[remote("yt:b", "B (Official Video)")])
            .unwrap();
        assert_eq!(again[0].id, local.id);
        assert_eq!(again[0].display_title(), "B");
        assert!(again[0].path.is_some());
        // Un reescaneo no le quita el uri.
        lib.upsert_tracks(&[track("/m/YouTube/B.opus", meta("Canal", "", "B", 0, 0))])
            .unwrap();
        assert_eq!(lib.track(local.id).unwrap().unwrap().uri.as_deref(), Some("yt:b"));

        // Repetir (la remota ya no existe) no hace nada.
        lib.relink(r[1].id, local.id).unwrap();
        assert_eq!(lib.playlist_tracks(pl).unwrap().len(), 3);
    }

    #[test]
    fn pistas_remotas_por_uri() {
        let mut lib = Library::open_in_memory().unwrap();
        lib.upsert_tracks(&[track("/m/a.flac", meta("Queen", "A Night", "Uno", 1975, 1))])
            .unwrap();
        let first = lib
            .upsert_remote("echo", &[remote("echo:b", "B"), remote("echo:a", "A")])
            .unwrap();
        let titles: Vec<_> = first.iter().map(|t| t.display_title()).collect();
        assert_eq!(titles, ["B", "A"]);
        assert_eq!(first[0].source, "echo");
        assert_eq!(first[0].uri.as_deref(), Some("echo:b"));
        assert!(first[0].path.is_none());

        // Repetir actualiza y conserva los ids.
        let again = lib.upsert_remote("echo", &[remote("echo:a", "A bis")]).unwrap();
        assert_eq!(again[0].id, first[1].id);
        assert_eq!(again[0].display_title(), "A bis");

        // Las vistas de la biblioteca solo ven las locales.
        assert_eq!(lib.count().unwrap(), 1);
        assert_eq!(lib.all_tracks().unwrap().len(), 1);
        assert_eq!(lib.artists().unwrap().len(), 1);
        assert_eq!(lib.albums(None).unwrap().len(), 1);
        assert_eq!(lib.genres().unwrap()[0].tracks, 1);
        assert!(lib.search("echo").unwrap().is_empty());
        // Por id se ven todas, en el orden pedido.
        let ids = [first[1].id, 99, first[0].id];
        let got: Vec<_> = lib.tracks_by_ids(&ids).unwrap().iter().map(|t| t.id).collect();
        assert_eq!(got, [first[1].id, first[0].id]);
    }

    #[test]
    fn limpieza_de_remotas() {
        let mut lib = Library::open_in_memory().unwrap();
        lib.upsert_tracks(&[track("/m/a.flac", TrackMeta::default())])
            .unwrap();
        let r = lib
            .upsert_remote(
                "echo",
                &[remote("e:1", "1"), remote("e:2", "2"), remote("e:3", "3")],
            )
            .unwrap();
        let pl = lib.create_playlist("Mezcla").unwrap();
        lib.add_to_playlist(pl, &[r[0].id]).unwrap();
        assert_eq!(lib.prune_remote(&[r[1].id]).unwrap(), 1);
        assert!(lib.track(r[2].id).unwrap().is_none());
        assert!(lib.track(r[0].id).unwrap().is_some());
        assert!(lib.track(r[1].id).unwrap().is_some());
        assert_eq!(lib.count().unwrap(), 1);
        // Sin nada que conservar se va la de la cola, pero no la de la playlist.
        assert_eq!(lib.prune_remote(&[]).unwrap(), 1);
        assert_eq!(lib.playlist_tracks(pl).unwrap().len(), 1);
    }

    #[test]
    fn indexar_un_fichero_que_no_es_audio_da_error() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("x.opus");
        std::fs::write(&f, b"no es audio").unwrap();
        let mut lib = Library::open_in_memory().unwrap();
        assert!(matches!(lib.index_file(&f), Err(CoreError::Tags { .. })));
        assert!(lib.index_file(&dir.path().join("no.flac")).is_err());
        assert_eq!(lib.count().unwrap(), 0);
    }

    #[test]
    fn vistas_agrupadas() {
        let mut lib = Library::open_in_memory().unwrap();
        let mut compilation = meta("Varios", "Éxitos", "Tema", 1990, 1);
        compilation.album_artist = Some("Recopilatorio".into());
        compilation.genre = Some("Pop".into());
        let mut rock = meta("Queen", "A Night", "B", 1975, 2);
        rock.genre = Some("Rock".into());
        lib.upsert_tracks(
            &[
                rock,
                meta("Queen", "A Night", "A", 1975, 1),
                meta("Queen", "Jazz", "C", 1978, 1),
                compilation,
                TrackMeta::default(),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, m)| track(&format!("/m/{i}.flac"), m))
            .collect::<Vec<_>>(),
        )
        .unwrap();

        let artists = lib.artists().unwrap();
        let names: Vec<_> = artists.iter().map(|a| a.name.as_deref()).collect();
        assert_eq!(names, [Some("Queen"), Some("Recopilatorio"), None]);
        assert_eq!((artists[0].albums, artists[0].tracks), (2, 3));

        let albums = lib.albums(Some("Queen")).unwrap();
        let titles: Vec<_> = albums.iter().map(|a| a.title.as_deref().unwrap()).collect();
        assert_eq!(titles, ["A Night", "Jazz"]);
        assert_eq!(albums[0].duration, Duration::from_secs(400));
        assert_eq!(lib.albums(None).unwrap().len(), 4);

        let tracks = lib.album_tracks(Some("Queen"), Some("A Night")).unwrap();
        let t: Vec<_> = tracks.iter().map(|t| t.display_title()).collect();
        assert_eq!(t, ["A", "B"]);
        assert_eq!(lib.album_tracks(None, None).unwrap().len(), 1);

        let genres = lib.genres().unwrap();
        let g: Vec<_> = genres.iter().map(|g| (g.value.as_deref(), g.tracks)).collect();
        assert_eq!(g, [(Some("Pop"), 1), (Some("Rock"), 1), (None, 3)]);

        let years: Vec<_> = lib.years().unwrap().iter().map(|y| y.value).collect();
        assert_eq!(years, [Some(1990), Some(1978), Some(1975), None]);

        let own: Vec<_> = lib
            .artist_albums(Some("Queen"))
            .unwrap()
            .into_iter()
            .map(|a| a.title.unwrap())
            .collect();
        assert_eq!(own, ["A Night", "Jazz"]);
        let orphan = lib.artist_albums(None).unwrap();
        assert_eq!((orphan.len(), orphan[0].title.as_deref()), (1, None));

        assert_eq!(lib.genre_tracks(Some("Rock")).unwrap().len(), 1);
        assert_eq!(lib.genre_tracks(None).unwrap().len(), 3);
        assert_eq!(lib.year_tracks(Some(1975)).unwrap().len(), 2);
        assert_eq!(lib.year_tracks(None).unwrap().len(), 1);
    }
}
