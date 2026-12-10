//! Vigilancia de carpetas: la lógica de cada lote ([`apply_batch`]) y el vigilante real.

use std::path::{Path, PathBuf};
use std::time::Duration;

use play_core::config::DEFAULT_EXTENSIONS;
use play_core::watch::apply_batch;
use play_core::{Library, LibraryWatcher, Scanner, WatchEvent, WatchStats};

/// WAV PCM 16 bits mono con `n` muestras de silencio (tamaños distintos → ficheros distintos).
fn write_wav(path: &Path, n: u32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let data_len = n * 2;
    let mut v = Vec::with_capacity(44 + data_len as usize);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&8_000u32.to_le_bytes());
    v.extend_from_slice(&16_000u32.to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    v.resize(44 + data_len as usize, 0);
    std::fs::write(path, v).unwrap();
}

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    db: PathBuf,
    lib: Library,
    scanner: Scanner,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = std::path::absolute(dir.path().join("musica")).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    let db = dir.path().join("library.db");
    let lib = Library::open(&db).unwrap();
    Env {
        _dir: dir,
        root,
        db,
        lib,
        scanner: Scanner::new(DEFAULT_EXTENSIONS),
    }
}

impl Env {
    fn apply(&mut self, paths: &[&Path]) -> WatchStats {
        let paths: Vec<PathBuf> = paths.iter().map(|p| p.to_path_buf()).collect();
        apply_batch(&mut self.lib, &self.scanner, &paths).unwrap()
    }
}

#[test]
fn fichero_nuevo_cambiado_y_borrado() {
    let mut e = env();
    let a = e.root.join("a.wav");
    write_wav(&a, 800);
    assert_eq!(e.apply(&[&a]).added, 1);
    assert_eq!(e.lib.count().unwrap(), 1);
    // Sin cambios no se vuelve a leer.
    assert!(e.apply(&[&a]).is_empty());
    write_wav(&a, 1600);
    assert_eq!(e.apply(&[&a]).updated, 1);
    std::fs::remove_file(&a).unwrap();
    assert_eq!(e.apply(&[&a]).removed, 1);
    assert_eq!(e.lib.count().unwrap(), 0);
}

#[test]
fn carpeta_nueva_y_borrada() {
    let mut e = env();
    let album = e.root.join("Artista").join("Álbum");
    write_wav(&album.join("1.wav"), 800);
    write_wav(&album.join("2.wav"), 900);
    write_wav(&album.join("portada.jpg"), 10);
    let fuera = e.root.join("fuera.wav");
    write_wav(&fuera, 1000);
    let artista = e.root.join("Artista");
    assert_eq!(e.apply(&[&artista, &fuera]).added, 3);
    std::fs::remove_dir_all(&artista).unwrap();
    let s = e.apply(&[&artista]);
    assert_eq!(s.removed, 2);
    assert_eq!(e.lib.count().unwrap(), 1, "la de fuera de la carpeta sigue");
}

#[test]
fn renombrar_conserva_la_pista_y_su_playlist() {
    let mut e = env();
    let a = e.root.join("a.wav");
    write_wav(&a, 800);
    e.apply(&[&a]);
    let id = e.lib.track_by_path(&a).unwrap().unwrap().id;
    let pl = e.lib.create_playlist("favoritas").unwrap();
    e.lib.add_to_playlist(pl, &[id]).unwrap();

    let b = e.root.join("otra carpeta").join("b.wav");
    std::fs::create_dir_all(b.parent().unwrap()).unwrap();
    std::fs::rename(&a, &b).unwrap();
    let s = e.apply(&[&a, b.parent().unwrap()]);
    assert_eq!(
        s,
        WatchStats {
            moved: 1,
            ..Default::default()
        }
    );
    let moved = e.lib.track_by_path(&b).unwrap().expect("pista con la ruta nueva");
    assert_eq!(moved.id, id);
    let tracks = e.lib.playlist_tracks(pl).unwrap();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].path.as_deref(), Some(b.as_path()));
}

#[test]
fn ignora_temporales_ocultos_y_otras_extensiones() {
    let mut e = env();
    let part = e.root.join("descarga.opus.part");
    let oculto = e.root.join(".oculto.wav");
    let texto = e.root.join("notas.txt");
    for p in [&part, &oculto, &texto] {
        write_wav(p, 800);
    }
    assert!(e.apply(&[&part, &oculto, &texto]).is_empty());
    assert_eq!(e.lib.count().unwrap(), 0);
}

#[test]
fn fichero_ilegible_cuenta_como_fallido() {
    let mut e = env();
    let roto = e.root.join("roto.flac");
    std::fs::write(&roto, b"esto no es un flac").unwrap();
    let s = e.apply(&[&roto]);
    assert_eq!(s.failed, 1);
    assert!(s.is_empty());
}

/// El vigilante de verdad: copiar un fichero en la carpeta lo añade a la biblioteca.
#[test]
fn el_vigilante_ve_un_fichero_nuevo() {
    let e = env();
    let (tx, rx) = crossbeam_channel::unbounded();
    let (_watcher, warnings) = LibraryWatcher::spawn(
        &[e.root.clone(), e.root.join("no-existe")],
        &DEFAULT_EXTENSIONS
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>(),
        &e.db,
        move |ev| {
            let _ = tx.send(ev);
        },
    )
    .unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    write_wav(&e.root.join("sub").join("nueva.wav"), 800);
    match rx.recv_timeout(Duration::from_secs(15)) {
        Ok(WatchEvent::Changed(s)) => assert_eq!(s.added, 1, "{s:?}"),
        other => panic!("se esperaba un cambio: {other:?}"),
    }
    assert_eq!(e.lib.count().unwrap(), 1);
}
