//! Escaneo incremental de carpetas de música.
//!
//! Solo se leen los tags de los ficheros nuevos o cuya fecha de modificación o tamaño ha
//! cambiado; las pistas de una carpeta escaneada que ya no existen se borran. Pensado para
//! correr en un hilo propio, con su propia [`Library`], informando por un callback.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

use walkdir::WalkDir;

use crate::db::Library;
use crate::error::Result;
use crate::model::NewTrack;
use crate::tags;

/// Pistas que se acumulan antes de escribirlas en una transacción.
const BATCH: usize = 500;

/// Avisos y progreso del escaneo.
#[derive(Debug, Clone, PartialEq)]
pub enum ScanEvent {
    /// Ficheros de audio encontrados (los que se van a procesar).
    Started {
        total: usize,
    },
    /// Fichero procesado (`done` de `total`).
    Progress {
        done: usize,
        total: usize,
        path: PathBuf,
    },
    /// Problema con un fichero o carpeta; el escaneo sigue.
    Warning {
        path: PathBuf,
        msg: String,
    },
    Finished(ScanStats),
}

/// Resumen del escaneo.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScanStats {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub removed: usize,
    /// Ficheros cuyos metadatos no se pudieron leer.
    pub failed: usize,
    /// Se canceló antes de terminar (no se ha borrado nada).
    pub cancelled: bool,
}

/// Escáner de carpetas.
#[derive(Debug, Clone)]
pub struct Scanner {
    extensions: HashSet<String>,
    cancel: Arc<AtomicBool>,
}

/// Fichero de audio encontrado en disco.
#[derive(Debug, Clone)]
pub(crate) struct Found {
    pub(crate) path: PathBuf,
    pub(crate) mtime: i64,
    pub(crate) size: u64,
}

/// Fecha de modificación tal como se guarda en la biblioteca (ns desde 1970).
pub(crate) fn mtime_of(md: &std::fs::Metadata) -> i64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

impl Scanner {
    /// `extensions`: sin punto; se comparan sin distinguir mayúsculas.
    pub fn new<S: AsRef<str>>(extensions: &[S]) -> Self {
        Self {
            extensions: extensions.iter().map(|e| e.as_ref().to_lowercase()).collect(),
            cancel: Arc::default(),
        }
    }

