//! Playlists, ajustes (`settings`) e import/export M3U8.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{ErrorCode, OptionalExtension, params};

use super::{Library, TRACK_COLS, path_key, row_to_track, unix_now};
use crate::error::{CoreError, Result};
use crate::m3u::{self, Target};
use crate::model::{Playlist, PlaylistId, Track, TrackId};

/// Resultado de importar una playlist.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportReport {
    pub id: PlaylistId,
    /// Nombre final (con sufijo si el pedido ya existía).
    pub name: String,
    pub matched: usize,
    /// Entradas que no están en la biblioteca.
    pub missing: Vec<String>,
}

const PLAYLIST_SELECT: &str = "SELECT p.id, p.name, p.created_at, COUNT(t.id),
            COALESCE(SUM(t.duration_ms), 0)
     FROM playlists p
     LEFT JOIN playlist_items pi ON pi.playlist_id = p.id
     LEFT JOIN tracks t ON t.id = pi.track_id";

fn row_to_playlist(r: &rusqlite::Row<'_>) -> rusqlite::Result<Playlist> {
    Ok(Playlist {
        id: r.get(0)?,
        name: r.get(1)?,
        created_at: r.get(2)?,
        tracks: r.get(3)?,
        duration: Duration::from_millis(r.get::<_, i64>(4)?.max(0) as u64),
    })
}

fn clean_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(CoreError::EmptyName);
    }
    Ok(name.to_owned())
}

/// Traduce la violación de `UNIQUE(name)` a un error legible.
fn unique_err(e: rusqlite::Error, name: &str) -> CoreError {
    match e.sqlite_error_code() {
        Some(ErrorCode::ConstraintViolation) => CoreError::PlaylistExists(name.to_owned()),
        _ => CoreError::Db(e),
    }
}

impl Library {
    /// Todas las playlists, por nombre.
    pub fn playlists(&self) -> Result<Vec<Playlist>> {
        let sql = format!("{PLAYLIST_SELECT} GROUP BY p.id ORDER BY fold(p.name)");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_playlist)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn playlist(&self, id: PlaylistId) -> Result<Option<Playlist>> {
        let sql = format!("{PLAYLIST_SELECT} WHERE p.id = ?1 GROUP BY p.id");
        Ok(self.conn.query_row(&sql, [id], row_to_playlist).optional()?)
    }

    pub fn playlist_by_name(&self, name: &str) -> Result<Option<Playlist>> {
        let sql = format!("{PLAYLIST_SELECT} WHERE p.name = ?1 GROUP BY p.id");
        Ok(self
            .conn
            .query_row(&sql, [name.trim()], row_to_playlist)
            .optional()?)
    }

