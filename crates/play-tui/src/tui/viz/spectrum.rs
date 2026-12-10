//! Análisis de espectro: ventana de Hann → FFT → dB → bandas logarítmicas.

use std::fmt;
use std::sync::Arc;

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

/// Muestras por análisis (a 44,1 kHz, ~46 ms y bins de ~21,5 Hz).
pub const FFT_SIZE: usize = 2048;
const MIN_FREQ: f32 = 30.0;
const MAX_FREQ: f32 = 16_000.0;
/// Rango dinámico que se muestra: por debajo de esto, la barra vale 0.
const FLOOR_DB: f32 = -70.0;
/// Inclinación (dB por octava respecto a 1 kHz) para compensar que la música tiene mucha menos
/// energía en agudos que en graves.
const TILT_DB_PER_OCTAVE: f32 = 3.0;

pub struct Analyzer {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    buf: Vec<Complex32>,
    scratch: Vec<Complex32>,
    /// Magnitudes normalizadas (1,0 = seno a escala completa) de los bins 0..N/2.
    mags: Vec<f32>,
    out: Vec<f32>,
}

impl fmt::Debug for Analyzer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Analyzer").field("size", &FFT_SIZE).finish()
    }
}

impl Default for Analyzer {
    fn default() -> Self {
        let fft = FftPlanner::new().plan_fft_forward(FFT_SIZE);
        let scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
        let window = (0..FFT_SIZE)
            .map(|i| {
                let x = std::f32::consts::TAU * i as f32 / (FFT_SIZE - 1) as f32;
                0.5 - 0.5 * x.cos()
            })
            .collect();
        Self {
            fft,
            window,
            buf: vec![Complex32::default(); FFT_SIZE],
            scratch,
            mags: vec![0.0; FFT_SIZE / 2],
            out: Vec::new(),
        }
    }
}

impl Analyzer {
    /// Niveles (0–1) de `bands` bandas logarítmicas entre 30 Hz y min(16 kHz, sr/2). Usa las
    /// últimas [`FFT_SIZE`] muestras de `samples` (rellena con ceros si hay menos).
    pub fn analyze(&mut self, samples: &[f32], sample_rate: u32, bands: usize) -> &[f32] {
        self.out.clear();
        self.out.resize(bands, 0.0);
        if bands == 0 || sample_rate == 0 {
            return &self.out;
        }
        let tail = &samples[samples.len().saturating_sub(FFT_SIZE)..];
        let pad = FFT_SIZE - tail.len();
        for (i, c) in self.buf.iter_mut().enumerate() {
            let s = if i < pad { 0.0 } else { tail[i - pad] };
            *c = Complex32::new(s * self.window[i], 0.0);
        }
        self.fft.process_with_scratch(&mut self.buf, &mut self.scratch);
        // Un seno de amplitud 1 con ventana de Hann da |X| ≈ N/4 en su bin.
        let norm = 4.0 / FFT_SIZE as f32;
        for (m, c) in self.mags.iter_mut().zip(&self.buf) {
            *m = c.norm() * norm;
        }

        let sr = sample_rate as f32;
        let df = sr / FFT_SIZE as f32;
        let hi = MAX_FREQ.min(sr / 2.0);
        let lo = MIN_FREQ.min(hi / 2.0);
        let ratio = hi / lo;
        let last_bin = self.mags.len() - 1;
        for (b, out) in self.out.iter_mut().enumerate() {
            let f0 = lo * ratio.powf(b as f32 / bands as f32);
            let f1 = lo * ratio.powf((b + 1) as f32 / bands as f32);
            let k0 = (f0 / df).ceil() as usize;
            let k1 = ((f1 / df).floor() as usize).min(last_bin);
            let fc = (f0 * f1).sqrt();
            let mag = if k0 <= k1 {
                self.mags[k0..=k1].iter().copied().fold(0.0, f32::max)
            } else {
                // Banda más estrecha que un bin (graves): se interpola entre los vecinos.
                let x = fc / df;
                let k = (x.floor() as usize).min(last_bin - 1);
                let t = x - k as f32;
                self.mags[k] * (1.0 - t) + self.mags[k + 1] * t
            };
            let db = 20.0 * mag.max(1e-9).log10() + TILT_DB_PER_OCTAVE * (fc / 1000.0).log2();
            *out = ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0);
        }
        &self.out
    }
}

/// Frecuencias (inicio, fin) de la banda `b` de `bands` (para los tests).
#[cfg(test)]
pub fn band_range(b: usize, bands: usize, sample_rate: u32) -> (f32, f32) {
    let hi = MAX_FREQ.min(sample_rate as f32 / 2.0);
    let lo = MIN_FREQ.min(hi / 2.0);
    let ratio = hi / lo;
    (
        lo * ratio.powf(b as f32 / bands as f32),
        lo * ratio.powf((b + 1) as f32 / bands as f32),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, sr: u32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (std::f32::consts::TAU * freq * i as f32 / sr as f32).sin() * 0.8)
            .collect()
    }

    fn argmax(v: &[f32]) -> usize {
        v.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0
    }

    #[test]
    fn un_seno_de_1khz_cae_en_su_banda() {
        let mut a = Analyzer::default();
        for sr in [44_100, 48_000] {
            for bands in [16, 40, 120] {
                let levels = a.analyze(&sine(1000.0, sr, 4096), sr, bands).to_vec();
                let peak = argmax(&levels);
                let (f0, f1) = band_range(peak, bands, sr);
                assert!(
                    f0 <= 1000.0 * 1.03 && 1000.0 <= f1 * 1.03,
                    "sr={sr} bands={bands}: pico en {f0}–{f1} Hz"
                );
                assert!(levels[peak] > 0.8, "{}", levels[peak]);
                // Lejos del seno no hay casi nada.
                assert!(levels[0] < 0.3 && levels[bands - 1] < 0.4, "{levels:?}");
            }
        }
    }

    #[test]
    fn el_silencio_da_cero() {
        let mut a = Analyzer::default();
        assert!(a.analyze(&[0.0; FFT_SIZE], 44_100, 50).iter().all(|&l| l == 0.0));
        // Sin muestras o sin frecuencia, también.
        assert!(a.analyze(&[], 44_100, 10).iter().all(|&l| l == 0.0));
        assert!(
            a.analyze(&sine(440.0, 44_100, 100), 0, 10)
                .iter()
                .all(|&l| l == 0.0)
        );
    }

    #[test]
    fn con_muchas_bandas_no_hay_huecos_en_los_graves() {
        // Ruido blanco: todas las bandas deben tener nivel (ninguna se queda sin bins).
        let mut x: u32 = 12345;
        let noise: Vec<f32> = (0..FFT_SIZE)
            .map(|_| {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (x >> 16) as f32 / 32768.0 - 1.0
            })
            .collect();
        let mut a = Analyzer::default();
        let levels = a.analyze(&noise, 44_100, 120);
        assert!(levels.iter().all(|&l| l > 0.0), "{levels:?}");
    }
}
