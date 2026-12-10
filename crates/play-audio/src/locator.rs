use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

/// De dónde sale el audio de una pista.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaLocator {
    /// Fichero local.
    File(PathBuf),
    /// Audio remoto por HTTP(S) (streaming con descarga progresiva).
    Url(RemoteMedia),
}

/// Un audio remoto: la URL directa y lo necesario para pedirla.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoteMedia {
    pub url: String,
    /// Cabeceras HTTP que exige el servidor (User-Agent, Referer…).
    pub headers: BTreeMap<String, String>,
    /// Contenedor o códec (`webm`, `m4a`, `opus`…), como pista para el decodificador.
    pub format: Option<String>,
}

impl RemoteMedia {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            ..Default::default()
        }
    }

    /// Extensión para el probe: `format` o, si no, la de la ruta de la URL.
    pub fn extension(&self) -> Option<String> {
        if let Some(f) = &self.format {
            return Some(f.to_ascii_lowercase());
        }
        let path = self.url.split(['?', '#']).next()?;
        let name = path.rsplit('/').next()?;
        let (_, ext) = name.rsplit_once('.')?;
        (!ext.is_empty() && ext.len() <= 5).then(|| ext.to_ascii_lowercase())
    }

    /// Esquema y host, sin ruta ni parámetros (las URL firmadas no deben acabar en los logs).
    pub fn host(&self) -> &str {
        let rest = self.url.split_once("://").map_or(self.url.as_str(), |(_, r)| r);
        rest.split(['/', '?', '#']).next().unwrap_or(rest)
    }
}

impl fmt::Display for MediaLocator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MediaLocator::File(p) => write!(f, "{}", p.display()),
            MediaLocator::Url(m) => write!(f, "{}/…", m.host()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_url_no_se_muestra_entera() {
        let m = RemoteMedia::new("https://rr3.googlevideo.com/videoplayback?sig=SECRETO");
        assert_eq!(MediaLocator::Url(m).to_string(), "rr3.googlevideo.com/…");
    }

    #[test]
    fn extension_de_formato_o_de_la_url() {
        assert_eq!(
            RemoteMedia::new("http://x/a/b.MP3?x=1").extension().as_deref(),
            Some("mp3")
        );
        assert_eq!(RemoteMedia::new("http://x/videoplayback?a=b").extension(), None);
        let m = RemoteMedia {
            format: Some("WebM".into()),
            ..RemoteMedia::new("http://x/a.mp3")
        };
        assert_eq!(m.extension().as_deref(), Some("webm"));
    }
}
