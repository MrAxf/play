//! Motor de reproducción: un hilo dedicado que posee el dispositivo de salida y un
//! [`rodio::Player`]. Se controla con [`AudioEngine`] (clonable) y publica [`PlayerEvent`]s.

use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, bounded, select, unbounded};
use rodio::{MixerDeviceSink, Player, Source, cpal};

use crate::decode::SymphoniaSource;
use crate::device::open_sink;
use crate::error::AudioError;
use crate::locator::MediaLocator;
use crate::tap::{SampleTap, TapSource};

/// Volumen máximo admitido (1.0 = sin cambios).
pub const VOLUME_MAX: f32 = 1.5;

/// Cada cuánto se publica la posición mientras suena.
const TICK: Duration = Duration::from_millis(100);

enum Command {
    Play(MediaLocator),
    Pause,
    Resume,
    TogglePause,
    Stop,
    Seek(Duration),
    SeekRelative(i64),
    SetVolume(f32),
    /// Cambiar de salida (`None` = la predeterminada).
    SetDevice(Option<String>),
}

/// Resultado de abrir una URL en segundo plano.
struct Opened {
    generation: u64,
    locator: MediaLocator,
    result: Result<SymphoniaSource, AudioError>,
}

/// Eventos que emite el motor.
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerEvent {
    /// Se está abriendo un audio remoto (descarga del prebúfer); luego llega `Started` o `Error`.
    Loading(MediaLocator),
    /// Ha empezado a sonar una pista.
    Started {
        locator: MediaLocator,
        duration: Option<Duration>,
    },
    /// Posición actual (periódica mientras suena, y tras cada seek).
    Position(Duration),
    Paused,
    Resumed,
    /// Parado a petición del usuario.
    Stopped,
    /// La pista ha terminado sola.
    TrackEnded,
    VolumeChanged(f32),
    /// Se ha abierto (o cambiado) la salida de audio; lleva el nombre del dispositivo.
    DeviceChanged(String),
    /// La salida elegida ha desaparecido (desconectada); se pasa a la predeterminada.
    DeviceLost(String),
    /// Error recuperable (no se pudo abrir, seek fallido…); el motor sigue vivo.
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlaybackStatus {
    #[default]
    Stopped,
    Playing,
    Paused,
}

/// Instantánea del estado del reproductor.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerState {
    pub status: PlaybackStatus,
    pub locator: Option<MediaLocator>,
    pub position: Duration,
    pub duration: Option<Duration>,
    pub volume: f32,
    /// Nombre de la salida de audio en uso.
    pub device: String,
}

impl Default for PlayerState {
    fn default() -> Self {
        Self {
            status: PlaybackStatus::Stopped,
            locator: None,
            position: Duration::ZERO,
            duration: None,
            volume: 1.0,
            device: String::new(),
        }
    }
}

/// Handle del motor de audio. Clonable; cuando se suelta el último, el hilo de audio termina.
#[derive(Clone)]
pub struct AudioEngine {
    tx: Sender<Command>,
    tap: SampleTap,
    state: Arc<Mutex<PlayerState>>,
}

