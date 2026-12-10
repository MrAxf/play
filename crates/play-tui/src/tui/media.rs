//! Teclas multimedia y panel de medios del sistema (SMTC en Windows, MPRIS en Linux,
//! MPNowPlayingInfoCenter en macOS) con `souvlaki`.
//!
//! Los controles viven en un hilo propio: en Windows SMTC necesita una ventana de este proceso
//! (la de la consola es de otro), así que el hilo crea una ventana oculta y bombea sus mensajes.

use std::time::{Duration, Instant};

use crossbeam_channel::{RecvTimeoutError, Sender, bounded, unbounded};
use play_audio::PlaybackStatus;
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};

use super::app::App;
use super::event::AppEvent;

/// Paso de las teclas de avance/retroceso sin cantidad.
const SEEK_STEP: Duration = Duration::from_secs(10);
/// Cada cuánto se refresca la posición en el panel del sistema mientras suena.
const POSITION_EVERY: Duration = Duration::from_secs(5);
/// Espera máxima entre bombeos de mensajes de la ventana oculta.
const PUMP: Duration = Duration::from_millis(50);

/// Orden que llega de las teclas multimedia o del panel del sistema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKey {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Stop,
    /// Avanzar (positivo) o retroceder (negativo) estos milisegundos.
    SeekBy(i64),
    SetPosition(Duration),
}

impl MediaKey {
    fn from_event(e: MediaControlEvent) -> Option<Self> {
        let ms = |d: Duration| i64::try_from(d.as_millis()).unwrap_or(i64::MAX);
        Some(match e {
            MediaControlEvent::Play => Self::Play,
            MediaControlEvent::Pause => Self::Pause,
            MediaControlEvent::Toggle => Self::Toggle,
            MediaControlEvent::Next => Self::Next,
            MediaControlEvent::Previous => Self::Previous,
            MediaControlEvent::Stop => Self::Stop,
            MediaControlEvent::Seek(SeekDirection::Forward) => Self::SeekBy(ms(SEEK_STEP)),
            MediaControlEvent::Seek(SeekDirection::Backward) => Self::SeekBy(-ms(SEEK_STEP)),
            MediaControlEvent::SeekBy(SeekDirection::Forward, d) => Self::SeekBy(ms(d)),
            MediaControlEvent::SeekBy(SeekDirection::Backward, d) => Self::SeekBy(-ms(d)),
            MediaControlEvent::SetPosition(MediaPosition(p)) => Self::SetPosition(p),
            _ => return None,
        })
    }
}

/// Lo que se muestra en el panel de medios del sistema.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MediaInfo {
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration: Option<Duration>,
    /// `file://…` o `https://…`.
    pub cover_url: Option<String>,
    pub status: PlaybackStatus,
    pub position: Duration,
}

impl MediaInfo {
    /// Lo que suena según la app (sin carátula: la pone el Runtime). `None` si no hay pista.
    pub fn from_app(app: &App) -> Option<Self> {
        let t = app.current_track()?;
        Some(Self {
            title: t.display_title(),
            artist: t.meta.artist.clone().or_else(|| t.meta.album_artist.clone()),
            album: t.meta.album.clone(),
            duration: app.player.duration.or(t.meta.duration),
            cover_url: None,
            status: app.player.status,
            position: app.shown_position(),
        })
    }

    /// Igual salvo la posición (que avanza sola y no hace falta enviar siempre).
    fn same_except_position(&self, other: &Self) -> bool {
        Self {
            position: Duration::ZERO,
            ..self.clone()
        } == Self {
            position: Duration::ZERO,
            ..other.clone()
        }
    }
}

/// Handle de los controles multimedia; al soltarlo, el hilo termina y se desconectan.
pub struct MediaKeys {
    tx: Sender<Option<MediaInfo>>,
    last: Option<MediaInfo>,
    last_sent: Instant,
}

