//! A sound as short overlapping spectra and back.

use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

pub(super) struct Stft {
    hop: usize,
    window: Vec<f32>,
    to_spectrum: Arc<dyn RealToComplex<f32>>,
    to_sound: Arc<dyn ComplexToReal<f32>>,
}

impl Stft {
    /// Spectra as long as `window` (a whole number of hops), one every `hop` samples.
    pub(super) fn new(hop: usize, window: Vec<f32>) -> Self {
        let mut planner = RealFftPlanner::new();
        Self {
            hop,
            to_spectrum: planner.plan_fft_forward(window.len()),
            to_sound: planner.plan_fft_inverse(window.len()),
            window,
        }
    }

    pub(super) fn bins(&self) -> usize {
        self.window.len() / 2 + 1
    }

    /// The spectra one after another, `bins` values each. The first is centered on the first
    /// sample; outside the sound is silence.
    pub(super) fn forward(&self, samples: &[f32]) -> Vec<Complex32> {
        let (size, bins) = (self.window.len(), self.bins());
        let frames = samples.len().div_ceil(self.hop) + 1;
        let mut padded = vec![0.0; (frames - 1) * self.hop + size];
        padded[size / 2..size / 2 + samples.len()].copy_from_slice(samples);
        let mut spectra = vec![Complex32::default(); frames * bins];
        let mut piece = vec![0.0; size];
        for (frame, spectrum) in spectra.chunks_exact_mut(bins).enumerate() {
            let sound = &padded[frame * self.hop..][..size];
            for ((out, s), w) in piece.iter_mut().zip(sound).zip(&self.window) {
                *out = s * w;
            }
            (self.to_spectrum.process(&mut piece, spectrum)).expect("sizes from one plan");
        }
        spectra
    }

    /// The first `length` samples of the sound these spectra are of.
    pub(super) fn inverse(&self, mut spectra: Vec<Complex32>, length: usize) -> Vec<f32> {
        let (size, bins) = (self.window.len(), self.bins());
        let frames = spectra.len() / bins;
        let mut sound = vec![0.0_f32; (frames - 1) * self.hop + size];
        let mut weight = sound.clone();
        let mut piece = vec![0.0; size];
        for (frame, spectrum) in spectra.chunks_exact_mut(bins).enumerate() {
            // The lowest and highest pitch of a real sound have no phase.
            spectrum[0].im = 0.0;
            spectrum[bins - 1].im = 0.0;
            (self.to_sound.process(spectrum, &mut piece)).expect("sizes from one plan");
            let at = frame * self.hop;
            for (i, w) in self.window.iter().enumerate() {
                sound[at + i] += piece[i] * w / size as f32;
                weight[at + i] += w * w;
            }
        }
        (sound.iter().zip(&weight).skip(size / 2).take(length))
            .map(|(s, w)| if *w > 1e-8 { s / w } else { 0.0 })
            .collect()
    }
}
