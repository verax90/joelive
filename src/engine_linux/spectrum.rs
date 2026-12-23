// SPDX-License-Identifier: GPL-3.0-only
//! Espectro de lo que suena en el directo, para las fuentes «Visualizador»:
//! una FFT de lo último que salió de la mezcla, repartida en bandas de graves
//! a agudos y suavizada para que las barras suban deprisa y caigan despacio.

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

pub const BANDS: usize = 96;
/// 85 ms a 48 kHz: resolución de sobra en los graves.
pub const WINDOW: usize = 4096;

/// Altura de cada banda, de 0 a 1.
pub type Levels = [f32; BANDS];

const LOWEST_HZ: f32 = 40.0;
const HIGHEST_HZ: f32 = 14_000.0;
/// Margen que se ve: por debajo de esto, la barra está a cero.
const RANGE_DB: f32 = 50.0;
const TOP_DB: f32 = -12.0;
/// La música lleva menos energía cuanto más agudo: se compensa por octava.
const TILT_DB: f32 = 3.5;
const RISE_SECS: f32 = 0.02;
const FALL_SECS: f32 = 0.16;

pub struct Spectrum {
    fft: Arc<dyn Fft<f32>>,
    hann: Vec<f32>,
    work: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    levels: Levels,
}

impl Spectrum {
    pub fn new() -> Self {
        let fft = FftPlanner::new().plan_fft_forward(WINDOW);
        let step = std::f32::consts::TAU / WINDOW as f32;
        Self {
            hann: (0..WINDOW).map(|i| 0.5 - 0.5 * (i as f32 * step).cos()).collect(),
            work: vec![Complex::default(); WINDOW],
            scratch: vec![Complex::default(); fft.get_inplace_scratch_len()],
            fft,
            levels: [0.0; BANDS],
        }
    }

    /// Avanza `secs` con las últimas `WINDOW` muestras (mono, a `rate` Hz).
    pub fn update(&mut self, samples: &[f32], rate: u32, secs: f32) -> Levels {
        for ((slot, sample), hann) in self.work.iter_mut().zip(samples).zip(&self.hann) {
            *slot = Complex::new(sample * hann, 0.0);
        }
        self.fft.process_with_scratch(&mut self.work, &mut self.scratch);
        let hz = rate as f32 / WINDOW as f32;
        // Un seno a tope da 1 (la ventana de Hann se queda con la mitad).
        let scale = 4.0 / WINDOW as f32;
        let magnitude = |bin: usize| self.work[bin.min(WINDOW / 2 - 1)].norm() * scale;
        let edge = |i: f32| LOWEST_HZ * (HIGHEST_HZ / LOWEST_HZ).powf(i / BANDS as f32) / hz;
        for (i, level) in self.levels.iter_mut().enumerate() {
            let (from, to) = (edge(i as f32), edge(i as f32 + 1.0));
            // En los graves hay varias bandas por punto de la FFT: se interpola.
            let peak = if to - from < 1.0 {
                let mid = (from + to) / 2.0;
                let at = mid as usize;
                magnitude(at) + (magnitude(at + 1) - magnitude(at)) * mid.fract()
            } else {
                (from.round() as usize..=to as usize).map(magnitude).fold(0.0, f32::max)
            };
            let octaves = (from * hz / 1000.0).log2();
            let db = 20.0 * peak.max(1e-9).log10() + octaves * TILT_DB;
            let target = ((db - TOP_DB) / RANGE_DB + 1.0).clamp(0.0, 1.0);
            let time = if target > *level { RISE_SECS } else { FALL_SECS };
            *level += (target - *level) * (1.0 - (-secs / time).exp());
            // En silencio acaba en cero justo: la imagen deja de cambiar.
            if target == 0.0 && *level < 0.004 {
                *level = 0.0;
            }
        }
        self.levels
    }
}

/// Lo que mide la barra `ix` de `count`: lo más alto de sus bandas.
pub fn bar(levels: &Levels, ix: usize, count: usize) -> f32 {
    let from = ix * BANDS / count;
    let to = ((ix + 1) * BANDS / count).max(from + 1).min(BANDS);
    levels[from..to].iter().copied().fold(0.0, f32::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f32) -> Vec<f32> {
        (0..WINDOW).map(|i| 0.5 * (std::f32::consts::TAU * hz * i as f32 / 48_000.0).sin()).collect()
    }

    fn tallest(levels: &Levels) -> usize {
        (0..BANDS).max_by(|a, b| levels[*a].total_cmp(&levels[*b])).unwrap()
    }

    #[test]
    fn each_tone_lifts_its_own_bars_and_silence_drops_them_to_zero() {
        let mut spectrum = Spectrum::new();
        let mut last = 0;
        for hz in [60.0, 250.0, 1000.0, 4000.0, 12_000.0] {
            let mut levels = [0.0; BANDS];
            for _ in 0..60 {
                levels = spectrum.update(&tone(hz), 48_000, 1.0 / 60.0);
            }
            let at = tallest(&levels);
            let expected = ((hz / LOWEST_HZ).ln() / (HIGHEST_HZ / LOWEST_HZ).ln() * BANDS as f32) as usize;
            assert!(at.abs_diff(expected) <= 2, "{hz} Hz en la barra {at}, no en la {expected}");
            assert!(at >= last && levels[at] > 0.8, "{hz} Hz: {}", levels[at]);
            last = at;
        }
        let silence = vec![0.0; WINDOW];
        let mut levels = [1.0; BANDS];
        for _ in 0..90 {
            levels = spectrum.update(&silence, 48_000, 1.0 / 60.0);
        }
        assert_eq!(levels, [0.0; BANDS]);
    }

    #[test]
    fn bars_cover_every_band_at_any_count() {
        let mut levels = [0.0; BANDS];
        levels[BANDS - 1] = 1.0;
        for count in [8, 24, 64, 96] {
            assert_eq!(bar(&levels, count - 1, count), 1.0);
            assert_eq!(bar(&levels, 0, count), 0.0);
        }
    }
}
