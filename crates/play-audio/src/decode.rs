//! Decodificador propio sobre symphonia 0.6 (+ `symphonia-opus`), expuesto como [`rodio::Source`].
//!
//! rodio 0.23 trae su propio decodificador, pero usa symphonia 0.5 (sin Opus) y no permite
//! registrar códecs adicionales; por eso decodificamos aquí y rodio solo se encarga de la salida.

use std::fs::File;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rodio::source::SeekError;
use rodio::{ChannelCount, SampleRate, Source};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::common::Tier;
use symphonia::core::errors::{Error as SymError, SeekErrorKind};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, SeekedTo, Track, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase, Timestamp};
use symphonia_opus::OpusDecoder;

use crate::error::AudioError;
use crate::http::HttpStream;
use crate::locator::RemoteMedia;

/// Bytes que se descargan antes de empezar a decodificar un audio remoto.
const REMOTE_PREBUFFER: u64 = 512 * 1024;
/// Cuánto se espera al prebúfer.
const REMOTE_TIMEOUT: Duration = Duration::from_secs(30);

/// Paquetes seguidos que se toleran sin poder decodificar antes de dar la pista por rota.
const MAX_CONSECUTIVE_ERRORS: u32 = 32;

/// En el seek lineal, cuánto antes del objetivo se empieza a decodificar (para que el
/// decodificador recupere su estado y no haya chasquido).
const LINEAR_SEEK_PREROLL: f64 = 0.1;

/// Registro de códecs: los de symphonia más Opus. Opus va en `Tier::Fallback` para que, si
/// algún día symphonia trae uno oficial, se use ese automáticamente.
fn codecs() -> &'static CodecRegistry {
    static REGISTRY: OnceLock<CodecRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut reg = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut reg);
        reg.register_audio_decoder_at_tier::<OpusDecoder>(Tier::Fallback);
        reg
    })
}

/// Fuente de audio decodificada con symphonia: muestras `f32` entrelazadas.
pub struct SymphoniaSource {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    total_duration: Option<Duration>,
    /// Muestras entrelazadas del último paquete decodificado.
    buffer: Vec<f32>,
    pos: usize,
    channels: ChannelCount,
    sample_rate: SampleRate,
    /// Tras un seek preciso: primera marca de tiempo que debe sonar.
    seek_target: Option<Timestamp>,
    /// Seek lineal en curso: los paquetes claramente anteriores al objetivo se saltan sin
    /// decodificar.
    linear_skip: bool,
    finished: bool,
    /// Cómo volver a abrir la fuente desde el principio, si el demuxer no sabe hacer seek bien.
    reopen: Option<Reopen>,
}

type Opened = (Box<dyn FormatReader>, Track, Box<dyn AudioDecoder>);

/// Abre de nuevo la fuente (desde el byte 0) junto con la pista para el probe.
pub type Reopen = Arc<dyn Fn() -> std::io::Result<(Box<dyn MediaSource>, Hint)> + Send + Sync>;

fn hint_for(path: &Path) -> Hint {
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    hint
}

/// Probe del contenedor, elección de pista y creación del decodificador.
fn probe(source: Box<dyn MediaSource>, hint: &Hint) -> Result<Opened, AudioError> {
    let mss = MediaSourceStream::new(source, Default::default());
    let format = symphonia::default::get_probe()
        .probe(hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| AudioError::Decode(format!("formato no reconocido: {e}")))?;

    // Primero la pista por defecto; si su códec no está soportado, cualquier otra de audio.
    let default_id = format.default_track(TrackType::Audio).map(|t| t.id);
    let mut candidates: Vec<_> = format
        .tracks()
        .iter()
        .filter(|t| t.codec_params.as_ref().and_then(|p| p.audio()).is_some())
        .collect();
    candidates.sort_by_key(|t| Some(t.id) != default_id);

    let opts = AudioDecoderOptions::default(); // gapless activado por defecto
    let mut last_err = None;
    for track in candidates {
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .expect("filtrado arriba");
        match codecs().make_audio_decoder(params, &opts) {
            Ok(dec) => {
                let track = track.clone();
                return Ok((format, track, dec));
            }
            Err(e) => last_err = Some(e),
        }
    }
    Err(AudioError::Decode(match last_err {
        Some(e) => format!("códec no soportado: {e}"),
        None => "el fichero no tiene pistas de audio".into(),
    }))
}