impl MediaKeys {
    /// Arranca los controles. Las órdenes llegan como [`AppEvent::Media`]. Si el sistema no
    /// los ofrece, devuelve `None` (se registra en el log).
    pub fn spawn(events: Sender<AppEvent>) -> Option<Self> {
        let (tx, rx) = unbounded::<Option<MediaInfo>>();
        let (ready_tx, ready_rx) = bounded::<Result<(), String>>(1);
        let spawned = std::thread::Builder::new()
            .name("play-media".into())
            .spawn(move || {
                #[cfg(windows)]
                let window = match hidden_window::HiddenWindow::new() {
                    Ok(w) => w,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                #[cfg(windows)]
                let hwnd = Some(window.hwnd());
                #[cfg(not(windows))]
                let hwnd = None;
                let config = PlatformConfig {
                    display_name: "play",
                    dbus_name: "play",
                    hwnd,
                };
                let mut controls = match MediaControls::new(config) {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("{e:?}")));
                        return;
                    }
                };
                let attached = controls.attach(move |e| {
                    if let Some(key) = MediaKey::from_event(e) {
                        let _ = events.send(AppEvent::Media(key));
                    }
                });
                if let Err(e) = attached {
                    let _ = ready_tx.send(Err(format!("{e:?}")));
                    return;
                }
                let _ = ready_tx.send(Ok(()));
                loop {
                    match rx.recv_timeout(PUMP) {
                        Ok(info) => apply(&mut controls, info.as_ref()),
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                    #[cfg(windows)]
                    hidden_window::pump();
                }
                let _ = controls.detach();
                tracing::debug!("controles multimedia cerrados");
            });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "no se pudo crear el hilo de las teclas multimedia");
            return None;
        }
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => {
                tracing::info!("teclas multimedia activas");
                Some(Self {
                    tx,
                    last: None,
                    last_sent: Instant::now(),
                })
            }
            Ok(Err(e)) => {
                tracing::warn!(error = %e, "sin teclas multimedia");
                None
            }
            Err(_) => {
                tracing::warn!("las teclas multimedia no respondieron al arrancar");
                None
            }
        }
    }

    /// Publica lo que suena si ha cambiado (la posición, como mucho cada [`POSITION_EVERY`] o
    /// cuando salta).
    pub fn update(&mut self, info: Option<MediaInfo>, now: Instant) {
        let send = match (&self.last, &info) {
            (None, None) => false,
            (Some(a), Some(b)) if a.same_except_position(b) => {
                let expected = if b.status == PlaybackStatus::Playing {
                    a.position + now.saturating_duration_since(self.last_sent)
                } else {
                    a.position
                };
                let jump = b.position.abs_diff(expected) > Duration::from_secs(2);
                let stale = b.status == PlaybackStatus::Playing
                    && now.saturating_duration_since(self.last_sent) >= POSITION_EVERY;
                jump || stale
            }
            _ => true,
        };
        if send {
            let _ = self.tx.send(info.clone());
            self.last = info;
            self.last_sent = now;
        }
    }
}

fn apply(controls: &mut MediaControls, info: Option<&MediaInfo>) {
    let res = match info {
        None => controls
            .set_metadata(MediaMetadata::default())
            .and_then(|()| controls.set_playback(MediaPlayback::Stopped)),
        Some(i) => {
            let progress = Some(MediaPosition(i.position));
            let playback = match i.status {
                PlaybackStatus::Playing => MediaPlayback::Playing { progress },
                PlaybackStatus::Paused => MediaPlayback::Paused { progress },
                PlaybackStatus::Stopped => MediaPlayback::Stopped,
            };
            controls
                .set_metadata(MediaMetadata {
                    title: Some(&i.title),
                    artist: i.artist.as_deref(),
                    album: i.album.as_deref(),
                    cover_url: i.cover_url.as_deref(),
                    duration: i.duration,
                })
                .and_then(|()| controls.set_playback(playback))
        }
    };
    if let Err(e) = res {
        tracing::debug!(error = ?e, "no se pudo actualizar el panel de medios");
    }
}

/// URL `file://` de una ruta local tal como la espera souvlaki: en Windows quita el prefijo y
/// pasa el resto a `StorageFile::GetFileFromPathAsync` (ruta nativa, sin codificar); en MPRIS
/// es una URL normal (`file:///ruta`).
pub fn file_url(path: &std::path::Path) -> String {
    format!("file://{}", path.display())
}

#[cfg(windows)]
mod hidden_window {
    //! Ventana oculta de este proceso para SMTC (`ISystemMediaTransportControlsInterop`).

