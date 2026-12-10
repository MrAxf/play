//! Escaneo de una carpeta con ficheros etiquetados generados con ffmpeg.
//! Si `ffmpeg` no está en el PATH, los tests avisan y se saltan.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use play_core::config::DEFAULT_EXTENSIONS;
use play_core::{Library, ScanEvent, ScanStats, Scanner};

const SECS: f64 = 3.0;

fn ffmpeg_available() -> bool {
    let ok = Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !ok {
        eprintln!("ffmpeg no está en el PATH: se salta la prueba");
    }
    ok
}

/// Genera un seno de `SECS` s en `path` con los tags dados (`clave=valor`).
fn generate(path: &Path, codec_args: &[&str], tags: &[(&str, &str)]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-y", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg(format!("sine=frequency=440:sample_rate=48000:duration={SECS}"))
        .args(codec_args);
    for (k, v) in tags {
        cmd.arg("-metadata").arg(format!("{k}={v}"));
    }
    let status = cmd.arg(path).status().expect("lanzar ffmpeg");
    assert!(status.success(), "ffmpeg falló generando {}", path.display());
}

struct Format {
    ext: &'static str,
    codec: &'static [&'static str],
}

const FORMATS: &[Format] = &[
    Format {
        ext: "flac",
        codec: &["-c:a", "flac"],
    },
    Format {
        ext: "mp3",
        codec: &["-c:a", "libmp3lame", "-b:a", "128k"],
    },
    Format {
        ext: "m4a",
        codec: &["-c:a", "aac", "-b:a", "128k"],
    },
    Format {
        ext: "ogg",
        codec: &["-c:a", "libvorbis"],
    },
    Format {
        ext: "opus",
        codec: &["-c:a", "libopus"],
    },
    Format {
        ext: "webm",
        codec: &["-c:a", "libopus"],
    },
    Format {
        ext: "wav",
        codec: &["-c:a", "pcm_s16le"],
    },
];

fn scan(lib: &mut Library, root: &Path) -> (ScanStats, Vec<ScanEvent>) {
    let mut events = Vec::new();
    let stats = Scanner::new(DEFAULT_EXTENSIONS)
        .scan(lib, &[root.to_path_buf()], |e| events.push(e))
        .unwrap();
    (stats, events)
}

