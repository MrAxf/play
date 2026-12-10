//! play-audio: motor de reproducción y tap de muestras para el visualizador.

mod decode;
mod device;
mod engine;
mod error;
mod http;
mod locator;
mod tap;

pub use decode::SymphoniaSource;
pub use device::{OutputDevice, find_device, output_devices};
pub use engine::{AudioEngine, PlaybackStatus, PlayerEvent, PlayerState, VOLUME_MAX};
pub use error::AudioError;
pub use http::{HttpReader, HttpStream};
pub use locator::{MediaLocator, RemoteMedia};
pub use tap::{DEFAULT_TAP_CAPACITY, SampleTap, TapSource};
