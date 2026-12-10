use std::io;

/// Errores del motor de audio.
#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("no se pudo abrir el dispositivo de audio: {0}")]
    Device(String),
    #[error("no se pudo abrir el audio: {0}")]
    Open(#[from] io::Error),
    #[error("no se pudo decodificar el audio: {0}")]
    Decode(String),
    #[error("origen no soportado todavía: {0}")]
    Unsupported(String),
    #[error("el motor de audio se ha detenido")]
    EngineGone,
}
