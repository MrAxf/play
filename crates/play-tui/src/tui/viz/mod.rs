//! Estado del visualizador: niveles suavizados por banda, picos y forma de onda.
//!
//! El bucle principal lo alimenta con las últimas muestras del tap del motor de audio
//! ([`VizState::feed`]) antes de cada frame; el render solo lee.

pub mod spectrum;

use spectrum::{Analyzer, FFT_SIZE};

/// Lo que baja una barra por segundo (en fracción de la altura).
const FALL_PER_SEC: f32 = 2.5;
/// Tiempo que un pico se queda quieto antes de caer.
const PEAK_HOLD: f32 = 0.25;
/// Aceleración de la caída de los picos (fracción de la altura por s²).
const PEAK_GRAVITY: f32 = 6.0;
/// Muestras que se guardan para la forma de onda.
const WAVE_LEN: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VizMode {
    #[default]
    Bars,
    Mirror,
    Wave,
    Off,
}

impl VizMode {
    pub const ALL: [VizMode; 4] = [VizMode::Bars, VizMode::Mirror, VizMode::Wave, VizMode::Off];

    pub fn name(self) -> &'static str {
        match self {
            VizMode::Bars => "bars",
            VizMode::Mirror => "mirror",
            VizMode::Wave => "wave",
            VizMode::Off => "off",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            VizMode::Bars => "barras",
            VizMode::Mirror => "espejo",
            VizMode::Wave => "onda",
            VizMode::Off => "apagado",
        }
    }

    pub fn parse(s: &str) -> Option<VizMode> {
        let s = s.trim().to_lowercase();
        VizMode::ALL.into_iter().find(|m| m.name() == s || m.label() == s)
    }

    pub fn next(self) -> VizMode {
        match self {
            VizMode::Bars => VizMode::Mirror,
            VizMode::Mirror => VizMode::Wave,
            VizMode::Wave => VizMode::Off,
            VizMode::Off => VizMode::Bars,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Peak {
    pub level: f32,
    hold: f32,
    vel: f32,
}

#[derive(Debug, Default)]
pub struct VizState {
    pub mode: VizMode,
    /// Bandas que caben en el área del último render (0 = no se ve).
    pub bands: usize,
    pub levels: Vec<f32>,
    pub peaks: Vec<Peak>,
    /// Muestras desde un cruce por cero ascendente (para que la onda no baile).
    pub wave: Vec<f32>,
    analyzer: Analyzer,
    samples: Vec<f32>,
}

impl VizState {
    pub fn new(mode: VizMode) -> Self {
        Self {
            mode,
            ..Default::default()
        }
    }

    /// Si el último render dibujó el visualizador.
    pub fn visible(&self) -> bool {
        self.mode != VizMode::Off && self.bands > 0
    }

    /// Todo está en reposo (no hace falta seguir animando).
    pub fn is_idle(&self) -> bool {
        self.levels.iter().all(|&l| l == 0.0)
            && self.peaks.iter().all(|p| p.level == 0.0)
            && self.wave.iter().all(|&s| s == 0.0)
    }

    /// Búfer donde el bucle copia las últimas muestras antes de llamar a [`Self::feed`].
    pub fn sample_buf(&mut self) -> &mut [f32] {
        self.samples.resize(FFT_SIZE, 0.0);
        &mut self.samples
    }

    /// Analiza las muestras de [`Self::sample_buf`] y avanza la animación `dt` segundos.
    pub fn feed_buffered(&mut self, sample_rate: u32, dt: f32) {
        let samples = std::mem::take(&mut self.samples);
        self.feed(&samples, sample_rate, dt);
        self.samples = samples;
    }

    pub fn feed(&mut self, samples: &[f32], sample_rate: u32, dt: f32) {
        let dt = dt.clamp(0.0, 0.25);
        let n = self.bands;
        if self.levels.len() != n {
            self.levels = vec![0.0; n];
            self.peaks = vec![Peak::default(); n];
        }
        let target = self.analyzer.analyze(samples, sample_rate, n);
        for ((level, peak), &t) in self.levels.iter_mut().zip(&mut self.peaks).zip(target) {
            // Sube de golpe, baja despacio.
            *level = if t >= *level {
                t
            } else {
                (*level - FALL_PER_SEC * dt).max(t)
            };
            if *level >= peak.level {
                *peak = Peak {
                    level: *level,
                    hold: PEAK_HOLD,
                    vel: 0.0,
                };
            } else if peak.hold > 0.0 {
                peak.hold -= dt;
            } else {
                peak.vel += PEAK_GRAVITY * dt;
                peak.level = (peak.level - peak.vel * dt).max(*level);
            }
        }
        self.feed_wave(samples);
    }

    fn feed_wave(&mut self, samples: &[f32]) {
        self.wave.clear();
        if samples.len() < 2 {
            return;
        }
        let len = WAVE_LEN.min(samples.len() / 2);
        // El último cruce por cero ascendente que deje `len` muestras por delante.
        let search_end = samples.len() - len;
        let start = (1..=search_end)
            .rev()
            .find(|&i| samples[i - 1] < 0.0 && samples[i] >= 0.0)
            .unwrap_or(search_end);
        self.wave.extend_from_slice(&samples[start..start + len]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (std::f32::consts::TAU * freq * i as f32 / 44_100.0).sin() * 0.8)
            .collect()
    }

    #[test]
    fn modos_en_ciclo_y_por_nombre() {
        let mut m = VizMode::Bars;
        for _ in 0..4 {
            m = m.next();
        }
        assert_eq!(m, VizMode::Bars);
        assert_eq!(VizMode::parse("Mirror"), Some(VizMode::Mirror));
        assert_eq!(VizMode::parse("onda"), Some(VizMode::Wave));
        assert_eq!(VizMode::parse("x"), None);
    }

    #[test]
    fn tras_el_silencio_cae_hasta_el_reposo() {
        let mut v = VizState::new(VizMode::Bars);
        v.bands = 30;
        v.feed(&sine(1000.0, FFT_SIZE), 44_100, 0.033);
        assert!(!v.is_idle());
        let max = |v: &VizState| v.levels.iter().copied().fold(0.0, f32::max);
        let peak_max = |v: &VizState| v.peaks.iter().map(|p| p.level).fold(0.0, f32::max);
        let silence = vec![0.0; FFT_SIZE];
        let (mut prev, mut prev_peak) = (max(&v), peak_max(&v));
        for _ in 0..200 {
            v.feed(&silence, 44_100, 0.033);
            assert!(max(&v) <= prev && peak_max(&v) <= prev_peak);
            // Los picos nunca quedan por debajo de su barra.
            assert!(v.levels.iter().zip(&v.peaks).all(|(l, p)| p.level >= *l));
            (prev, prev_peak) = (max(&v), peak_max(&v));
        }
        assert!(v.is_idle());
    }

    #[test]
    fn la_onda_empieza_en_un_cruce_por_cero() {
        let mut v = VizState::new(VizMode::Wave);
        let s: Vec<f32> = sine(441.0, FFT_SIZE + 7).into_iter().skip(7).collect();
        v.feed(&s, 44_100, 0.033);
        assert_eq!(v.wave.len(), WAVE_LEN);
        assert!(v.wave[0] >= 0.0 && v.wave[0] < 0.1, "{}", v.wave[0]);
        assert!(v.wave[1] > v.wave[0]);
    }

    #[test]
    fn cambia_el_numero_de_bandas() {
        let mut v = VizState::new(VizMode::Bars);
        v.bands = 10;
        v.feed(&sine(500.0, FFT_SIZE), 44_100, 0.03);
        assert_eq!(v.levels.len(), 10);
        v.bands = 4;
        v.feed(&sine(500.0, FFT_SIZE), 44_100, 0.03);
        assert_eq!((v.levels.len(), v.peaks.len()), (4, 4));
    }
}
