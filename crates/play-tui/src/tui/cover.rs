//! Carátulas: carga en segundo plano con caché en disco y su protocolo de imagen.

use std::collections::VecDeque;
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crossbeam_channel::{Sender, unbounded};
use image::DynamicImage;
use play_core::TrackId;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::protocol::StatefulProtocol;
use ratatui_image::{Resize, StatefulImage};

use super::event::AppEvent;

/// Lado mayor de las carátulas que se guardan en caché.
const CACHE_SIZE: u32 = 512;
/// Carátulas decodificadas que se guardan en memoria.
const MEMORY_CACHE: usize = 8;

/// Protocolo de imagen pedido en `config.toml` (`covers = …`). Con `off` también se detecta,
/// por si se activan después con `:covers on`.
pub fn picker_for(setting: &str) -> Picker {
    let forced = match setting {
        "sixel" => Some(ProtocolType::Sixel),
        "kitty" => Some(ProtocolType::Kitty),
        "iterm2" => Some(ProtocolType::Iterm2),
        "halfblocks" => return Picker::halfblocks(),
        _ => None,
    };
    // La consulta lee la respuesta del terminal por stdin: debe hacerse antes de lanzar el hilo
    // que lee la entrada.
    let mut picker = Picker::from_query_stdio().unwrap_or_else(|e| {
        tracing::info!(error = %e, "el terminal no respondió a la consulta de gráficos");
        Picker::halfblocks()
    });
    if let Some(p) = forced {
        picker.set_protocol_type(p);
    }
    tracing::info!(protocol = ?picker.protocol_type(), font = ?picker.font_size(), "carátulas");
    picker
}

/// La carátula que se muestra.
#[derive(Default)]
pub struct CoverView {
    /// Sin picker (tests, `covers = "off"`) no hay imágenes: siempre el marcador.
    pub picker: Option<Picker>,
    /// Pista de la carátula pedida o mostrada.
    pub track: Option<TrackId>,
    proto: Option<StatefulProtocol>,
}

impl fmt::Debug for CoverView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CoverView")
            .field("track", &self.track)
            .field("image", &self.proto.is_some())
            .finish()
    }
}

impl CoverView {
    /// Hay que pedir la carátula de `id` (no es la que ya se tiene o se ha pedido).
    pub fn wants(&self, id: TrackId) -> bool {
        self.picker.is_some() && self.track != Some(id)
    }

    /// Se ha pedido la carátula de `id` (o se quita con `None`).
    pub fn expect(&mut self, id: Option<TrackId>) {
        if self.track != id {
            self.track = id;
            self.proto = None;
        }
    }

    /// Llega la imagen de `id`; se descarta si ya suena otra pista.
    pub fn loaded(&mut self, id: TrackId, image: Option<Arc<DynamicImage>>) {
        if self.track != Some(id) {
            return;
        }
        self.proto = match (&self.picker, image) {
            (Some(p), Some(img)) => Some(p.new_resize_protocol((*img).clone())),
            _ => None,
        };
    }

    /// Dibuja la imagen; devuelve `false` si no hay (para dibujar el marcador).
    pub fn render(&mut self, f: &mut Frame, area: Rect) -> bool {
        let Some(proto) = &mut self.proto else {
            return false;
        };
        let size = proto.size_for(Resize::Fit(None), area.into());
        // Centrada en el área.
        let r = Rect::new(
            area.x + area.width.saturating_sub(size.width) / 2,
            area.y + area.height.saturating_sub(size.height) / 2,
            size.width.min(area.width),
            size.height.min(area.height),
        );
        f.render_stateful_widget(StatefulImage::default(), r, proto);
        true
    }
}

/// De dónde sale una carátula.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CoverSource {
    /// Incrustada en el fichero o junto a él (`cover.jpg`…).
    File(PathBuf),
    /// Miniatura de un plugin (se descarga).
    Url(String),
}

/// Hilo que decodifica carátulas. Si se acumulan peticiones, atiende solo la última.
pub struct CoverLoader {
    tx: Sender<(TrackId, CoverSource)>,
}

impl CoverLoader {
    pub fn spawn(cache_dir: PathBuf, events: Sender<AppEvent>) -> std::io::Result<Self> {
        let (tx, rx) = unbounded::<(TrackId, CoverSource)>();
        std::thread::Builder::new()
            .name("play-covers".into())
            .spawn(move || {
                let mut memory: VecDeque<(u64, Arc<DynamicImage>)> = VecDeque::new();
                while let Ok(mut req) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        req = newer;
                    }
                    let (id, source) = req;
                    let key = cache_key(&source);
                    let image = match memory.iter().position(|(k, _)| *k == key) {
                        Some(i) => {
                            let hit = memory.remove(i).expect("índice válido");
                            memory.push_back(hit.clone());
                            Some(hit.1)
                        }
                        None => {
                            let img = load(&cache_dir, key, &source).map(Arc::new);
                            if let Some(img) = &img {
                                memory.push_back((key, img.clone()));
                                if memory.len() > MEMORY_CACHE {
                                    memory.pop_front();
                                }
                            }
                            img
                        }
                    };
                    if events.send(AppEvent::Cover { id, image }).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self { tx })
    }

