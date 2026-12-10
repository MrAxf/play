//! play-core: modelo de datos, biblioteca (SQLite), escaneo, consultas y configuración.

pub mod config;
pub mod cover;
mod db;
pub mod error;
pub mod m3u;
pub mod model;
pub mod paths;
pub mod query;
pub mod queue;
pub mod scan;
pub mod tags;
pub mod text;
pub mod watch;

pub use config::Config;
pub use db::{ImportReport, IndexEntry, Library};
pub use error::{CoreError, Result};
pub use model::{
    AlbumSummary, ArtistSummary, CountSummary, NewTrack, Playlist, PlaylistId, RemoteTrack, Track, TrackId,
    TrackMeta,
};
pub use paths::AppDirs;
pub use queue::{Queue, QueueState, Repeat};
pub use scan::{ScanEvent, ScanStats, Scanner};
pub use watch::{LibraryWatcher, WatchEvent, WatchStats};
