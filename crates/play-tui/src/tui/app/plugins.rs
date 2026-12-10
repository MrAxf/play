//! Fuentes de plugins: estado, búsquedas, reproducción vía `resolve` y notificaciones.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use play_audio::{MediaLocator, RemoteMedia};
use play_core::{RemoteTrack, TrackId};
use play_plugin_host::proto::{
    BrowseParams, Capability, Item, ItemKind, LogLevel, ResolveParams, ResolveResult, SearchKind,
    SearchParams,
};
use play_plugin_host::{Call, HostEvent, PluginStatus, Reply};

use super::{Action, App, NavOp};
use crate::tui::layout::Pane;
use crate::tui::toast::Level;
use crate::tui::view::{Content, ROOTS, View};

/// Resultados que se piden en cada búsqueda.
pub const SEARCH_LIMIT: u32 = 50;
/// Prefijo de búsqueda para buscar colecciones (playlists) en vez de pistas.
pub const COLLECTION_PREFIX: &str = "playlist:";

/// Un plugin tal como lo ve la interfaz.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub name: String,
    pub status: PluginStatus,
}

impl Source {
    pub fn can(&self, cap: Capability) -> bool {
        matches!(&self.status, PluginStatus::Ready(info) if info.capabilities.contains(&cap))
    }
}

/// Para qué se hizo una petición.
#[derive(Debug, Clone, PartialEq)]
pub enum Purpose {
    Search {
        plugin: String,
        query: String,
        kind: SearchKind,
    },
    /// Abrir una colección (o una URL).
    Browse {
        plugin: String,
        uri: String,
    },
    Resolve {
        track: TrackId,
    },
    Download {
        job: u64,
    },
}

/// Peticiones en curso y toasts de progreso.
#[derive(Debug, Default)]
pub struct PluginCalls {
    next_tag: u64,
    pending: HashMap<u64, Purpose>,
    /// Toast de cada trabajo con progreso (`plugin`, `job`).
    progress: HashMap<(String, u64), u64>,
}

impl PluginCalls {
    #[cfg(test)]
    pub fn pending(&self) -> usize {
        self.pending.len()
    }
}

/// Ruta local de lo que devuelve `resolve`, o `None` si es una URL remota.
pub fn local_path(url: &str) -> Option<PathBuf> {
    if let Some(rest) = url.strip_prefix("file://") {
        // file:///C:/x → C:/x ; file:///home/x → /home/x
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        let bytes = rest.as_bytes();
        let windows_drive = bytes.len() > 2 && bytes[0] == b'/' && bytes[2] == b':';
        let path = if windows_drive { &rest[1..] } else { rest };
        return Some(PathBuf::from(percent_decode(path)));
    }
    if url.contains("://") {
        return None;
    }
    Some(PathBuf::from(url))
}

/// ¿Es una URL (y no un texto que buscar)?
pub fn looks_like_url(s: &str) -> bool {
    let lower = s.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("www.")
        || lower.starts_with("youtu.be/")
        || lower.starts_with("youtube.com/")
}

/// Cómo reproducir lo que devuelve `resolve`: un fichero local o un stream HTTP.
pub fn locator_for(r: ResolveResult) -> Result<MediaLocator, String> {
    if let Some(path) = local_path(&r.url) {
        return Ok(MediaLocator::File(path));
    }
    let lower = r.url.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Ok(MediaLocator::Url(RemoteMedia {
            url: r.url,
            headers: r.headers,
            format: r.format,
        }));
    }
    let scheme = r.url.split(':').next().unwrap_or("");
    Err(format!("no se sabe reproducir URLs «{scheme}:»"))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or(""), 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn remote_track(item: Item) -> RemoteTrack {
    RemoteTrack {
        uri: item.uri,
        title: Some(item.title).filter(|t| !t.is_empty()),
        artist: item.artist,
        album: item.album,
        duration: item.duration_ms.map(Duration::from_millis),
        thumbnail: item.thumbnail,
    }
}

impl App {
    /// Entradas de la barra lateral: las vistas raíz, las fuentes y «Descargas» (si hay
    /// fuentes).
    pub fn sidebar_len(&self) -> usize {
        let downloads = usize::from(!self.sources.is_empty());
        ROOTS.len() + self.sources.len() + downloads
    }