impl AudioEngine {
    /// Abre la salida `device` (por nombre, ver [`crate::find_device`]; `None` = la
    /// predeterminada) y arranca el hilo de audio. Si esa salida no existe se usa la
    /// predeterminada y se avisa con un [`PlayerEvent::Error`].
    pub fn spawn(device: Option<String>) -> Result<(Self, Receiver<PlayerEvent>), AudioError> {
        let (cmd_tx, cmd_rx) = unbounded();
        let (ev_tx, ev_rx) = unbounded();
        let (ready_tx, ready_rx) = bounded::<Result<(), String>>(1);
        let tap = SampleTap::default();
        let state = Arc::new(Mutex::new(PlayerState::default()));

        let worker_tap = tap.clone();
        let worker_state = state.clone();
        thread::Builder::new()
            .name("play-audio".into())
            .spawn(move || {
                let (lost_tx, lost_rx) = unbounded();
                // El stream de cpal no es `Send` en todas las plataformas: se crea aquí dentro.
                let opened = match open_sink(device.as_deref(), lost_callback(&lost_tx, device.clone())) {
                    Ok(o) => Ok((o, device)),
                    Err(e) if device.is_some() => {
                        tracing::warn!(device = ?device, error = %e, "se usa la salida predeterminada");
                        let _ = ev_tx.send(PlayerEvent::Error(format!(
                            "{e}; se usa la salida predeterminada"
                        )));
                        open_sink(None, lost_callback(&lost_tx, None)).map(|o| (o, None))
                    }
                    Err(e) => Err(e),
                };
                let ((sink, name), wanted) = match opened {
                    Ok(o) => o,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e.to_string()));
                        return;
                    }
                };
                tracing::info!(device = %name, config = ?sink.config(), "dispositivo de audio abierto");
                let player = Player::connect_new(sink.mixer());
                lock(&worker_state).device = name.clone();
                let _ = ev_tx.send(PlayerEvent::DeviceChanged(name));
                let _ = ready_tx.send(Ok(()));
                let (opened_tx, opened_rx) = unbounded();
                Worker {
                    sink,
                    player,
                    wanted,
                    lost_tx,
                    restore: None,
                    tap: worker_tap,
                    events: ev_tx,
                    state: worker_state,
                    generation: 0,
                    loading: None,
                    opened_tx,
                }
                .run(cmd_rx, opened_rx, lost_rx);
                tracing::info!("hilo de audio terminado");
            })
            .map_err(|e| AudioError::Device(e.to_string()))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok((
                Self {
                    tx: cmd_tx,
                    tap,
                    state,
                },
                ev_rx,
            )),
            Ok(Err(e)) => Err(AudioError::Device(e)),
            Err(_) => Err(AudioError::Device("el hilo de audio terminó al arrancar".into())),
        }
    }

    fn send(&self, cmd: Command) -> Result<(), AudioError> {
        self.tx.send(cmd).map_err(|_| AudioError::EngineGone)
    }

    /// Reproduce `locator`, sustituyendo lo que esté sonando.
    pub fn play(&self, locator: MediaLocator) -> Result<(), AudioError> {
        self.send(Command::Play(locator))
    }

    pub fn pause(&self) -> Result<(), AudioError> {
        self.send(Command::Pause)
    }

    pub fn resume(&self) -> Result<(), AudioError> {
        self.send(Command::Resume)
    }

    pub fn toggle_pause(&self) -> Result<(), AudioError> {
        self.send(Command::TogglePause)
    }

    pub fn stop(&self) -> Result<(), AudioError> {
        self.send(Command::Stop)
    }

    /// Salta a una posición absoluta (se ajusta a la duración de la pista).
    pub fn seek(&self, pos: Duration) -> Result<(), AudioError> {
        self.send(Command::Seek(pos))
    }

    /// Salta `delta_ms` milisegundos hacia delante (positivo) o hacia atrás (negativo).
    pub fn seek_relative(&self, delta_ms: i64) -> Result<(), AudioError> {
        self.send(Command::SeekRelative(delta_ms))
    }

    /// Cambia el volumen (se ajusta a `0.0..=VOLUME_MAX`).
    pub fn set_volume(&self, volume: f32) -> Result<(), AudioError> {
        self.send(Command::SetVolume(volume))
    }

    /// Cambia la salida de audio en caliente (`None` = la predeterminada). Lo que suena sigue
    /// en la misma posición; si no se puede abrir, se emite un error y se sigue con la anterior.
    pub fn set_device(&self, device: Option<String>) -> Result<(), AudioError> {
        self.send(Command::SetDevice(device))
    }

    /// Tap de muestras mono de lo que está sonando (para el visualizador).
    pub fn tap(&self) -> SampleTap {
        self.tap.clone()
    }

    /// Estado actual del reproductor.
    pub fn state(&self) -> PlayerState {
        lock(&self.state).clone()
    }
}