fn warnings(events: &[ScanEvent]) -> Vec<(PathBuf, String)> {
    events
        .iter()
        .filter_map(|e| match e {
            ScanEvent::Warning { path, msg } => Some((path.clone(), msg.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn lee_tags_y_duracion_de_cada_formato() {
    if !ffmpeg_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for (i, f) in FORMATS.iter().enumerate() {
        let n = (i + 1).to_string();
        generate(
            &dir.path().join(format!("Artista/Álbum/{n:0>2} pista.{}", f.ext)),
            f.codec,
            &[
                ("title", &format!("Canción {}", f.ext)),
                ("artist", "Björk"),
                ("album_artist", "Björk y amigos"),
                ("album", "Álbum de prueba"),
                ("genre", "Electrónica"),
                ("date", "1997"),
                ("track", &n),
            ],
        );
    }
    std::fs::write(dir.path().join("Artista/Álbum/notas.txt"), "no es audio").unwrap();

    let mut lib = Library::open_in_memory().unwrap();
    let (stats, events) = scan(&mut lib, dir.path());
    assert_eq!(warnings(&events), []);
    assert_eq!(stats.added, FORMATS.len());
    assert!(matches!(events.first(), Some(ScanEvent::Started { total }) if *total == FORMATS.len()));
    assert!(matches!(events.last(), Some(ScanEvent::Finished(s)) if *s == stats));

    let tracks = lib.all_tracks().unwrap();
    assert_eq!(tracks.len(), FORMATS.len());
    for t in &tracks {
        let ext = t
            .path
            .as_ref()
            .unwrap()
            .extension()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let m = &t.meta;
        if ext == "webm" {
            // ffmpeg pone el título en la cabecera del segmento, que symphonia no lee: se
            // muestra el nombre del fichero.
            assert_eq!(m.title, None);
            assert_eq!(t.display_title(), "06 pista");
        } else {
            assert_eq!(
                m.title.as_deref(),
                Some(format!("Canción {ext}").as_str()),
                ".{ext}"
            );
        }
        assert_eq!(m.artist.as_deref(), Some("Björk"), ".{ext}");
        assert_eq!(m.album.as_deref(), Some("Álbum de prueba"), ".{ext}");
        assert_eq!(m.genre.as_deref(), Some("Electrónica"), ".{ext}");
        if ext != "wav" {
            // RIFF INFO no tiene campos estándar para estos.
            assert_eq!(m.album_artist.as_deref(), Some("Björk y amigos"), ".{ext}");
            assert_eq!(m.year, Some(1997), ".{ext}");
            assert!(m.track_no.is_some(), ".{ext}: sin número de pista");
        }
        let secs = m
            .duration
            .unwrap_or_else(|| panic!(".{ext}: sin duración"))
            .as_secs_f64();
        assert!((secs - SECS).abs() < 0.1, ".{ext}: duración {secs}");
    }

    // Y se encuentran buscando sin acentos.
    assert_eq!(
        lib.search("artist:bjork genre:electronica").unwrap().len(),
        FORMATS.len()
    );
    assert_eq!(
        lib.search("cancion opus").unwrap()[0].meta.title.as_deref(),
        Some("Canción opus")
    );
}

#[test]
fn reescaneo_incremental() {
    if !ffmpeg_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let flac = &FORMATS[0].codec;
    for name in ["a", "b", "c"] {
        generate(&root.join(format!("{name}.flac")), flac, &[("title", name)]);
    }
    // Un fichero oculto (en Unix, con punto) no se indexa.
    #[cfg(unix)]
    generate(&root.join(".oculto/x.flac"), flac, &[]);

    let db = root.join("lib.db");
    let mut lib = Library::open(&db).unwrap();
    let (s, _) = scan(&mut lib, root);
    assert_eq!((s.added, s.updated, s.unchanged, s.removed), (3, 0, 0, 0));

    // Sin cambios: no se relee nada.
    let (s, _) = scan(&mut lib, root);
    assert_eq!((s.added, s.updated, s.unchanged, s.removed), (0, 0, 3, 0));

    // Se modifica uno, se borra otro, se añade uno nuevo y uno roto.
    std::thread::sleep(Duration::from_millis(20));
    generate(
        &root.join("a.flac"),
        flac,
        &[("title", "a v2"), ("artist", "Nuevo")],
    );
    std::fs::remove_file(root.join("b.flac")).unwrap();
    generate(&root.join("sub/d.flac"), flac, &[("title", "d")]);
    std::fs::write(root.join("roto.mp3"), b"esto no es audio").unwrap();

    let (s, events) = scan(&mut lib, root);
    assert_eq!(
        (s.added, s.updated, s.unchanged, s.removed, s.failed),
        (1, 1, 1, 1, 1),
        "{events:?}"
    );
    let w = warnings(&events);
    assert_eq!(w.len(), 1);
    assert!(w[0].0.ends_with("roto.mp3"));

    let mut titles: Vec<_> = lib
        .all_tracks()
        .unwrap()
        .iter()
        .map(|t| t.display_title())
        .collect();
    titles.sort();
    assert_eq!(titles, ["a v2", "c", "d"]);
    drop(lib);

    // Persiste en disco.
    assert_eq!(Library::open(&db).unwrap().count().unwrap(), 3);
}

#[test]
fn carpeta_inexistente_no_borra_nada() {
    if !ffmpeg_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("musica");
    generate(&music.join("a.flac"), FORMATS[0].codec, &[]);
    let mut lib = Library::open_in_memory().unwrap();
    scan(&mut lib, &music);
    assert_eq!(lib.count().unwrap(), 1);

    // El disco «se desconecta».
    std::fs::rename(&music, dir.path().join("otra")).unwrap();
    let (s, events) = scan(&mut lib, &music);
    assert_eq!(s.removed, 0);
    assert_eq!(warnings(&events).len(), 1);
    assert_eq!(lib.count().unwrap(), 1);
}

#[test]
fn cancelar_no_borra_nada() {
    if !ffmpeg_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    generate(&dir.path().join("a.flac"), FORMATS[0].codec, &[]);
    let mut lib = Library::open_in_memory().unwrap();
    scan(&mut lib, dir.path());

    std::fs::remove_file(dir.path().join("a.flac")).unwrap();
    let scanner = Scanner::new(DEFAULT_EXTENSIONS);
    scanner
        .cancel_handle()
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let s = scanner
        .scan(&mut lib, &[dir.path().to_path_buf()], |_| {})
        .unwrap();
    assert!(s.cancelled);
    assert_eq!(lib.count().unwrap(), 1);
}

#[test]
fn indexar_un_fichero_suelto() {
    if !ffmpeg_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("descargas/tema.opus");
    generate(
        &file,
        &["-c:a", "libopus"],
        &[("title", "Descargado"), ("artist", "Echo")],
    );
    let mut lib = Library::open_in_memory().unwrap();
    let t = lib.index_file(&file).unwrap();
    assert_eq!(t.meta.title.as_deref(), Some("Descargado"));
    assert_eq!(t.source, "local");
    // Volver a indexarlo no lo duplica.
    let again = lib.index_file(&file).unwrap();
    assert_eq!(again.id, t.id);
    assert_eq!(lib.count().unwrap(), 1);
}