    pub(super) fn tag(&mut self, purpose: Purpose) -> u64 {
        self.calls.next_tag += 1;
        self.calls.pending.insert(self.calls.next_tag, purpose);
        self.calls.next_tag
    }

    fn source(&self, name: &str) -> Option<&Source> {
        self.sources.iter().find(|s| s.name == name)
    }

    /// Comprueba que un plugin está listo y sabe hacer `cap`.
    pub(super) fn usable(&self, name: &str, cap: Capability) -> Result<(), String> {
        let s = self
            .source(name)
            .ok_or_else(|| format!("no hay ningún plugin «{name}»"))?;
        match &s.status {
            PluginStatus::Ready(_) if s.can(cap) => Ok(()),
            PluginStatus::Ready(_) => Err(format!("{name} no sabe hacer «{}»", cap.method())),
            other => Err(format!("{name}: {}", other.describe())),
        }
    }

    /// Abre la fuente `i` de la barra lateral.
    pub(super) fn open_source(&mut self, i: usize) -> Vec<Action> {
        if i == self.sources.len() {
            return self.open_downloads();
        }
        let Some(s) = self.sources.get(i) else {
            return vec![];
        };
        self.root = ROOTS.len() + i;
        self.search = None;
        vec![Action::Load {
            view: View::Source(s.name.clone()),
            op: NavOp::Reset,
        }]
    }

    /// Busca `query` en el plugin `plugin`. Con el prefijo `playlist:` busca colecciones, y
    /// una URL se abre directamente (`browse`).
    pub fn plugin_search(&mut self, plugin: &str, query: &str) -> Result<Vec<Action>, String> {
        let query = query.trim();
        let (kind, query) = match query.strip_prefix(COLLECTION_PREFIX) {
            Some(rest) => (SearchKind::Collection, rest.trim()),
            None => (SearchKind::Track, query),
        };
        if query.is_empty() {
            return Err("escribe qué buscar".into());
        }
        if kind == SearchKind::Track && looks_like_url(query) {
            return self.plugin_browse(plugin, query);
        }
        self.usable(plugin, Capability::Search)?;
        let tag = self.tag(Purpose::Search {
            plugin: plugin.into(),
            query: query.into(),
            kind,
        });
        let what = if kind == SearchKind::Collection {
            "playlists"
        } else {
            "pistas"
        };
        self.info(format!("Buscando {what} «{query}» en {plugin}…"));
        Ok(vec![Action::PluginCall {
            plugin: plugin.into(),
            call: Call::Search(SearchParams {
                query: query.into(),
                kind,
                limit: SEARCH_LIMIT,
            }),
            tag,
        }])
    }

    /// Abre una colección (o una URL) de un plugin.
    pub fn plugin_browse(&mut self, plugin: &str, uri: &str) -> Result<Vec<Action>, String> {
        self.usable(plugin, Capability::Browse)?;
        let tag = self.tag(Purpose::Browse {
            plugin: plugin.into(),
            uri: uri.into(),
        });
        self.info(format!("Abriendo en {plugin}…"));
        Ok(vec![Action::PluginCall {
            plugin: plugin.into(),
            call: Call::Browse(BrowseParams { uri: uri.into() }),
            tag,
        }])
    }

    /// Enter sobre una colección de plugin: se abre.
    pub(super) fn activate_collection(&mut self) -> Vec<Action> {
        let (View::PluginCollections { plugin, .. }, Content::Collections(items)) =
            (self.view(), &self.content)
        else {
            return vec![];
        };
        let Some(item) = items.get(self.list.selected) else {
            return vec![];
        };
        let (plugin, uri) = (plugin.clone(), item.uri.clone());
        self.plugin_browse(&plugin, &uri).unwrap_or_else(|e| {
            self.error(e);
            vec![]
        })
    }