    use std::ffi::c_void;

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
        RegisterClassExW, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WNDCLASSEXW,
    };
    use windows::core::w;

    pub struct HiddenWindow(HWND);

    impl HiddenWindow {
        pub fn new() -> Result<Self, String> {
            let class = w!("play-media-keys");
            unsafe {
                let instance = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    hInstance: instance.into(),
                    lpszClassName: class,
                    lpfnWndProc: Some(wnd_proc),
                    ..Default::default()
                };
                // Si ya estaba registrada (segunda vez en el proceso), sirve igual.
                RegisterClassExW(&wc);
                let hwnd = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    w!("play"),
                    WINDOW_STYLE::default(),
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    Some(instance.into()),
                    None,
                )
                .map_err(|e| format!("CreateWindowExW: {e}"))?;
                Ok(Self(hwnd))
            }
        }

        pub fn hwnd(&self) -> *mut c_void {
            self.0.0
        }
    }

    impl Drop for HiddenWindow {
        fn drop(&mut self) {
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }

    extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    /// Procesa los mensajes pendientes de las ventanas de este hilo.
    pub fn pump() {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(status: PlaybackStatus, secs: u64) -> MediaInfo {
        MediaInfo {
            title: "t".into(),
            status,
            position: Duration::from_secs(secs),
            ..Default::default()
        }
    }

    #[test]
    fn traduce_eventos_del_sistema() {
        use MediaControlEvent as E;
        assert_eq!(MediaKey::from_event(E::Toggle), Some(MediaKey::Toggle));
        assert_eq!(
            MediaKey::from_event(E::Seek(SeekDirection::Backward)),
            Some(MediaKey::SeekBy(-10_000))
        );
        assert_eq!(
            MediaKey::from_event(E::SeekBy(SeekDirection::Forward, Duration::from_millis(1500))),
            Some(MediaKey::SeekBy(1_500))
        );
        assert_eq!(
            MediaKey::from_event(E::SetPosition(MediaPosition(Duration::from_secs(7)))),
            Some(MediaKey::SetPosition(Duration::from_secs(7)))
        );
        assert_eq!(MediaKey::from_event(E::Raise), None);
    }

    #[test]
    fn solo_envia_cuando_cambia() {
        let (tx, rx) = unbounded();
        let t0 = Instant::now();
        let mut keys = MediaKeys {
            tx,
            last: None,
            last_sent: t0,
        };
        keys.update(None, t0);
        assert!(rx.try_recv().is_err(), "nada que publicar");
        keys.update(Some(info(PlaybackStatus::Playing, 0)), t0);
        assert!(rx.try_recv().is_ok());
        // La posición avanza sola: no se reenvía…
        keys.update(
            Some(info(PlaybackStatus::Playing, 1)),
            t0 + Duration::from_secs(1),
        );
        assert!(rx.try_recv().is_err());
        // …salvo cada POSITION_EVERY, tras un salto o si cambia otra cosa.
        keys.update(
            Some(info(PlaybackStatus::Playing, 5)),
            t0 + Duration::from_secs(5),
        );
        assert!(rx.try_recv().is_ok());
        keys.update(
            Some(info(PlaybackStatus::Playing, 60)),
            t0 + Duration::from_secs(6),
        );
        assert!(rx.try_recv().is_ok());
        keys.update(
            Some(info(PlaybackStatus::Paused, 60)),
            t0 + Duration::from_secs(6),
        );
        assert!(rx.try_recv().is_ok());
        keys.update(None, t0 + Duration::from_secs(7));
        assert_eq!(rx.try_recv(), Ok(None));
    }

    #[test]
    fn url_de_fichero() {
        #[cfg(windows)]
        assert_eq!(
            file_url(std::path::Path::new(r"C:\caché\a b.png")),
            r"file://C:\caché\a b.png"
        );
        #[cfg(not(windows))]
        assert_eq!(file_url(std::path::Path::new("/tmp/x.png")), "file:///tmp/x.png");
    }
}

/// Arranca los controles del sistema de verdad: `cargo test -p play-tui -- --ignored media`.
#[cfg(test)]
mod system_tests {
    use super::*;

    #[test]
    #[ignore]
    fn arranca_los_controles_del_sistema() {
        let (tx, _rx) = unbounded();
        let mut keys = MediaKeys::spawn(tx).expect("controles multimedia");
        keys.update(
            Some(MediaInfo {
                title: "Prueba de play".into(),
                artist: Some("play".into()),
                status: PlaybackStatus::Playing,
                duration: Some(Duration::from_secs(60)),
                ..Default::default()
            }),
            Instant::now(),
        );
        std::thread::sleep(Duration::from_millis(500));
        drop(keys);
    }
}