impl SymphoniaSource {
    /// Abre un fichero local (la extensión se usa como pista para el probe).
    pub fn open(path: &Path) -> Result<Self, AudioError> {
        let path = path.to_path_buf();
        Self::reopenable(Arc::new(move || {
            let file = File::open(&path)?;
            Ok((Box::new(file) as Box<dyn MediaSource>, hint_for(&path)))
        }))
    }

    /// Abre cualquier `MediaSource` (fichero, `Cursor` en memoria…). Sin forma de reabrirla, un
    /// seek que el demuxer no sepa hacer bien fallará.
    pub fn from_media_source(source: Box<dyn MediaSource>, hint: Hint) -> Result<Self, AudioError> {
        Self::build(probe(source, &hint)?)
    }

    /// Abre un audio remoto: lo descarga en segundo plano y espera un prebúfer antes del probe.
    /// Bloquea (red): no llamarlo desde el hilo de audio.
    pub fn open_remote(media: &RemoteMedia) -> Result<Self, AudioError> {
        let stream = HttpStream::open(media)?;
        stream.wait_for(REMOTE_PREBUFFER, REMOTE_TIMEOUT)?;
        let ext = media.extension();
        Self::reopenable(Arc::new(move || {
            let mut hint = Hint::new();
            if let Some(ext) = &ext {
                hint.with_extension(ext);
            }
            Ok((Box::new(stream.reader()?) as Box<dyn MediaSource>, hint))
        }))
    }

    /// Abre una fuente que se puede volver a abrir desde el principio (fichero, stream HTTP con
    /// caché): el seek lineal de respaldo funciona.
    pub fn reopenable(reopen: Reopen) -> Result<Self, AudioError> {
        let (source, hint) = reopen()?;
        let mut src = Self::build(probe(source, &hint)?)?;
        src.reopen = Some(reopen);
        Ok(src)
    }

    fn build((format, track, decoder): Opened) -> Result<Self, AudioError> {
        let params = decoder.codec_params();
        let rate = params.sample_rate.unwrap_or(44_100);
        let channels = params.channels.as_ref().map(|c| c.count()).unwrap_or(2);
        let total_duration = track
            .time_base
            .zip(track.duration)
            .and_then(|(tb, d)| tb.calc_duration(d))
            .map(time_to_std)
            .or_else(|| {
                track
                    .num_frames
                    .map(|n| Duration::from_secs_f64(n as f64 / f64::from(rate)))
            })
            .or_else(|| {
                // Duración global del contenedor (p. ej. Matroska/WebM no la da por pista).
                let info = format.media_info();
                info.time_base
                    .zip(info.duration)
                    .and_then(|(tb, d)| tb.calc_duration(d))
                    .map(time_to_std)
            });

        let mut src = Self {
            format,
            decoder,
            track_id: track.id,
            time_base: track.time_base,
            total_duration,
            buffer: Vec::new(),
            pos: 0,
            channels: to_channel_count(channels),
            sample_rate: SampleRate::new(rate.max(1)).expect("> 0"),
            seek_target: None,
            linear_skip: false,
            finished: false,
            reopen: None,
        };
        // Decodificar el primer paquete ya, para que canales y frecuencia sean los reales.
        if !src.refill() {
            return Err(AudioError::Decode("no se pudo decodificar ningún audio".into()));
        }
        Ok(src)
    }

