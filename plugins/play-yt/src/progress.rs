//! Salida de yt-dlp durante una descarga.
//!
//! Con `--progress-template "download:[play] %(progress.downloaded_bytes)s %(progress.total_bytes,progress.total_bytes_estimate)s"`
//! cada línea de progreso es `[play] <descargados> <total|NA>`; con `--print after_move:filepath`
//! la última línea es la ruta final.

/// Prefijo de las líneas de progreso.
pub const PREFIX: &str = "[play]";

/// Plantilla para `--progress-template`.
pub const TEMPLATE: &str =
    "download:[play] %(progress.downloaded_bytes)s %(progress.total_bytes,progress.total_bytes_estimate)s";

/// Porcentaje que corresponde a la descarga; el resto es la conversión y el incrustado.
pub const DOWNLOAD_SHARE: f32 = 90.0;

#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    /// Bytes descargados y total (si se conoce).
    Progress { done: u64, total: Option<u64> },
    /// Ruta del fichero terminado.
    Path(String),
}

pub fn parse(line: &str) -> Option<Line> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    if let Some(rest) = line.strip_prefix(PREFIX) {
        let mut it = rest.split_whitespace();
        let done = number(it.next()?)?;
        let total = it.next().and_then(number).filter(|&t| t > 0);
        return Some(Line::Progress { done, total });
    }
    Some(Line::Path(line.to_string()))
}

/// yt-dlp escribe los bytes como entero o como float (`1234.0`), y `NA` si no los sabe.
fn number(s: &str) -> Option<u64> {
    s.parse::<u64>().ok().or_else(|| {
        s.parse::<f64>()
            .ok()
            .filter(|f| f.is_finite() && *f >= 0.0)
            .map(|f| f as u64)
    })
}

/// Porcentaje global (0–[`DOWNLOAD_SHARE`]) de una línea de progreso.
pub fn percent(done: u64, total: Option<u64>) -> Option<f32> {
    let total = total?;
    Some((done as f64 / total as f64).clamp(0.0, 1.0) as f32 * DOWNLOAD_SHARE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lineas() {
        assert_eq!(
            parse("[play] 1024 252182"),
            Some(Line::Progress {
                done: 1024,
                total: Some(252_182)
            })
        );
        assert_eq!(
            parse("[play] 2048.0 NA\r"),
            Some(Line::Progress {
                done: 2048,
                total: None
            })
        );
        assert_eq!(
            parse(r"C:\Música\Daft Punk\One More Time.opus"),
            Some(Line::Path(r"C:\Música\Daft Punk\One More Time.opus".into()))
        );
        assert_eq!(parse("   "), None);
        assert_eq!(parse("[play] x y"), None);
    }

    #[test]
    fn porcentaje() {
        assert_eq!(percent(50, Some(100)), Some(45.0));
        assert_eq!(percent(200, Some(100)), Some(90.0));
        assert_eq!(percent(5, None), None);
    }
}
