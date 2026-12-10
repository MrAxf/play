//! Vigilancia de las carpetas de música: los ficheros que se copian, cambian, mueven o borran
//! se reflejan en la biblioteca sin reescanear todo.
//!
//! Los eventos del sistema llegan agrupados (debounce de [`DEBOUNCE`]) y cada lote se aplica
//! con [`apply_batch`] en un hilo propio con su propia conexión a la biblioteca.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use notify_debouncer_full::notify::{EventKind, RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};

use crate::db::Library;
use crate::error::{CoreError, Result};
use crate::scan::{Found, Scanner, mtime_of};

/// Espera tras el último cambio antes de procesar el lote (copias largas, renombres).
pub const DEBOUNCE: Duration = Duration::from_secs(2);

/// Lo que se ha aplicado de un lote de cambios.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WatchStats {
    pub added: usize,
    pub updated: usize,
    /// Pistas movidas o renombradas (conservan su id y sus playlists).
    pub moved: usize,
    pub removed: usize,
    /// Ficheros que no se pudieron leer (p. ej. a medio copiar; se reintentan al cambiar).
    pub failed: usize,
}

impl WatchStats {
    /// No ha cambiado nada en la biblioteca.
    pub fn is_empty(&self) -> bool {
        self.added + self.updated + self.moved + self.removed == 0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum WatchEvent {
    Changed(WatchStats),
    Error(String),
}

/// Aplica a la biblioteca un lote de rutas que han cambiado.
///
/// - Un fichero de audio que existe se indexa si es nuevo o si cambió (fecha o tamaño).
/// - Una carpeta que existe (creada o movida) se recorre entera.
/// - Una ruta que ya no existe quita la pista, o todas las de debajo si era una carpeta.
/// - Si en el mismo lote desaparece una pista y aparece un fichero nuevo con el mismo tamaño
///   y fecha, se considera un renombre: la pista cambia de ruta y conserva su id.
pub fn apply_batch(lib: &mut Library, scanner: &Scanner, paths: &[PathBuf]) -> Result<WatchStats> {
    let mut stats = WatchStats::default();
    let index = lib.local_index()?;
    let mut candidates: Vec<Found> = Vec::new();
    let mut seen = HashSet::new();
    let mut gone = Vec::new();
    let mut gone_ids = HashSet::new();
    let mut done = HashSet::new();
    for p in paths {
        if !done.insert(p) || is_hidden(p) {
            continue;
        }
        match std::fs::metadata(p) {
            Ok(md) if md.is_dir() => candidates.extend(scanner.collect(p, &mut seen)),
            Ok(md) if md.is_file() => {
                if scanner.wants(p) && p.to_str().is_some() && seen.insert(p.clone()) {
                    candidates.push(Found {
                        path: p.clone(),
                        mtime: mtime_of(&md),
                        size: md.len(),
                    });
                }
            }
            Ok(_) => {}
            Err(_) => {
                for (path, e) in &index {
                    if (path == p || path.starts_with(p)) && gone_ids.insert(e.id) {
                        gone.push(e);
                    }
                }
            }
        }
    }
    // Lo que no ha cambiado no se vuelve a leer.
    candidates.retain(|f| {
        index
            .get(&f.path)
            .is_none_or(|e| e.mtime != f.mtime || e.size != f.size)
    });

    let mut removed = Vec::new();
    for e in gone {
        let renamed = candidates
            .iter()
            .position(|f| !index.contains_key(&f.path) && f.size == e.size && f.mtime == e.mtime);
        match renamed {
            Some(i) => {
                let f = candidates.swap_remove(i);
                lib.move_track(e.id, &f.path)?;
                stats.moved += 1;
            }
            None => removed.push(e.id),
        }
    }

    for f in candidates {
        match lib.index_file(&f.path) {
            Ok(_) if index.contains_key(&f.path) => stats.updated += 1,
            Ok(_) => stats.added += 1,
            Err(CoreError::Db(e)) => return Err(CoreError::Db(e)),
            Err(e) => {
                stats.failed += 1;
                tracing::debug!(path = %f.path.display(), error = %e, "no se pudo indexar (se reintentará)");
            }
        }
    }

    lib.remove_tracks(&removed)?;
    stats.removed = removed.len();
    if !stats.is_empty() {
        tracing::info!(?stats, "cambios en las carpetas de música");
    }
    Ok(stats)
}

/// Fichero o carpeta oculta (empieza por punto), como los que se salta el escaneo.
fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with('.'))
}

/// Vigila las carpetas de música mientras vive. Al soltarlo deja de vigilar y su hilo termina.
pub struct LibraryWatcher {
    _debouncer: Debouncer<RecommendedWatcher, RecommendedCache>,
}

impl LibraryWatcher {
    /// Empieza a vigilar `roots` (las que existan; de las demás se devuelve un aviso).
    /// `on_event` se llama desde el hilo del vigilante tras cada lote con cambios.
    pub fn spawn(
        roots: &[PathBuf],
        extensions: &[String],
        db_path: &Path,
        on_event: impl Fn(WatchEvent) + Send + 'static,
    ) -> Result<(Self, Vec<String>)> {
        let mut lib = Library::open(db_path)?;
        let scanner = Scanner::new(extensions);
        let (tx, rx) = mpsc::channel::<DebounceEventResult>();
        let mut debouncer = new_debouncer(DEBOUNCE, None, tx).map_err(|e| CoreError::Watch(e.to_string()))?;
        let mut warnings = Vec::new();
        let mut watched = 0;
        for root in roots {
            let root = std::path::absolute(root).unwrap_or_else(|_| root.clone());
            if !root.is_dir() {
                warnings.push(format!("no se vigila {}: no existe", root.display()));
                continue;
            }
            match debouncer.watch(&root, RecursiveMode::Recursive) {
                Ok(()) => watched += 1,
                Err(e) => warnings.push(format!("no se vigila {}: {e}", root.display())),
            }
        }
        if watched == 0 {
            return Err(CoreError::Watch("ninguna carpeta de música que vigilar".into()));
        }
        std::thread::Builder::new()
            .name("play-watch".into())
            .spawn(move || {
                for res in rx {
                    match res {
                        Ok(events) => {
                            let paths: Vec<PathBuf> = events
                                .into_iter()
                                .filter(|e| !matches!(e.event.kind, EventKind::Access(_)))
                                .flat_map(|e| e.event.paths)
                                .collect();
                            if paths.is_empty() {
                                continue;
                            }
                            match apply_batch(&mut lib, &scanner, &paths) {
                                Ok(stats) if !stats.is_empty() => on_event(WatchEvent::Changed(stats)),
                                Ok(_) => {}
                                Err(e) => {
                                    tracing::error!(error = %e, "no se pudieron aplicar los cambios");
                                    on_event(WatchEvent::Error(e.to_string()));
                                }
                            }
                        }
                        Err(errors) => {
                            for e in errors {
                                tracing::warn!(error = %e, "error vigilando las carpetas");
                            }
                        }
                    }
                }
                tracing::debug!("vigilancia de carpetas terminada");
            })
            .map_err(|e| CoreError::Watch(e.to_string()))?;
        tracing::info!(watched, "vigilando las carpetas de música");
        Ok((
            Self {
                _debouncer: debouncer,
            },
            warnings,
        ))
    }
}