    /// Muestra lo que ha devuelto un plugin: las pistas se guardan en la biblioteca
    /// (`StoreRemote`); si solo hay colecciones (o se buscaban colecciones), se listan para
    /// abrirlas. Una búsqueda nueva sobre unos resultados los sustituye; abrir una colección
    /// entra en ella.
    fn show_items(
        &mut self,
        plugin: String,
        query: String,
        items: Vec<Item>,
        purpose_is_search: bool,
        collections: bool,
    ) -> Vec<Action> {
        let on_results = matches!(
            self.view(),
            View::PluginResults { plugin: p, .. } | View::PluginCollections { plugin: p, .. } if *p == plugin
        );
        let op = if purpose_is_search && on_results {
            NavOp::ReplaceTop
        } else {
            NavOp::Push
        };
        self.focus = Pane::Main;
        let has_tracks = items.iter().any(|i| i.kind == ItemKind::Track);
        if collections || (!has_tracks && !items.is_empty()) {
            let items: Vec<Item> = items
                .into_iter()
                .filter(|i| i.kind == ItemKind::Collection)
                .collect();
            if items.is_empty() {
                self.info(format!("{plugin}: sin resultados para «{query}»"));
            }
            let content = Content::Collections(items.clone());
            self.apply_loaded(View::PluginCollections { plugin, query, items }, op, content);
            return vec![];
        }
        let items: Vec<RemoteTrack> = items
            .into_iter()
            .filter(|i| i.kind == ItemKind::Track)
            .map(remote_track)
            .collect();
        vec![Action::StoreRemote {
            plugin,
            query,
            items,
            op,
        }]
    }

    /// Reproducir una pista de un plugin: primero hay que preguntarle de dónde sale el audio.
    pub(super) fn resolve_current(&mut self) -> Vec<Action> {
        let Some(track) = self.queue.current() else {
            return vec![];
        };
        let (id, plugin, title) = (track.id, track.source.clone(), track.display_title());
        let Some(uri) = track.uri.clone() else {
            self.error(format!("«{title}» no tiene fichero ni URI"));
            return vec![];
        };
        if let Err(e) = self.usable(&plugin, Capability::Resolve) {
            self.awaiting_start = true;
            return self.playback_failed(format!("no se puede reproducir «{title}»: {e}"));
        }
        self.awaiting_start = true;
        self.follow_current();
        let tag = self.tag(Purpose::Resolve { track: id });
        vec![Action::PluginCall {
            plugin,
            call: Call::Resolve(ResolveParams { uri }),
            tag,
        }]
    }

    /// El host rechazó una petición antes de enviarla.
    pub fn plugin_call_failed(&mut self, tag: u64, msg: String) -> Vec<Action> {
        match self.calls.pending.remove(&tag) {
            Some(Purpose::Resolve { .. }) => self.playback_failed(msg),
            Some(Purpose::Download { job }) => self.download_rejected(job, msg),
            _ => {
                self.error(msg);
                vec![]
            }
        }
    }

