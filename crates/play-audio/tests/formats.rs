//! Decodifica un seno de 440 Hz codificado con ffmpeg en cada formato soportado.
//! Si `ffmpeg` no está en el PATH, los tests avisan y se saltan.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use play_audio::SymphoniaSource;
use rodio::Source;

const SECS: f64 = 12.0;
const FREQ: f64 = 440.0;
const AMP: f64 = 0.5;

fn ffmpeg_available() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Genera `dir/seno.<ext>` estéreo a 48 kHz con los argumentos de códec dados.
fn generate(dir: &Path, ext: &str, codec_args: &[&str]) -> PathBuf {
    let out = dir.join(format!("seno.{ext}"));
    let expr = format!("{AMP}*sin({FREQ}*2*PI*t)");
    let status = Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg(format!("aevalsrc={expr}|{expr}:s=48000:d={SECS}"))
        .args(codec_args)
        .arg(&out)
        .status()
        .expect("lanzar ffmpeg");
    assert!(status.success(), "ffmpeg falló generando .{ext}");
    out
}

struct Decoded {
    channels: u16,
    rate: u32,
    total_duration: Option<Duration>,
    samples: Vec<f32>,
}

fn decode_all(path: &Path) -> Decoded {
    let src = SymphoniaSource::open(path).unwrap_or_else(|e| panic!("abrir {}: {e}", path.display()));
    let channels = src.channels().get();
    let rate = src.sample_rate().get();
    let total_duration = src.total_duration();
    Decoded {
        channels,
        rate,
        total_duration,
        samples: src.collect(),
    }
}

fn check_format(ext: &str, codec_args: &[&str]) {
    if !ffmpeg_available() {
        eprintln!("ffmpeg no está en el PATH: se salta la prueba de .{ext}");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = generate(dir.path(), ext, codec_args);

    let d = decode_all(&path);
    assert_eq!(d.channels, 2, ".{ext}: canales");
    assert_eq!(d.rate, 48_000, ".{ext}: frecuencia de muestreo");

    let ch = usize::from(d.channels);
    let frames = d.samples.len() / ch;
    let decoded_secs = frames as f64 / f64::from(d.rate);
    assert!(
        (decoded_secs - SECS).abs() < 0.1,
        ".{ext}: decodificados {decoded_secs:.3} s"
    );
    let total = d
        .total_duration
        .unwrap_or_else(|| panic!(".{ext}: sin duración declarada"));
    assert!(
        (total.as_secs_f64() - SECS).abs() < 0.1,
        ".{ext}: duración declarada {total:?}"
    );

    // Canal izquierdo, evitando los bordes (rampas/priming de los códecs con pérdida).
    let left: Vec<f64> = d.samples.iter().step_by(ch).map(|&s| f64::from(s)).collect();
    let mid = &left[left.len() / 6..left.len() * 5 / 6];
    let rms = (mid.iter().map(|s| s * s).sum::<f64>() / mid.len() as f64).sqrt();
    let expected_rms = AMP / 2f64.sqrt();
    assert!(
        (rms - expected_rms).abs() < 0.03,
        ".{ext}: RMS {rms:.3} (esperado {expected_rms:.3})"
    );

    let crossings = mid.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
    let mid_secs = mid.len() as f64 / f64::from(d.rate);
    let freq = crossings as f64 / 2.0 / mid_secs;
    assert!((freq - FREQ).abs() < 5.0, ".{ext}: frecuencia {freq:.1} Hz");

    // Seeks a varias posiciones (algunos demuxers aciertan cerca del principio y fallan después).
    let remaining = |src: SymphoniaSource| (src.count() / ch) as f64 / f64::from(d.rate);
    for t in [2.0, 5.0, 9.0] {
        let mut src = SymphoniaSource::open(&path).unwrap();
        src.try_seek(Duration::from_secs_f64(t))
            .unwrap_or_else(|e| panic!(".{ext}: seek a {t} s: {e}"));
        let rest = remaining(src);
        assert!(
            (rest - (SECS - t)).abs() < 0.1,
            ".{ext}: tras seek a {t} s quedan {rest:.3} s"
        );
    }

    // Seek hacia atrás después de haber avanzado.
    let mut src = SymphoniaSource::open(&path).unwrap();
    src.try_seek(Duration::from_secs(9)).unwrap();
    src.by_ref().take(48_000 * ch).count();
    src.try_seek(Duration::from_secs(3))
        .unwrap_or_else(|e| panic!(".{ext}: seek atrás: {e}"));
    let rest = remaining(src);
    assert!(
        (rest - (SECS - 3.0)).abs() < 0.1,
        ".{ext}: tras seek atrás a 3 s quedan {rest:.3} s"
    );

    // Seek más allá del final: no debe fallar y la fuente termina enseguida.
    let mut src = SymphoniaSource::open(&path).unwrap();
    src.try_seek(Duration::from_secs(60))
        .unwrap_or_else(|e| panic!(".{ext}: seek al final: {e}"));
    assert!(
        src.count() / ch < 4_800,
        ".{ext}: tras seek al final siguen saliendo muestras"
    );
}

#[test]
fn flac() {
    check_format("flac", &["-c:a", "flac"]);
}

#[test]
fn mp3() {
    check_format("mp3", &["-c:a", "libmp3lame", "-b:a", "192k"]);
}

#[test]
fn m4a_aac() {
    check_format("m4a", &["-c:a", "aac", "-b:a", "192k"]);
}

#[test]
fn ogg_vorbis() {
    check_format("ogg", &["-c:a", "libvorbis", "-q:a", "6"]);
}

#[test]
fn opus() {
    check_format("opus", &["-c:a", "libopus", "-b:a", "160k"]);
}

#[test]
fn webm_opus() {
    check_format("webm", &["-c:a", "libopus", "-b:a", "160k"]);
}

#[test]
fn wav() {
    check_format("wav", &["-c:a", "pcm_s16le"]);
}

#[test]
fn fichero_que_no_es_audio_da_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("falso.mp3");
    std::fs::write(&path, b"esto no es audio").unwrap();
    assert!(SymphoniaSource::open(&path).is_err());
}