    /// Decodifica paquetes hasta tener muestras en el búfer. Devuelve `false` al llegar al final.
    fn refill(&mut self) -> bool {
        let mut errors = 0;
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => return self.finish(),
                Err(SymError::ResetRequired) => {
                    // Cambió la lista de pistas (OGG encadenado): recreamos el decoder.
                    if !self.rebuild_decoder() {
                        return self.finish();
                    }
                    continue;
                }
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return self.finish();
                }
                Err(e) => {
                    tracing::warn!(error = %e, "error leyendo paquete; fin de la pista");
                    return self.finish();
                }
            };
            if packet.track_id != self.track_id {
                continue;
            }
            if self.linear_skip
                && let Some(target) = self.seek_target
                && self.ends_well_before(packet.pts, packet.dur, target)
            {
                continue;
            }

            let decoded = match self.decoder.decode(&packet) {
                Ok(d) => d,
                Err(SymError::DecodeError(msg)) | Err(SymError::Unsupported(msg)) => {
                    errors += 1;
                    tracing::debug!(msg, "paquete no decodificable, se salta");
                    if errors > MAX_CONSECUTIVE_ERRORS {
                        tracing::warn!("demasiados errores de decodificación; fin de la pista");
                        return self.finish();
                    }
                    continue;
                }
                Err(SymError::IoError(_)) => continue,
                Err(e) => {
                    tracing::warn!(error = %e, "error de decodificación; fin de la pista");
                    return self.finish();
                }
            };
            errors = 0;
            let frames = decoded.frames();
            if frames == 0 {
                continue;
            }

            let spec = decoded.spec();
            let ch = spec.channels().count().max(1);
            let rate = spec.rate().max(1);
            self.buffer.resize(decoded.samples_interleaved(), 0.0);
            decoded.copy_to_slice_interleaved(&mut self.buffer[..]);
            self.channels = to_channel_count(ch);
            self.sample_rate = SampleRate::new(rate).expect("> 0");
            self.pos = 0;

            // Seek preciso: descartar lo que quede antes del objetivo.
            if let Some(target) = self.seek_target {
                let skip = self.frames_before(packet.pts, target, rate).min(frames);
                if skip >= frames {
                    continue; // paquete entero anterior al objetivo
                }
                self.seek_target = None;
                self.linear_skip = false;
                self.pos = skip * ch;
            }
            return true;
        }
    }

    /// Cuántos frames hay entre `pts` y `target` (0 si `target` ya pasó).
    fn frames_before(&self, pts: Timestamp, target: Timestamp, rate: u32) -> usize {
        if target <= pts {
            return 0;
        }
        match self.time_base {
            Some(tb) => {
                let a = tb.calc_time_saturating(pts).as_secs_f64();
                let b = tb.calc_time_saturating(target).as_secs_f64();
                ((b - a) * f64::from(rate)).round().max(0.0) as usize
            }
            // Sin base de tiempo asumimos que las marcas están en frames.
            None => (target.get() - pts.get()) as usize,
        }
    }

    /// ¿Termina el paquete más de `LINEAR_SEEK_PREROLL` segundos antes de `target`?
    fn ends_well_before(
        &self,
        pts: Timestamp,
        dur: symphonia::core::units::Duration,
        target: Timestamp,
    ) -> bool {
        let Some(tb) = self.time_base else { return false };
        let Some(end) = pts.checked_add(dur) else {
            return false;
        };
        let end = tb.calc_time_saturating(end).as_secs_f64();
        let target = tb.calc_time_saturating(target).as_secs_f64();
        end + LINEAR_SEEK_PREROLL < target
    }

    /// Seek de respaldo: reabre la fuente y avanza en secuencia (los timestamps de una lectura
    /// secuencial sí son fiables); `refill` descarta lo anterior al objetivo.
    fn linear_seek(&mut self) -> Result<(), SeekError> {
        let Some(reopen) = self.reopen.clone() else {
            return Err(other_seek_error(
                "el demuxer no hizo bien el seek y la fuente no se puede reabrir".into(),
            ));
        };
        let (source, hint) = reopen().map_err(|e| other_seek_error(e.to_string()))?;
        let (format, track, decoder) = probe(source, &hint).map_err(|e| other_seek_error(e.to_string()))?;
        self.format = format;
        self.decoder = decoder;
        self.track_id = track.id;
        self.time_base = track.time_base;
        self.linear_skip = true;
        Ok(())
    }

    fn rebuild_decoder(&mut self) -> bool {
        let Some(track) = self.format.default_track(TrackType::Audio) else {
            return false;
        };
        let Some(params) = track.codec_params.as_ref().and_then(|p| p.audio()) else {
            return false;
        };
        match codecs().make_audio_decoder(params, &AudioDecoderOptions::default()) {
            Ok(dec) => {
                self.track_id = track.id;
                self.time_base = track.time_base;
                self.decoder = dec;
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "no se pudo recrear el decodificador");
                false
            }
        }
    }

    fn finish(&mut self) -> bool {
        self.finished = true;
        self.buffer.clear();
        self.pos = 0;
        false
    }

    fn seek_format(&mut self, pos: Duration) -> Result<SeekedTo, SymError> {
        let time = Time::try_from_nanos_u128(pos.as_nanos())
            .ok_or(SymError::SeekError(SeekErrorKind::OutOfRange))?;
        self.format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time,
                track_id: Some(self.track_id),
            },
        )
    }
}