/// Callback de errores del stream: si la salida elegida desaparece, se avisa al hilo de audio.
/// Con la predeterminada no hace falta: cpal la sigue solo.
fn lost_callback(
    tx: &Sender<String>,
    device: Option<String>,
) -> impl FnMut(cpal::Error) + Send + Clone + 'static {
    let tx = tx.clone();
    move |e: cpal::Error| {
        tracing::warn!(error = %e, "error en la salida de audio");
        if let Some(name) = &device
            && e.kind() == cpal::ErrorKind::DeviceNotAvailable
        {
            let _ = tx.send(name.clone());
        }
    }
}

/// Lo que sonaba antes de cambiar de salida, para seguir igual en la nueva.
struct Restore {
    position: Duration,
    paused: bool,
}

fn lock(state: &Mutex<PlayerState>) -> MutexGuard<'_, PlayerState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

struct Worker {
    /// La salida abierta; el `player` está conectado a su mezclador.
    sink: MixerDeviceSink,
    player: Player,
    /// Salida pedida (`None` = la predeterminada).
    wanted: Option<String>,
    /// Para los callbacks de error de las salidas que se abran.
    lost_tx: Sender<String>,
    /// Posición y pausa que hay que recuperar cuando vuelva a empezar la pista (tras cambiar
    /// de salida).
    restore: Option<Restore>,
    tap: SampleTap,
    events: Sender<PlayerEvent>,
    state: Arc<Mutex<PlayerState>>,
    /// Se incrementa con cada `Play`: las aperturas en segundo plano de una generación
    /// anterior se descartan.
    generation: u64,
    /// Generación de la URL que se está abriendo.
    loading: Option<u64>,
    opened_tx: Sender<Opened>,
}

impl Worker {
    fn run(mut self, commands: Receiver<Command>, opened: Receiver<Opened>, lost: Receiver<String>) {
        let mut next_tick = Instant::now() + TICK;
        loop {
            let timeout = next_tick.saturating_duration_since(Instant::now());
            select! {
                recv(commands) -> cmd => match cmd {
                    Ok(cmd) => self.handle(cmd),
                    Err(_) => break,
                },
                recv(opened) -> o => {
                    if let Ok(o) = o {
                        self.opened(o);
                    }
                }
                recv(lost) -> name => {
                    // Puede llegar varias veces, o de una salida que ya no se usa.
                    if let Ok(name) = name
                        && self.wanted.as_deref() == Some(name.as_str())
                    {
                        self.emit(PlayerEvent::DeviceLost(name));
                        self.set_device(None);
                    }
                }
                default(timeout) => {
                    self.tick();
                    next_tick = Instant::now() + TICK;
                }
            }
        }
        self.player.stop();
    }

    fn emit(&self, ev: PlayerEvent) {
        let _ = self.events.send(ev);
    }

    fn status(&self) -> PlaybackStatus {
        lock(&self.state).status
    }

    fn tick(&mut self) {
        match self.status() {
            PlaybackStatus::Stopped => {}
            _ if self.player.empty() => {
                {
                    let mut st = lock(&self.state);
                    st.status = PlaybackStatus::Stopped;
                    st.position = st.duration.unwrap_or(st.position);
                }
                self.tap.clear();
                tracing::debug!("fin de pista");
                self.emit(PlayerEvent::TrackEnded);
            }
            PlaybackStatus::Playing => {
                let pos = self.player.get_pos();
                lock(&self.state).position = pos;
                self.emit(PlayerEvent::Position(pos));
            }
            PlaybackStatus::Paused => {}
        }
    }