    pub(super) fn on_plugin(&mut self, ev: HostEvent, now: Instant) -> Vec<Action> {
        match ev {
            HostEvent::Status { plugin, status } => {
                self.plugin_status(plugin, status);
                vec![]
            }
            HostEvent::Response { plugin, tag, result } => {
                let Some(purpose) = self.calls.pending.remove(&tag) else {
                    return vec![];
                };
                match (purpose, result) {
                    (Purpose::Search { plugin, query, kind }, Ok(Reply::Search(r))) => {
                        self.show_items(plugin, query, r.items, true, kind == SearchKind::Collection)
                    }
                    (Purpose::Browse { plugin, .. }, Ok(Reply::Browse(r))) => {
                        self.show_items(plugin, r.title, r.items, false, false)
                    }
                    (Purpose::Browse { plugin, uri }, res) => {
                        let e = match res {
                            Err(e) => e.to_string(),
                            Ok(other) => format!("respuesta inesperada: {other:?}"),
                        };
                        self.error(format!("{plugin} no pudo abrir {uri}: {e}"));
                        vec![]
                    }
                    (Purpose::Download { job }, res) => self.download_finished(job, res),
                    (Purpose::Resolve { track }, res) => {
                        // Si entretanto se ha pasado a otra pista, la respuesta ya no sirve.
                        if self.queue.current().map(|t| t.id) != Some(track) {
                            return vec![];
                        }
                        match res {
                            Ok(Reply::Resolve(r)) => match locator_for(r) {
                                Ok(locator) => vec![Action::Play(locator)],
                                Err(e) => self.playback_failed(format!("{plugin}: {e}")),
                            },
                            Ok(other) => {
                                self.playback_failed(format!("respuesta inesperada de {plugin}: {other:?}"))
                            }
                            Err(e) => self.playback_failed(format!("{plugin}: {e}")),
                        }
                    }
                    (Purpose::Search { plugin, query, .. }, Err(e)) => {
                        self.error(format!("búsqueda «{query}» en {plugin}: {e}"));
                        vec![]
                    }
                    (Purpose::Search { plugin, .. }, Ok(other)) => {
                        self.error(format!("respuesta inesperada de {plugin}: {other:?}"));
                        vec![]
                    }
                }
            }
            HostEvent::Progress { plugin, progress } if self.downloads.owns(&plugin, progress.job) => {
                self.download_progress(progress.job, progress.pct, progress.msg, now);
                vec![]
            }
            HostEvent::Progress { plugin, progress } => {
                let key = (plugin.clone(), progress.job);
                let text = match &progress.msg {
                    Some(m) => format!("{plugin}: {m}"),
                    None => plugin.clone(),
                };
                let pct = progress.pct.map(|p| p / 100.0);
                let done = pct.is_some_and(|p| p >= 1.0);
                let id = match self.calls.progress.get(&key) {
                    Some(&id) if self.toasts.iter().any(|t| t.id == id) => {
                        self.toasts.set_text(id, text);
                        id
                    }
                    _ => self.toasts.push(Level::Info, text, now),
                };
                if done {
                    self.toasts.set_progress(id, None, now);
                    self.calls.progress.remove(&key);
                } else {
                    // Sin porcentaje conocido se muestra al 0 % (sigue sin caducar).
                    self.toasts.set_progress(id, Some(pct.unwrap_or(0.0)), now);
                    self.calls.progress.insert(key, id);
                }
                vec![]
            }
            HostEvent::Log { plugin, log } => {
                match log.level {
                    LogLevel::Debug => tracing::debug!(plugin = %plugin, "{}", log.msg),
                    LogLevel::Info => tracing::info!(plugin = %plugin, "{}", log.msg),
                    LogLevel::Warn => {
                        tracing::warn!(plugin = %plugin, "{}", log.msg);
                        self.warn(format!("{plugin}: {}", log.msg));
                    }
                    LogLevel::Error => {
                        tracing::error!(plugin = %plugin, "{}", log.msg);
                        self.error(format!("{plugin}: {}", log.msg));
                    }
                }
                vec![]
            }
            HostEvent::LibraryAdd { path, .. } => vec![Action::IndexFile(path)],
        }
    }

    fn plugin_status(&mut self, plugin: String, status: PluginStatus) {
        let prev = self.source(&plugin).map(|s| s.status.clone());
        match (&prev, &status) {
            (_, PluginStatus::Restarting { reason, .. }) => {
                self.warn(format!("{plugin} se ha caído ({reason}); reiniciando…"));
            }
            (_, PluginStatus::Failed(reason)) => self.error(format!("{plugin} no disponible: {reason}")),
            (Some(PluginStatus::Restarting { .. } | PluginStatus::Failed(_)), PluginStatus::Ready(_)) => {
                self.info(format!("{plugin} vuelve a estar disponible"));
            }
            _ => {}
        }
        match self.sources.iter_mut().find(|s| s.name == plugin) {
            Some(s) => s.status = status,
            None => self.sources.push(Source { name: plugin, status }),
        }
    }

    /// Resumen del estado de los plugins (comando `plugins`).
    pub fn sources_summary(&self) -> String {
        if self.sources.is_empty() {
            return "No hay plugins (se buscan en <config>/plugins y en plugin_dirs)".into();
        }
        self.sources
            .iter()
            .map(|s| format!("{}: {}", s.name, s.status.describe()))
            .collect::<Vec<_>>()
            .join(" · ")
    }

    pub fn source_names(&self) -> Vec<String> {
        self.sources.iter().map(|s| s.name.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rutas_de_resolve() {
        assert_eq!(local_path("/m/a.flac"), Some(PathBuf::from("/m/a.flac")));
        assert_eq!(local_path(r"C:\m\a.flac"), Some(PathBuf::from(r"C:\m\a.flac")));
        assert_eq!(
            local_path("file:///home/a%20b.flac"),
            Some(PathBuf::from("/home/a b.flac"))
        );
        assert_eq!(
            local_path("file:///C:/M%C3%BAsica/a.flac"),
            Some(PathBuf::from("C:/Música/a.flac"))
        );
        assert_eq!(local_path("https://x.com/a.opus"), None);
        assert_eq!(local_path("rtsp://x"), None);
    }
}