    pub fn request(&self, id: TrackId, source: CoverSource) {
        let _ = self.tx.send((id, source));
    }
}

/// Clave de caché: la ruta y su fecha de modificación (si cambia el fichero, cambia la
/// clave), o la URL.
/// Dónde queda en caché la carátula de `source` (si ya se ha cargado alguna vez).
pub fn cached_path(cache_dir: &Path, source: &CoverSource) -> PathBuf {
    cache_dir.join(format!("{:016x}.png", cache_key(source)))
}

fn cache_key(source: &CoverSource) -> u64 {
    let mut h = DefaultHasher::new();
    source.hash(&mut h);
    if let CoverSource::File(path) = source
        && let Ok(m) = std::fs::metadata(path).and_then(|m| m.modified())
    {
        m.hash(&mut h);
    }
    h.finish()
}

/// Descarga una miniatura (como mucho 4 MiB).
fn fetch(url: &str) -> Option<Vec<u8>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(15)))
        .build()
        .into();
    match agent.get(url).call() {
        Ok(mut resp) => resp
            .body_mut()
            .with_config()
            .limit(4 * 1024 * 1024)
            .read_to_vec()
            .ok(),
        Err(e) => {
            tracing::warn!(error = %e, "no se pudo descargar la miniatura");
            None
        }
    }
}

/// Las miniaturas de vídeo son apaisadas (y las 4:3 de YouTube llevan bandas negras con la
/// imagen 16:9 dentro): se recorta el cuadrado central de la imagen útil.
fn square_thumbnail(img: DynamicImage) -> DynamicImage {
    let (w, h) = (img.width(), img.height());
    // 4:3 con la imagen 16:9 en medio: alto útil = ancho · 9/16.
    let useful_h = if w * 3 == h * 4 { w * 9 / 16 } else { h };
    let side = w.min(useful_h);
    img.crop_imm((w - side) / 2, (h - side) / 2, side, side)
}

fn load(cache_dir: &Path, key: u64, source: &CoverSource) -> Option<DynamicImage> {
    let cached = cache_dir.join(format!("{key:016x}.png"));
    if let Ok(img) = image::open(&cached) {
        return Some(img);
    }
    let bytes = match source {
        CoverSource::File(path) => play_core::cover::cover_bytes(path)?,
        CoverSource::Url(url) => fetch(url)?,
    };
    let img = match image::load_from_memory(&bytes) {
        Ok(img) => img,
        Err(e) => {
            tracing::warn!(?source, error = %e, "carátula ilegible");
            return None;
        }
    };
    let img = match source {
        CoverSource::Url(_) => square_thumbnail(img),
        CoverSource::File(_) => img,
    };
    let img = if img.width() > CACHE_SIZE || img.height() > CACHE_SIZE {
        img.thumbnail(CACHE_SIZE, CACHE_SIZE)
    } else {
        img
    };
    let saved = std::fs::create_dir_all(cache_dir).and_then(|_| {
        img.save(&cached)
            .map_err(|e| std::io::Error::other(e.to_string()))
    });
    if let Err(e) = saved {
        tracing::warn!(error = %e, "no se pudo guardar la carátula en caché");
    }
    Some(img)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodifica_redimensiona_y_cachea() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("musica");
        std::fs::create_dir_all(&music).unwrap();
        let track = music.join("a.flac");
        std::fs::write(&track, b"no importa").unwrap();
        DynamicImage::new_rgb8(1000, 800)
            .save(music.join("cover.png"))
            .unwrap();
        let cache = dir.path().join("cache");
        let track = CoverSource::File(track);
        let key = cache_key(&track);
        let img = load(&cache, key, &track).unwrap();
        assert_eq!((img.width(), img.height()), (512, 410));
        assert!(cache.join(format!("{key:016x}.png")).exists());
        // La segunda vez sale de la caché aunque ya no esté la original.
        std::fs::remove_file(music.join("cover.png")).unwrap();
        assert!(load(&cache, key, &track).is_some());
        assert!(load(&cache, key + 1, &track).is_none());
    }

    #[test]
    fn miniaturas_cuadradas() {
        // 480×360 de YouTube: 16:9 dentro de 4:3 → cuadrado de 270.
        let img = square_thumbnail(DynamicImage::new_rgb8(480, 360));
        assert_eq!((img.width(), img.height()), (270, 270));
        let img = square_thumbnail(DynamicImage::new_rgb8(1280, 720));
        assert_eq!((img.width(), img.height()), (720, 720));
        let img = square_thumbnail(DynamicImage::new_rgb8(300, 500));
        assert_eq!((img.width(), img.height()), (300, 300));
    }

    #[test]
    fn descarta_caratulas_de_otra_pista() {
        let mut v = CoverView {
            picker: Some(Picker::halfblocks()),
            ..Default::default()
        };
        assert!(v.wants(1));
        v.expect(Some(1));
        assert!(!v.wants(1));
        v.expect(Some(2));
        let img = Arc::new(DynamicImage::new_rgb8(4, 4));
        v.loaded(1, Some(img.clone()));
        assert!(v.proto.is_none());
        v.loaded(2, Some(img));
        assert!(v.proto.is_some());
    }
}
