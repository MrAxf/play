//! Protocolo entre `play` y sus plugins: JSON-RPC 2.0 con un mensaje por línea (NDJSON) por
//! stdin/stdout del proceso del plugin.
//!
//! - El host envía peticiones ([`methods`]) y el plugin responde con el mismo `id`.
//! - El plugin puede enviar notificaciones ([`notify`]) en cualquier momento.
//! - stdout es solo para el protocolo; los logs del plugin van a stderr.

mod message;
pub mod methods;
pub mod notify;

pub use message::{Message, ProtoError, RpcError, decode, encode, error_codes};
pub use methods::{
    BrowseParams, BrowseResult, CancelParams, Capability, DownloadParams, DownloadResult, InitializeParams,
    InitializeResult, Item, ItemKind, ResolveParams, ResolveResult, SearchKind, SearchParams, SearchResult,
};
pub use notify::{LibraryAdd, Log, LogLevel, Progress};

/// Versión del protocolo. El host la envía en `initialize`.
pub const PROTOCOL_VERSION: u32 = 1;

/// Longitud máxima de una línea (un mensaje), en bytes.
pub const MAX_LINE: usize = 8 * 1024 * 1024;
