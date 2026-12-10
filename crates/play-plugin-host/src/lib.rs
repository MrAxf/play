//! Host de plugins de `play`: descubre los `plugin.toml`, lanza cada plugin como un proceso
//! hijo y habla con él por JSON-RPC (NDJSON por stdin/stdout). Si un plugin se cae, se
//! reinicia sin afectar al resto de la aplicación.

mod host;
pub mod manifest;

pub use host::{Call, CallError, HostEvent, HostOptions, PluginHost, PluginInfo, PluginStatus, Reply};
pub use manifest::{MANIFEST_FILE, Manifest, discover};
pub use play_plugin_proto as proto;