    fn handle(&mut self, cmd: Command) {
        match cmd {
            Command::Play(locator) => {
                self.restore = None;
                self.play(locator);
            }
            Command::SetDevice(name) => self.set_device(name),
            Command::Pause => self.pause(),
            Command::Resume => self.resume(),
            Command::TogglePause => match self.status() {
                PlaybackStatus::Playing => self.pause(),
                PlaybackStatus::Paused => self.resume(),
                PlaybackStatus::Stopped => {}
            },
            Command::Stop => self.stop(),
            Command::Seek(pos) => {
                let dur = lock(&self.state).duration;
                self.seek(clamp_seek(pos, dur));
            }
            Command::SeekRelative(delta_ms) => {
                let dur = lock(&self.state).duration;
                self.seek(relative_target(self.player.get_pos(), delta_ms, dur));
            }
            Command::SetVolume(v) => {
                let v = clamp_volume(v);
                self.player.set_volume(v);
                lock(&self.state).volume = v;
                self.emit(PlayerEvent::VolumeChanged(v));
            }
        }
    }

    fn set_device(&mut self, name: Option<String>) {
        let (sink, actual) = match open_sink(name.as_deref(), lost_callback(&self.lost_tx, name.clone())) {
            Ok(o) => o,
            Err(e) => {
                tracing::warn!(device = ?name, error = %e, "no se pudo cambiar de salida");
                self.emit(PlayerEvent::Error(e.to_string()));
                return;
            }
        };
        tracing::info!(device = %actual, config = ?sink.config(), "salida de audio cambiada");
        let (locator, status, volume) = {
            let st = lock(&self.state);
            (st.locator.clone(), st.status, st.volume)
        };
        let position = self.player.get_pos();
        let was_loading = self.loading.is_some();
        self.player.stop();
        self.player = Player::connect_new(sink.mixer());
        self.player.set_volume(volume);
        self.sink = sink;
        self.wanted = name;
        lock(&self.state).device = actual.clone();
        self.emit(PlayerEvent::DeviceChanged(actual));
        // Lo que sonaba vuelve a abrirse en la salida nueva, en el mismo punto.
        if let Some(locator) = locator
            && (status != PlaybackStatus::Stopped || was_loading)
        {
            self.restore = (status != PlaybackStatus::Stopped).then_some(Restore {
                position,
                paused: status == PlaybackStatus::Paused,
            });
            self.play(locator);
        }
    }

    fn play(&mut self, locator: MediaLocator) {
        // Lo que esté sonando se corta tanto si la nueva pista abre como si no.
        self.player.clear();
        self.tap.clear();
        self.generation += 1;
        self.loading = None;

        match &locator {
            MediaLocator::File(path) => {
                let result = SymphoniaSource::open(path);
                self.start(locator, result);
            }
            MediaLocator::Url(media) => {
                // La red puede tardar: se abre en otro hilo para no bloquear los comandos.
                {
                    let mut st = lock(&self.state);
                    *st = PlayerState {
                        volume: st.volume,
                        locator: Some(locator.clone()),
                        ..Default::default()
                    };
                }
                self.loading = Some(self.generation);
                self.emit(PlayerEvent::Loading(locator.clone()));
                let (generation, media) = (self.generation, media.clone());
                let tx = self.opened_tx.clone();
                let spawned = thread::Builder::new().name("play-open".into()).spawn(move || {
                    let result = SymphoniaSource::open_remote(&media);
                    let _ = tx.send(Opened {
                        generation,
                        locator,
                        result,
                    });
                });
                if let Err(e) = spawned {
                    self.loading = None;
                    self.emit(PlayerEvent::Error(format!("no se pudo abrir: {e}")));
                }
            }
        }
    }

    fn opened(&mut self, o: Opened) {
        if self.loading != Some(o.generation) {
            return; // obsoleta: entretanto llegó otro Play o un Stop (se suelta y se cancela)
        }
        self.loading = None;
        self.start(o.locator, o.result);
    }

