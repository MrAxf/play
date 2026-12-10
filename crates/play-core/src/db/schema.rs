use rusqlite_migration::{M, Migrations};

/// Migraciones del esquema, en orden. Nunca se edita una ya publicada: se añade otra.
const MIGRATIONS: &[M<'static>] = &[
    M::up(
        "CREATE TABLE tracks (
        id           INTEGER PRIMARY KEY,
        path         TEXT UNIQUE,
        uri          TEXT UNIQUE,
        source       TEXT NOT NULL DEFAULT 'local',
        title        TEXT,
        artist       TEXT,
        album_artist TEXT,
        album        TEXT,
        genre        TEXT,
        year         INTEGER,
        track_no     INTEGER,
        disc_no      INTEGER,
        duration_ms  INTEGER,
        has_cover    INTEGER NOT NULL DEFAULT 0,
        mtime        INTEGER,
        size         INTEGER,
        added_at     INTEGER NOT NULL,
        CHECK (path IS NOT NULL OR uri IS NOT NULL)
    );
    CREATE INDEX tracks_artist ON tracks(artist);
    CREATE INDEX tracks_album  ON tracks(album_artist, album);
    CREATE INDEX tracks_genre  ON tracks(genre);
    CREATE INDEX tracks_year   ON tracks(year);

    CREATE TABLE playlists (
        id         INTEGER PRIMARY KEY,
        name       TEXT NOT NULL UNIQUE,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE playlist_items (
        playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
        pos         INTEGER NOT NULL,
        track_id    INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
        PRIMARY KEY (playlist_id, pos)
    );
    CREATE INDEX playlist_items_track ON playlist_items(track_id);

    CREATE TABLE settings (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );",
    ),
    // Fase 7: miniatura (URL) de las pistas de plugins, para la carátula mientras suenan.
    M::up("ALTER TABLE tracks ADD COLUMN thumbnail TEXT;"),
];

pub(crate) fn migrations() -> Migrations<'static> {
    Migrations::from_slice(MIGRATIONS)
}

#[cfg(test)]
mod tests {
    #[test]
    fn migraciones_validas() {
        super::migrations().validate().unwrap();
    }

    #[test]
    fn de_la_v1_a_la_ultima_conserva_las_pistas() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        let m = super::migrations();
        m.to_version(&mut conn, 1).unwrap();
        conn.execute(
            "INSERT INTO tracks (uri, source, title, added_at) VALUES ('yt:a', 'yt', 'A', 0)",
            [],
        )
        .unwrap();
        m.to_latest(&mut conn).unwrap();
        let (title, thumb): (String, Option<String>) = conn
            .query_row("SELECT title, thumbnail FROM tracks", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((title.as_str(), thumb), ("A", None));
    }
}