impl Iterator for SymphoniaSource {
    type Item = rodio::Sample;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.pos >= self.buffer.len() && (self.finished || !self.refill()) {
            return None;
        }
        let s = self.buffer[self.pos];
        self.pos += 1;
        Some(s)
    }
}

impl Source for SymphoniaSource {
    fn current_span_len(&self) -> Option<usize> {
        // Igual que el decodificador de rodio: el tamaño del paquete actual, alineado a frames.
        if self.finished {
            Some(0)
        } else {
            Some(self.buffer.len())
        }
    }

    fn channels(&self) -> ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> SampleRate {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        self.total_duration
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let target = match self.total_duration {
            Some(d) => pos.min(d),
            None => pos,
        };
        self.linear_skip = false;
        // Mantener la alineación de canales que espera quien nos consume.
        let ch = usize::from(self.channels.get());
        let active_channel = if self.buffer.is_empty() { 0 } else { self.pos % ch };

        let want = match self.seek_format(target) {
            Ok(seeked) => {
                let want = seeked.required_ts;
                // Algunos demuxers (Matroska/WebM en symphonia 0.6.1) pueden dejarnos *después*
                // del objetivo, con timestamps que ya no cuadran con los datos. En ese caso no nos
                // fiamos del seek y hacemos uno lineal desde el principio.
                if seeked.actual_ts > want {
                    tracing::debug!(?seeked, "el demuxer se pasó del objetivo; seek lineal");
                    self.linear_seek()?;
                }
                want
            }
            // Saltar al final (o más allá) no es un error: la pista simplemente termina.
            Err(SymError::SeekError(SeekErrorKind::OutOfRange)) => {
                self.finish();
                return Ok(());
            }
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                self.finish();
                return Ok(());
            }
            Err(e) => return Err(map_seek_error(e)),
        };
        if !self.linear_skip {
            self.decoder.reset();
        }
        self.finished = false;
        self.buffer.clear();
        self.pos = 0;
        self.seek_target = Some(want);

        if !self.refill() {
            return Ok(()); // seek al final: la fuente termina
        }
        for _ in 0..active_channel {
            self.next();
        }
        Ok(())
    }
}

fn map_seek_error(e: SymError) -> SeekError {
    match e {
        SymError::SeekError(SeekErrorKind::ForwardOnly) => SeekError::NotSupported {
            underlying_source: "stream solo hacia delante",
        },
        e => other_seek_error(e.to_string()),
    }
}

fn other_seek_error(msg: String) -> SeekError {
    SeekError::Other(Arc::new(std::io::Error::other(msg)))
}

fn to_channel_count(n: usize) -> ChannelCount {
    ChannelCount::new(u16::try_from(n).unwrap_or(u16::MAX).max(1)).expect("> 0")
}

fn time_to_std(t: Time) -> Duration {
    Duration::from_nanos(u64::try_from(t.as_nanos()).unwrap_or(0))
}