    fn start(&mut self, locator: MediaLocator, result: Result<SymphoniaSource, AudioError>) {
        let decoder = match result {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!(%locator, error = %e, "no se pudo reproducir");
                {
                    let mut st = lock(&self.state);
                    *st = PlayerState {
                        volume: st.volume,
                        ..Default::default()
                    };
                }
                self.emit(PlayerEvent::Error(format!("{locator}: {e}")));
                return;
            }
        };
        let duration = decoder.total_duration();
        tracing::info!(%locator, ?duration, channels = decoder.channels().get(), rate = decoder.sample_rate().get(), "reproduciendo");
        self.player.append(TapSource::new(decoder, self.tap.clone()));
        self.player.play();
        {
            let mut st = lock(&self.state);
            st.status = PlaybackStatus::Playing;
            st.locator = Some(locator.clone());
            st.position = Duration::ZERO;
            st.duration = duration;
        }
        self.emit(PlayerEvent::Started { locator, duration });
        if let Some(r) = self.restore.take() {
            if !r.position.is_zero() {
                self.seek(clamp_seek(r.position, duration));
            }
            if r.paused {
                self.pause();
            }
        }
    }

    fn pause(&mut self) {
        if self.status() == PlaybackStatus::Playing {
            self.player.pause();
            self.tap.clear();
            lock(&self.state).status = PlaybackStatus::Paused;
            self.emit(PlayerEvent::Paused);
        }
    }

    fn resume(&mut self) {
        if self.status() == PlaybackStatus::Paused {
            self.player.play();
            lock(&self.state).status = PlaybackStatus::Playing;
            self.emit(PlayerEvent::Resumed);
        }
    }

    fn stop(&mut self) {
        if self.loading.take().is_some() {
            lock(&self.state).locator = None;
            self.emit(PlayerEvent::Stopped);
            return;
        }
        if self.status() != PlaybackStatus::Stopped {
            self.player.clear();
            self.tap.clear();
            {
                let mut st = lock(&self.state);
                st.status = PlaybackStatus::Stopped;
                st.position = Duration::ZERO;
            }
            self.emit(PlayerEvent::Stopped);
        }
    }

    fn seek(&mut self, target: Duration) {
        if self.status() == PlaybackStatus::Stopped {
            return;
        }
        match self.player.try_seek(target) {
            Ok(()) => {
                lock(&self.state).position = target;
                self.emit(PlayerEvent::Position(target));
            }
            Err(e) => {
                tracing::warn!(?target, error = %e, "seek fallido");
                self.emit(PlayerEvent::Error(format!("no se pudo saltar: {e}")));
                if !e.source_intact() {
                    self.stop();
                }
            }
        }
    }
}

/// Ajusta el volumen a `0.0..=VOLUME_MAX` (NaN → 0).
fn clamp_volume(v: f32) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(0.0, VOLUME_MAX) }
}

/// Ajusta una posición de seek a la duración conocida de la pista.
fn clamp_seek(pos: Duration, duration: Option<Duration>) -> Duration {
    match duration {
        Some(d) => pos.min(d),
        None => pos,
    }
}

