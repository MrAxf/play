//! Captura de muestras para el visualizador.
//!
//! [`TapSource`] envuelve una [`Source`] de rodio y copia cada frame (mezclado a mono) en un
//! [`SampleTap`]: un búfer circular lock-free con un único escritor (el hilo de audio) del que
//! cualquier hilo puede leer las últimas N muestras sin bloquear.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::time::Duration;

use rodio::source::SeekError;
use rodio::{ChannelCount, SampleRate, Source};

/// Capacidad por defecto del tap (muestras mono).
pub const DEFAULT_TAP_CAPACITY: usize = 8192;

struct TapInner {
    buf: Box<[AtomicU32]>,
    mask: usize,
    /// Número total de muestras escritas (crece sin parar; la posición es `write & mask`).
    write: AtomicUsize,
    sample_rate: AtomicU32,
}

/// Búfer circular de muestras mono, compartible entre hilos.
#[derive(Clone)]
pub struct SampleTap {
    inner: Arc<TapInner>,
}

impl SampleTap {
    /// Crea un tap; `capacity` se redondea a la siguiente potencia de 2.
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(2).next_power_of_two();
        let buf = (0..cap)
            .map(|_| AtomicU32::new(0))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            inner: Arc::new(TapInner {
                buf,
                mask: cap - 1,
                write: AtomicUsize::new(0),
                sample_rate: AtomicU32::new(0),
            }),
        }
    }

    pub fn capacity(&self) -> usize {
        self.inner.buf.len()
    }

    /// Frecuencia de muestreo de lo último escrito (0 si aún no hay audio).
    pub fn sample_rate(&self) -> u32 {
        self.inner.sample_rate.load(Ordering::Relaxed)
    }

    pub(crate) fn set_sample_rate(&self, rate: u32) {
        self.inner.sample_rate.store(rate, Ordering::Relaxed);
    }

    /// Escribe una muestra. Debe llamarse desde un único hilo escritor.
    pub fn push(&self, sample: f32) {
        let w = self.inner.write.load(Ordering::Relaxed);
        self.inner.buf[w & self.inner.mask].store(sample.to_bits(), Ordering::Relaxed);
        self.inner.write.store(w.wrapping_add(1), Ordering::Release);
    }

    /// Copia en `out` las últimas `out.len()` muestras, de la más antigua a la más reciente.
    /// Si todavía no hay suficientes (o `out` es mayor que la capacidad), el principio se rellena
    /// con ceros.
    pub fn snapshot(&self, out: &mut [f32]) {
        let w = self.inner.write.load(Ordering::Acquire);
        let n = out.len().min(self.capacity()).min(w);
        let pad = out.len() - n;
        out[..pad].fill(0.0);
        let start = w.wrapping_sub(n);
        for (i, slot) in out[pad..].iter_mut().enumerate() {
            let idx = start.wrapping_add(i) & self.inner.mask;
            *slot = f32::from_bits(self.inner.buf[idx].load(Ordering::Relaxed));
        }
    }

    /// Pone a cero el contenido (p. ej. al parar o pausar, para que el visualizador caiga).
    pub fn clear(&self) {
        for s in self.inner.buf.iter() {
            s.store(0, Ordering::Relaxed);
        }
    }
}

impl Default for SampleTap {
    fn default() -> Self {
        Self::new(DEFAULT_TAP_CAPACITY)
    }
}

/// Envoltorio de [`Source`] que deja pasar las muestras intactas y copia su mezcla mono al tap.
pub struct TapSource<S> {
    inner: S,
    tap: SampleTap,
    channels: u16,
    frame_pos: u16,
    acc: f32,
    last_rate: u32,
}

impl<S: Source> TapSource<S> {
    pub fn new(inner: S, tap: SampleTap) -> Self {
        let channels = inner.channels().get();
        let rate = inner.sample_rate().get();
        tap.set_sample_rate(rate);
        Self {
            inner,
            tap,
            channels,
            frame_pos: 0,
            acc: 0.0,
            last_rate: rate,
        }
    }