    pub fn create_playlist(&mut self, name: &str) -> Result<PlaylistId> {
        let name = clean_name(name)?;
        self.conn
            .execute(
                "INSERT INTO playlists (name, created_at) VALUES (?1, ?2)",
                params![name, unix_now()],
            )
            .map_err(|e| unique_err(e, &name))?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn rename_playlist(&mut self, id: PlaylistId, name: &str) -> Result<()> {
        let name = clean_name(name)?;
        let n = self
            .conn
            .execute("UPDATE playlists SET name = ?1 WHERE id = ?2", params![name, id])
            .map_err(|e| unique_err(e, &name))?;
        if n == 0 {
            return Err(CoreError::PlaylistNotFound(id));
        }
        Ok(())
    }

    pub fn delete_playlist(&mut self, id: PlaylistId) -> Result<()> {
        let n = self.conn.execute("DELETE FROM playlists WHERE id = ?1", [id])?;
        if n == 0 {
            return Err(CoreError::PlaylistNotFound(id));
        }
        Ok(())
    }

    /// Pistas de la playlist, en su orden.
    pub fn playlist_tracks(&self, id: PlaylistId) -> Result<Vec<Track>> {
        let cols = TRACK_COLS
            .split(", ")
            .map(|c| format!("t.{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT {cols} FROM playlist_items pi JOIN tracks t ON t.id = pi.track_id
             WHERE pi.playlist_id = ?1 ORDER BY pi.pos"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([id], row_to_track)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn ensure_playlist(&self, id: PlaylistId) -> Result<()> {
        let exists: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM playlists WHERE id = ?1)",
            [id],
            |r| r.get(0),
        )?;
        if exists {
            Ok(())
        } else {
            Err(CoreError::PlaylistNotFound(id))
        }
    }

    /// Añade pistas al final de la playlist.
    pub fn add_to_playlist(&mut self, id: PlaylistId, tracks: &[TrackId]) -> Result<()> {
        self.ensure_playlist(id)?;
        let tx = self.conn.transaction()?;
        {
            let next: i64 = tx.query_row(
                "SELECT COALESCE(MAX(pos) + 1, 0) FROM playlist_items WHERE playlist_id = ?1",
                [id],
                |r| r.get(0),
            )?;
            let mut stmt = tx.prepare_cached(
                "INSERT INTO playlist_items (playlist_id, pos, track_id) VALUES (?1, ?2, ?3)",
            )?;
            for (i, t) in tracks.iter().enumerate() {
                stmt.execute(params![id, next + i as i64, t])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Sustituye el contenido de la playlist (posiciones 0..n, sin huecos).
    pub fn set_playlist_items(&mut self, id: PlaylistId, tracks: &[TrackId]) -> Result<()> {
        self.ensure_playlist(id)?;
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM playlist_items WHERE playlist_id = ?1", [id])?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO playlist_items (playlist_id, pos, track_id) VALUES (?1, ?2, ?3)",
            )?;
            for (i, t) in tracks.iter().enumerate() {
                stmt.execute(params![id, i as i64, t])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn playlist_ids(&self, id: PlaylistId) -> Result<Vec<TrackId>> {
        let mut stmt = self
            .conn
            .prepare("SELECT track_id FROM playlist_items WHERE playlist_id = ?1 ORDER BY pos")?;
        let rows = stmt.query_map([id], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Mueve la pista de la posición `from` a `to` (posiciones de `playlist_tracks`).
    pub fn move_in_playlist(&mut self, id: PlaylistId, from: usize, to: usize) -> Result<()> {
        let mut ids = self.playlist_ids(id)?;
        if from >= ids.len() || to >= ids.len() || from == to {
            return Ok(());
        }
        let t = ids.remove(from);
        ids.insert(to, t);
        self.set_playlist_items(id, &ids)
    }

    /// Quita las pistas de las posiciones dadas.
    pub fn remove_from_playlist(&mut self, id: PlaylistId, positions: &[usize]) -> Result<()> {
        let ids: Vec<TrackId> = self
            .playlist_ids(id)?
            .into_iter()
            .enumerate()
            .filter(|(i, _)| !positions.contains(i))
            .map(|(_, t)| t)
            .collect();
        self.set_playlist_items(id, &ids)
    }

    // ---- settings ----

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_setting(&mut self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [key, value],
        )?;
        Ok(())
    }

    // ---- M3U8 ----

    /// Busca una pista local por ruta; en Windows también sin distinguir mayúsculas.
    fn find_path(&self, path: &Path) -> Result<Option<TrackId>> {
        if let Some(t) = self.track_by_path(path)? {
            return Ok(Some(t.id));
        }
        if cfg!(windows) {
            return Ok(self
                .conn
                .query_row(
                    "SELECT id FROM tracks WHERE lower(path) = lower(?1) LIMIT 1",
                    [path_key(path)],
                    |r| r.get(0),
                )
                .optional()?);
        }
        Ok(None)
    }

    fn find_uri(&self, uri: &str) -> Result<Option<TrackId>> {
        Ok(self
            .conn
            .query_row("SELECT id FROM tracks WHERE uri = ?1", [uri], |r| r.get(0))
            .optional()?)
    }

    /// Importa un fichero M3U/M3U8 como playlist nueva. Si `name` ya existe se le añade un
    /// sufijo « (2)», « (3)»…
    pub fn import_m3u(&mut self, file: &Path, name: &str) -> Result<ImportReport> {
        let bytes = std::fs::read(file).map_err(|e| CoreError::io(file, e))?;
        let base = file.parent().unwrap_or(Path::new("."));
        let mut ids = Vec::new();
        let mut missing = Vec::new();
        for e in m3u::parse(&bytes, base) {
            let found = match &e.target {
                Target::Path(p) => self.find_path(p)?,
                Target::Uri(u) => self.find_uri(u)?,
            };
            match found {
                Some(id) => ids.push(id),
                None => missing.push(match e.target {
                    Target::Path(p) => p.to_string_lossy().into_owned(),
                    Target::Uri(u) => u,
                }),
            }
        }
        let base_name = clean_name(name)?;
        let mut final_name = base_name.clone();
        let mut n = 2;
        let id = loop {
            match self.create_playlist(&final_name) {
                Ok(id) => break id,
                Err(CoreError::PlaylistExists(_)) => {
                    final_name = format!("{base_name} ({n})");
                    n += 1;
                }
                Err(e) => return Err(e),
            }
        };
        self.set_playlist_items(id, &ids)?;
        Ok(ImportReport {
            id,
            name: final_name,
            matched: ids.len(),
            missing,
        })
    }

    /// Exporta la playlist a `dest` (M3U8). Crea la carpeta si no existe.
    pub fn export_m3u(&self, id: PlaylistId, dest: &Path) -> Result<PathBuf> {
        self.ensure_playlist(id)?;
        let tracks = self.playlist_tracks(id)?;
        let dir = dest.parent().unwrap_or(Path::new("."));
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).map_err(|e| CoreError::io(dir, e))?;
        }
        let text = m3u::write(&tracks, dir);
        std::fs::write(dest, text).map_err(|e| CoreError::io(dest, e))?;
        Ok(dest.to_path_buf())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{meta, track};
    use super::*;

    fn library(n: usize) -> (Library, Vec<TrackId>) {
        let mut lib = Library::open_in_memory().unwrap();
        let tracks: Vec<_> = (0..n)
            .map(|i| {
                track(
                    &format!("/m/{i}.flac"),
                    meta("Queen", "A", &format!("T{i}"), 1975, i as u32),
                )
            })
            .collect();
        lib.upsert_tracks(&tracks).unwrap();
        let ids = lib.all_tracks().unwrap().iter().map(|t| t.id).collect();
        (lib, ids)
    }

    fn titles(lib: &Library, id: PlaylistId) -> Vec<String> {
        lib.playlist_tracks(id)
            .unwrap()
            .iter()
            .map(|t| t.display_title())
            .collect()
    }

    #[test]
    fn crud_de_playlists() {
        let (mut lib, ids) = library(4);
        let a = lib.create_playlist("  Favoritas ").unwrap();
        let b = lib.create_playlist("Ácidas").unwrap();
        assert!(matches!(
            lib.create_playlist("Favoritas"),
            Err(CoreError::PlaylistExists(_))
        ));
        assert!(matches!(lib.create_playlist("  "), Err(CoreError::EmptyName)));
        let names: Vec<_> = lib.playlists().unwrap().into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Ácidas", "Favoritas"]);

        lib.add_to_playlist(a, &[ids[2], ids[0]]).unwrap();
        lib.add_to_playlist(a, &[ids[3], ids[2]]).unwrap();
        assert_eq!(titles(&lib, a), ["T2", "T0", "T3", "T2"]);
        let p = lib.playlist(a).unwrap().unwrap();
        assert_eq!((p.tracks, p.duration), (4, Duration::from_secs(800)));
        assert_eq!(lib.playlist(b).unwrap().unwrap().tracks, 0);

        lib.move_in_playlist(a, 0, 3).unwrap();
        assert_eq!(titles(&lib, a), ["T0", "T3", "T2", "T2"]);
        lib.remove_from_playlist(a, &[1, 3]).unwrap();
        assert_eq!(titles(&lib, a), ["T0", "T2"]);

        assert!(matches!(
            lib.rename_playlist(a, "Ácidas"),
            Err(CoreError::PlaylistExists(_))
        ));
        lib.rename_playlist(a, "Mejores").unwrap();
        assert_eq!(lib.playlist_by_name("Mejores").unwrap().unwrap().id, a);
        lib.delete_playlist(b).unwrap();
        assert!(matches!(
            lib.delete_playlist(b),
            Err(CoreError::PlaylistNotFound(_))
        ));
        assert!(matches!(
            lib.add_to_playlist(b, &[ids[0]]),
            Err(CoreError::PlaylistNotFound(_))
        ));
        assert_eq!(lib.playlists().unwrap().len(), 1);
    }

    #[test]
    fn borrar_pistas_deja_huecos_que_no_molestan() {
        let (mut lib, ids) = library(3);
        let a = lib.create_playlist("x").unwrap();
        lib.add_to_playlist(a, &ids).unwrap();
        lib.remove_tracks(&[ids[1]]).unwrap();
        assert_eq!(titles(&lib, a), ["T0", "T2"]);
        lib.move_in_playlist(a, 1, 0).unwrap();
        assert_eq!(titles(&lib, a), ["T2", "T0"]);
        lib.add_to_playlist(a, &[ids[0]]).unwrap();
        assert_eq!(titles(&lib, a), ["T2", "T0", "T0"]);
    }

    #[test]
    fn settings() {
        let (mut lib, _) = library(0);
        assert_eq!(lib.setting("repeat").unwrap(), None);
        lib.set_setting("repeat", "all").unwrap();
        lib.set_setting("repeat", "one").unwrap();
        assert_eq!(lib.setting("repeat").unwrap().as_deref(), Some("one"));
    }

    #[test]
    fn exportar_e_importar_m3u8() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("musica");
        let mut lib = Library::open_in_memory().unwrap();
        let tracks: Vec<_> = (0..3)
            .map(|i| {
                track(
                    music.join(format!("{i}.flac")).to_str().unwrap(),
                    meta("Queen", "A", &format!("T{i}"), 1975, i),
                )
            })
            .collect();
        lib.upsert_tracks(&tracks).unwrap();
        let ids: Vec<_> = lib.all_tracks().unwrap().iter().map(|t| t.id).collect();
        let a = lib.create_playlist("Lista").unwrap();
        lib.add_to_playlist(a, &[ids[2], ids[0]]).unwrap();

        let file = music.join("listas").join("lista.m3u8");
        lib.export_m3u(a, &file).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("#EXTM3U\n#EXTINF:200,Queen - T2\n"));

        // Se añade una entrada que no está en la biblioteca.
        std::fs::write(&file, format!("{text}../no-existe.mp3\n")).unwrap();
        let r = lib.import_m3u(&file, "Lista").unwrap();
        assert_eq!(r.name, "Lista (2)");
        assert_eq!(r.matched, 2);
        assert_eq!(r.missing.len(), 1);
        assert!(r.missing[0].ends_with("no-existe.mp3"));
        assert_eq!(titles(&lib, r.id), ["T2", "T0"]);
    }
}
