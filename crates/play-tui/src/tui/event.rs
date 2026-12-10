//! Eventos que recibe la aplicación y los hilos que los producen.

use std::sync::Arc;

use crossbeam_channel::{Receiver, Sender};
use image::DynamicImage;
use play_audio::{OutputDevice, PlayerEvent};
use play_core::{ScanEvent, TrackId, WatchEvent};
use play_plugin_host::HostEvent;
use ratatui::crossterm::event::{self, Event};

use super::media::MediaKey;

/// Todo lo que puede cambiar el estado de la aplicación.
#[derive(Debug, Clone, PartialEq)]
pub enum AppEvent {
    /// Teclado, ratón, cambio de tamaño… (crossterm).
    Term(Event),
    /// Pulso periódico (debounce de la búsqueda, caducidad de mensajes).
    Tick,
    Player(PlayerEvent),
    Scan(ScanEvent),
    /// El escaneo terminó con un error (de la base de datos).
    ScanFailed(String),
    /// La carátula de una pista (o `None` si no se pudo leer).
    Cover {
        id: TrackId,
        image: Option<Arc<DynamicImage>>,
    },
    /// Algo de los plugins (estado, respuestas, progreso…).
    Plugin(HostEvent),
    /// Tecla multimedia o botón del panel de medios del sistema.
    Media(MediaKey),
    /// Cambios en las carpetas de música ya aplicados a la biblioteca.
    Watch(WatchEvent),
    /// Salidas de audio disponibles (`show`: mostrarlas en un toast).
    Devices {
        list: Vec<OutputDevice>,
        show: bool,
    },
}

/// Lee la entrada del terminal en un hilo propio. El hilo vive hasta que se cierra el canal
/// (o hasta que termina el proceso: `event::read` bloquea).
pub fn spawn_input_reader(tx: Sender<AppEvent>) {
    std::thread::Builder::new()
        .name("play-input".into())
        .spawn(move || {
            loop {
                match event::read() {
                    Ok(ev) => {
                        if tx.send(AppEvent::Term(ev)).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "error leyendo la entrada del terminal");
                        break;
                    }
                }
            }
        })
        .expect("no se pudo crear el hilo de entrada");
}

/// Reenvía los eventos del motor de audio al canal de la aplicación.
pub fn spawn_player_forwarder(rx: Receiver<PlayerEvent>, tx: Sender<AppEvent>) {
    std::thread::Builder::new()
        .name("play-player-events".into())
        .spawn(move || {
            for ev in rx {
                if tx.send(AppEvent::Player(ev)).is_err() {
                    break;
                }
            }
        })
        .expect("no se pudo crear el hilo de eventos de audio");
}