    fn reset_frame(&mut self) {
        self.frame_pos = 0;
        self.acc = 0.0;
    }
}

impl<S: Source> Iterator for TapSource<S> {
    type Item = rodio::Sample;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let s = self.inner.next()?;
        if self.frame_pos == 0 {
            // Los canales y la frecuencia solo pueden cambiar en el límite de un span, que
            // siempre está alineado a frames: basta con mirarlos al empezar cada frame.
            self.channels = self.inner.channels().get();
            let rate = self.inner.sample_rate().get();
            if rate != self.last_rate {
                self.last_rate = rate;
                self.tap.set_sample_rate(rate);
            }
        }
        self.acc += s;
        self.frame_pos += 1;
        if self.frame_pos >= self.channels {
            self.tap.push(self.acc / f32::from(self.channels));
            self.reset_frame();
        }
        Some(s)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<S: Source> Source for TapSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }

    fn channels(&self) -> ChannelCount {
        self.inner.channels()
    }

    fn sample_rate(&self) -> SampleRate {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.reset_frame();
        self.inner.try_seek(pos)
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZero;

    use rodio::buffer::SamplesBuffer;

    use super::*;

    #[test]
    fn snapshot_devuelve_las_ultimas_muestras_en_orden() {
        let tap = SampleTap::new(8);
        for i in 0..20 {
            tap.push(i as f32);
        }
        let mut out = [0.0; 5];
        tap.snapshot(&mut out);
        assert_eq!(out, [15.0, 16.0, 17.0, 18.0, 19.0]);

        let mut all = [0.0; 8];
        tap.snapshot(&mut all);
        assert_eq!(all, [12.0, 13.0, 14.0, 15.0, 16.0, 17.0, 18.0, 19.0]);
    }

    #[test]
    fn snapshot_rellena_con_ceros_si_faltan_muestras() {
        let tap = SampleTap::new(8);
        tap.push(1.0);
        tap.push(2.0);
        let mut out = [9.0; 4];
        tap.snapshot(&mut out);
        assert_eq!(out, [0.0, 0.0, 1.0, 2.0]);

        // Más grande que la capacidad: solo hay `capacity` muestras reales.
        for i in 0..8 {
            tap.push(i as f32);
        }
        let mut big = [9.0; 10];
        tap.snapshot(&mut big);
        assert_eq!(big, [0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]);
    }

    #[test]
    fn capacidad_se_redondea_a_potencia_de_dos() {
        assert_eq!(SampleTap::new(1000).capacity(), 1024);
    }

    #[test]
    fn clear_pone_a_cero() {
        let tap = SampleTap::new(4);
        for _ in 0..4 {
            tap.push(1.0);
        }
        tap.clear();
        let mut out = [9.0; 4];
        tap.snapshot(&mut out);
        assert_eq!(out, [0.0; 4]);
    }

    #[test]
    fn tap_source_deja_pasar_muestras_y_mezcla_a_mono() {
        let data = vec![1.0, 0.0, 0.5, 0.5, -1.0, 1.0, 0.2, 0.4];
        let src = SamplesBuffer::new(
            NonZero::new(2).unwrap(),
            NonZero::new(44_100).unwrap(),
            data.clone(),
        );
        let tap = SampleTap::new(8);
        let tapped = TapSource::new(src, tap.clone());
        assert_eq!(tapped.channels().get(), 2);

        let passed: Vec<f32> = tapped.collect();
        assert_eq!(passed, data);

        let mut mono = [0.0; 4];
        tap.snapshot(&mut mono);
        let expected = [0.5, 0.5, 0.0, 0.3];
        for (a, b) in mono.iter().zip(expected) {
            assert!((a - b).abs() < 1e-6, "{mono:?} != {expected:?}");
        }
        assert_eq!(tap.sample_rate(), 44_100);
    }
}