/// Posición resultante de desplazarse `delta_ms` desde `pos`, sin salirse de `[0, duración]`.
fn relative_target(pos: Duration, delta_ms: i64, duration: Option<Duration>) -> Duration {
    let delta = Duration::from_millis(delta_ms.unsigned_abs());
    let target = if delta_ms >= 0 {
        pos.saturating_add(delta)
    } else {
        pos.saturating_sub(delta)
    };
    clamp_seek(target, duration)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volumen_se_ajusta_al_rango() {
        assert_eq!(clamp_volume(0.5), 0.5);
        assert_eq!(clamp_volume(-1.0), 0.0);
        assert_eq!(clamp_volume(9.0), VOLUME_MAX);
        assert_eq!(clamp_volume(f32::NAN), 0.0);
    }

    #[test]
    fn seek_relativo_no_se_sale_de_la_pista() {
        let s = Duration::from_secs;
        assert_eq!(relative_target(s(10), 5_000, Some(s(60))), s(15));
        assert_eq!(relative_target(s(3), -5_000, Some(s(60))), s(0));
        assert_eq!(relative_target(s(58), 5_000, Some(s(60))), s(60));
        assert_eq!(relative_target(s(58), 5_000, None), s(63));
    }

    #[test]
    fn seek_absoluto_se_ajusta_a_la_duracion() {
        let s = Duration::from_secs;
        assert_eq!(clamp_seek(s(100), Some(s(60))), s(60));
        assert_eq!(clamp_seek(s(30), Some(s(60))), s(30));
        assert_eq!(clamp_seek(s(100), None), s(100));
    }

    #[test]
    fn decoder_con_wav_por_http_y_seek_hacia_atras() {
        let url = crate::http::tests::serve(wav_seno(8_000, 2.0), Default::default());
        let mut dec = SymphoniaSource::open_remote(&crate::RemoteMedia::new(url)).unwrap();
        let dur = dec.total_duration().unwrap();
        assert!((dur.as_secs_f32() - 2.0).abs() < 0.01, "{dur:?}");
        dec.try_seek(Duration::from_millis(1500)).unwrap();
        assert_eq!(dec.by_ref().count(), 4_000);
        dec.try_seek(Duration::from_millis(500)).unwrap();
        assert_eq!(dec.count(), 12_000);
    }

    /// El caso de YouTube: WebM/Opus por HTTP. El seek de Matroska en symphonia 0.6.1 no es
    /// fiable y se compensa reabriendo la fuente, que aquí es un lector nuevo del stream.
    #[test]
    fn webm_opus_por_http_con_seek() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seno.webm");
        let ok = std::process::Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i"])
            .arg("aevalsrc=0.5*sin(440*2*PI*t)|0.5*sin(440*2*PI*t):s=48000:d=12")
            .args(["-c:a", "libopus", "-b:a", "128k"])
            .arg(&path)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            eprintln!("ffmpeg no está en el PATH: se salta la prueba");
            return;
        }
        let url = crate::http::tests::serve(std::fs::read(&path).unwrap(), Default::default());
        let media = crate::RemoteMedia {
            format: Some("webm".into()),
            ..crate::RemoteMedia::new(url)
        };
        let remaining = |src: &mut SymphoniaSource| src.by_ref().count() as f64 / 2.0 / 48_000.0;
        let mut src = SymphoniaSource::open_remote(&media).unwrap();
        src.try_seek(Duration::from_secs(9)).unwrap();
        src.by_ref().take(48_000 * 2).count();
        src.try_seek(Duration::from_secs(3)).unwrap();
        let rest = remaining(&mut src);
        assert!(
            (rest - 9.0).abs() < 0.1,
            "tras seek atrás a 3 s quedan {rest:.3} s"
        );
    }

    #[test]
    fn url_sin_servidor_da_error() {
        let media = crate::RemoteMedia::new("http://127.0.0.1:9/a.wav");
        assert!(SymphoniaSource::open_remote(&media).is_err());
    }

    /// WAV PCM 16 bits mono con un seno de 440 Hz, generado en memoria.
    fn wav_seno(rate: u32, secs: f32) -> Vec<u8> {
        let n = (rate as f32 * secs) as u32;
        let data_len = n * 2;
        let mut v = Vec::with_capacity(44 + data_len as usize);
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + data_len).to_le_bytes());
        v.extend_from_slice(b"WAVEfmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes()); // PCM
        v.extend_from_slice(&1u16.to_le_bytes()); // mono
        v.extend_from_slice(&rate.to_le_bytes());
        v.extend_from_slice(&(rate * 2).to_le_bytes());
        v.extend_from_slice(&2u16.to_le_bytes());
        v.extend_from_slice(&16u16.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&data_len.to_le_bytes());
        for i in 0..n {
            let s = (i as f32 / rate as f32 * 440.0 * std::f32::consts::TAU).sin() * 0.5;
            v.extend_from_slice(&((s * i16::MAX as f32) as i16).to_le_bytes());
        }
        v
    }

    #[test]
    fn decoder_y_tap_con_wav_en_memoria() {
        let mut hint = symphonia::core::formats::probe::Hint::new();
        hint.with_extension("wav");
        let dec =
            SymphoniaSource::from_media_source(Box::new(std::io::Cursor::new(wav_seno(8_000, 0.5))), hint)
                .unwrap();
        let dur = dec.total_duration().unwrap();
        assert!((dur.as_secs_f32() - 0.5).abs() < 0.01, "{dur:?}");

        let tap = SampleTap::new(1024);
        let n = TapSource::new(dec, tap.clone()).count();
        assert_eq!(n, 4_000);
        assert_eq!(tap.sample_rate(), 8_000);

        let mut buf = vec![0.0; 1024];
        tap.snapshot(&mut buf);
        let rms = (buf.iter().map(|s| s * s).sum::<f32>() / buf.len() as f32).sqrt();
        // Seno de amplitud 0.5 → RMS ≈ 0.354.
        assert!((rms - 0.354).abs() < 0.02, "rms = {rms}");
    }

    /// Necesita un dispositivo de audio: `cargo test -p play-audio -- --ignored`.
    #[test]
    #[ignore]
    fn motor_arranca_con_dispositivo_real() {
        let (engine, _events) = AudioEngine::spawn(None).expect("dispositivo de audio");
        engine.set_volume(0.2).unwrap();
        assert_eq!(engine.state().status, PlaybackStatus::Stopped);
        assert!(!engine.state().device.is_empty());
        // Con un nombre que no existe arranca igual, con la predeterminada y un aviso.
        let (engine, events) = AudioEngine::spawn(Some("no-existe-xyz".into())).unwrap();
        assert!(matches!(events.recv().unwrap(), PlayerEvent::Error(_)));
        assert!(matches!(events.recv().unwrap(), PlayerEvent::DeviceChanged(_)));
        engine.set_device(None).unwrap();
        assert!(matches!(
            events.recv_timeout(Duration::from_secs(5)).unwrap(),
            PlayerEvent::DeviceChanged(_)
        ));
    }

    /// Cambiar de salida en mitad de una pista: sigue en el mismo punto y con la pausa.
    #[test]
    #[ignore]
    fn cambiar_de_salida_conserva_la_posicion() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seno.wav");
        std::fs::write(&path, wav_seno(8_000, 5.0)).unwrap();
        let name = crate::output_devices().unwrap().remove(0).name;
        let (engine, events) = AudioEngine::spawn(None).unwrap();
        engine.set_volume(0.05).unwrap();
        engine.play(MediaLocator::File(path)).unwrap();
        thread::sleep(Duration::from_millis(1200));
        engine.pause().unwrap();
        let before = engine.state().position;
        engine.set_device(Some(name.clone())).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            if let Ok(ev) = events.recv_timeout(Duration::from_millis(200)) {
                let done =
                    ev == PlayerEvent::Paused && seen.contains(&PlayerEvent::DeviceChanged(name.clone()));
                seen.push(ev);
                if done {
                    break;
                }
            }
        }
        assert!(seen.contains(&PlayerEvent::DeviceChanged(name)), "{seen:?}");
        let st = engine.state();
        assert_eq!(st.status, PlaybackStatus::Paused, "{seen:?}");
        let diff = st.position.as_secs_f32() - before.as_secs_f32();
        assert!(diff.abs() < 0.3, "antes {before:?}, después {:?}", st.position);
    }
}
