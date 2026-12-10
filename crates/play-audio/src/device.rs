//! Dispositivos de salida: enumerarlos y abrir uno por su nombre.

use rodio::cpal::traits::{DeviceTrait, HostTrait};
use rodio::{DeviceSinkBuilder, MixerDeviceSink, cpal};

use crate::error::AudioError;

/// Un dispositivo de salida de audio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDevice {
    pub name: String,
    /// Es la salida predeterminada del sistema.
    pub is_default: bool,
}

fn device_name(d: &cpal::Device) -> Option<String> {
    d.description().ok().map(|desc| desc.name().to_owned())
}

/// Las salidas de audio del sistema (puede tardar unas décimas en WASAPI).
pub fn output_devices() -> Result<Vec<OutputDevice>, AudioError> {
    let host = cpal::default_host();
    let default = host.default_output_device().as_ref().and_then(device_name);
    let devices = host
        .output_devices()
        .map_err(|e| AudioError::Device(e.to_string()))?
        .filter_map(|d| device_name(&d))
        .map(|name| OutputDevice {
            is_default: default.as_deref() == Some(name.as_str()),
            name,
        })
        .collect();
    Ok(devices)
}

/// Índice del dispositivo que encaja con `wanted`: el nombre exacto o, si no hay, el primero
/// que lo contenga sin distinguir mayúsculas («realtek» → «Altavoces (Realtek Audio)»).
pub fn find_device<S: AsRef<str>>(names: &[S], wanted: &str) -> Option<usize> {
    let wanted = wanted.trim();
    if wanted.is_empty() {
        return None;
    }
    names.iter().position(|n| n.as_ref() == wanted).or_else(|| {
        let w = wanted.to_lowercase();
        names.iter().position(|n| n.as_ref().to_lowercase().contains(&w))
    })
}

/// Abre la salida `name` (o la predeterminada con `None`). Devuelve el sink y el nombre real
/// del dispositivo. `on_error` recibe los errores del stream (p. ej. se desconecta).
pub(crate) fn open_sink<F>(name: Option<&str>, on_error: F) -> Result<(MixerDeviceSink, String), AudioError>
where
    F: FnMut(cpal::Error) + Send + Clone + 'static,
{
    let dev_err = |e: rodio::DeviceSinkError| AudioError::Device(e.to_string());
    let host = cpal::default_host();
    let (mut sink, actual) = match name {
        Some(wanted) => {
            let devices: Vec<cpal::Device> = host
                .output_devices()
                .map_err(|e| AudioError::Device(e.to_string()))?
                .collect();
            let names: Vec<String> = devices
                .iter()
                .map(|d| device_name(d).unwrap_or_default())
                .collect();
            let i = find_device(&names, wanted)
                .ok_or_else(|| AudioError::Device(format!("no existe la salida «{wanted}»")))?;
            let device = devices.into_iter().nth(i).expect("índice válido");
            let sink = DeviceSinkBuilder::from_device(device)
                .map_err(dev_err)?
                .with_error_callback(on_error)
                .open_sink_or_fallback()
                .map_err(dev_err)?;
            (sink, names[i].clone())
        }
        None => {
            let sink = match DeviceSinkBuilder::from_default_device()
                .and_then(|b| b.with_error_callback(on_error).open_sink_or_fallback())
            {
                Ok(s) => s,
                // Si la predeterminada falla, rodio prueba con las demás.
                Err(e) => {
                    tracing::warn!(error = %e, "no se pudo abrir la salida predeterminada");
                    DeviceSinkBuilder::open_default_sink().map_err(dev_err)?
                }
            };
            let actual = host
                .default_output_device()
                .as_ref()
                .and_then(device_name)
                .unwrap_or_else(|| "predeterminado".into());
            (sink, actual)
        }
    };
    sink.log_on_drop(false);
    Ok((sink, actual))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busca_por_nombre_exacto_o_parcial() {
        let names = [
            "Altavoces (Realtek Audio)",
            "Auriculares (USB)",
            "Realtek Digital Output",
        ];
        assert_eq!(find_device(&names, "Realtek Digital Output"), Some(2));
        assert_eq!(find_device(&names, "realtek"), Some(0));
        assert_eq!(find_device(&names, "usb"), Some(1));
        assert_eq!(find_device(&names, "hdmi"), None);
        assert_eq!(find_device(&names, "  "), None);
    }

    /// Necesita dispositivos reales: `cargo test -p play-audio -- --ignored`.
    #[test]
    #[ignore]
    fn enumera_dispositivos_reales() {
        let list = output_devices().expect("enumerar salidas");
        println!("{list:#?}");
        assert!(!list.is_empty());
        assert!(list.iter().filter(|d| d.is_default).count() <= 1);
    }
}