    /// Bandera para cancelar desde otro hilo (`store(true)`).
    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Si `path` tiene una de las extensiones que se indexan.
    pub(crate) fn wants(&self, path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| self.extensions.contains(&e.to_lowercase()))
    }

    /// Los ficheros de audio bajo `dir` (sin ocultos), sin repetir los de `seen`.
    pub(crate) fn collect(&self, dir: &Path, seen: &mut HashSet<PathBuf>) -> Vec<Found> {
        let mut files = Vec::new();
        self.walk(dir, &mut files, seen, &mut |ev| {
            if let ScanEvent::Warning { path, msg } = ev {
                tracing::debug!(path = %path.display(), %msg, "aviso al recorrer");
            }
        });
        files
    }

    /// Escanea `roots` y sincroniza la biblioteca. Los errores de ficheros concretos llegan
    /// como [`ScanEvent::Warning`]; solo los de la base de datos abortan el escaneo.
    pub fn scan(
        &self,
        lib: &mut Library,
        roots: &[PathBuf],
        mut on_event: impl FnMut(ScanEvent),
    ) -> Result<ScanStats> {
        let mut stats = ScanStats::default();
        let index = lib.local_index()?;

        // 1. Recorrer las carpetas. Las que no existen no se tocan (puede ser un disco
        //    desconectado: no queremos borrar sus pistas).
        let mut scanned_roots = Vec::new();
        let mut files = Vec::new();
        let mut seen_paths = HashSet::new();
        for root in roots {
            let root = std::path::absolute(root).unwrap_or_else(|_| root.clone());
            if !root.is_dir() {
                on_event(ScanEvent::Warning {
                    path: root,
                    msg: "la carpeta no existe o no es accesible; se conservan sus pistas".into(),
                });
                continue;
            }
            self.walk(&root, &mut files, &mut seen_paths, &mut on_event);
            scanned_roots.push(root);
        }

        let total = files.len();
        on_event(ScanEvent::Started { total });

        // 2. Leer lo nuevo o cambiado.
        let mut seen_ids = HashSet::new();
        let mut batch = Vec::new();
        let mut covers: HashMap<PathBuf, bool> = HashMap::new();
        for (i, f) in files.into_iter().enumerate() {
            if self.cancelled() {
                stats.cancelled = true;
                break;
            }
            let known = index.get(&f.path);
            if let Some(entry) = known {
                seen_ids.insert(entry.id);
            }
            match known {
                Some(e) if e.mtime == f.mtime && e.size == f.size => stats.unchanged += 1,
                _ => match tags::read_tags(&f.path) {
                    Ok(mut meta) => {
                        if !meta.has_cover {
                            let dir = f.path.parent().unwrap_or(Path::new("")).to_path_buf();
                            meta.has_cover = *covers
                                .entry(dir)
                                .or_insert_with(|| tags::folder_cover(&f.path).is_some());
                        }
                        if known.is_some() {
                            stats.updated += 1;
                        } else {
                            stats.added += 1;
                        }
                        batch.push(NewTrack {
                            path: f.path.clone(),
                            mtime: f.mtime,
                            size: f.size,
                            meta,
                        });
                    }
                    Err(msg) => {
                        // Si ya estaba en la biblioteca se conserva la versión anterior.
                        stats.failed += 1;
                        tracing::warn!(path = %f.path.display(), %msg, "no se pudieron leer los tags");
                        on_event(ScanEvent::Warning {
                            path: f.path.clone(),
                            msg,
                        });
                    }
                },
            }
            if batch.len() >= BATCH {
                lib.upsert_tracks(&batch)?;
                batch.clear();
            }
            on_event(ScanEvent::Progress {
                done: i + 1,
                total,
                path: f.path,
            });
        }
        lib.upsert_tracks(&batch)?;

        // 3. Borrar las pistas de las carpetas escaneadas que ya no están (solo si el recorrido
        //    ha sido completo: si se canceló, `seen_ids` no está entero).
        stats.cancelled |= self.cancelled();
        if !stats.cancelled {
            let gone: Vec<_> = index
                .iter()
                .filter(|(path, e)| {
                    !seen_ids.contains(&e.id) && scanned_roots.iter().any(|r| path.starts_with(r))
                })
                .map(|(_, e)| e.id)
                .collect();
            lib.remove_tracks(&gone)?;
            stats.removed = gone.len();
        }

        tracing::info!(?stats, "escaneo terminado");
        on_event(ScanEvent::Finished(stats));
        Ok(stats)
    }

    fn walk(
        &self,
        root: &Path,
        files: &mut Vec<Found>,
        seen: &mut HashSet<PathBuf>,
        on_event: &mut impl FnMut(ScanEvent),
    ) {
        let walker = WalkDir::new(root)
            .follow_links(true)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|e| e.depth() == 0 || !e.is_hidden());
        for entry in walker {
            if self.cancelled() {
                return;
            }
            let entry = match entry {
                Ok(e) => e,
                Err(err) => {
                    on_event(ScanEvent::Warning {
                        path: err
                            .path()
                            .map(Path::to_path_buf)
                            .unwrap_or_else(|| root.to_path_buf()),
                        msg: err.to_string(),
                    });
                    continue;
                }
            };
            let path = entry.into_path();
            if !self.wants(&path) || seen.contains(&path) {
                continue;
            }
            if path.to_str().is_none() {
                on_event(ScanEvent::Warning {
                    path,
                    msg: "la ruta no es UTF-8 válido; se omite".into(),
                });
                continue;
            }
            let md = match std::fs::metadata(&path) {
                Ok(md) if md.is_file() => md,
                Ok(_) => continue,
                Err(err) => {
                    on_event(ScanEvent::Warning {
                        path,
                        msg: err.to_string(),
                    });
                    continue;
                }
            };
            let mtime = mtime_of(&md);
            seen.insert(path.clone());
            files.push(Found {
                path,
                mtime,
                size: md.len(),
            });
        }
    }
}
