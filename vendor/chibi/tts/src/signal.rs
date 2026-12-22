//! The source-filter head's signal processing: the pulse train, the per-frame filters (STFT, response
//! from a cepstrum, inverse STFT), the edge gain and the noise.
use std::f64::consts::PI;

use chibi_core::fastmath::exp;

use crate::fastmath::{ln, sin_cos};
use crate::fft::Fft;

const PHASE_STEPS: i64 = 1 << 24;

/// `source` filtered frame by frame: frame f (centred on sample f * hop) is multiplied in the STFT by
/// exp(FFT(cepstrum)), with `cepstrum(f, buffer)` filling the coefficients and `phase(f, k)` an extra
/// rotation per bin; then overlap-added with the window and normalized by its squared sum.
///
/// The frames go in pairs, each signal of one frame in the real part and of the other in the imaginary part of one FFT:
/// the windowed sources, the cepstra, and the filtered spectra transformed back, which are both real. So a pair takes
/// three transforms where a frame took three.
pub fn filter(source: &[f32], fft: &Fft, hop: usize, frames: usize, mut cepstrum: impl FnMut(usize, &mut [f32]),
              phase: Option<&dyn Fn(usize, usize) -> f32>) -> Vec<f32> {
    let size = fft.size;
    let half = size / 2;
    let (mut re, mut im, mut cr, mut ci) = (vec![0f32; size], vec![0f32; size], vec![0f32; size], vec![0f32; size]);
    let mut sum = vec![0f32; frames.next_multiple_of(2) * hop + size];
    let sample = |f: usize, n: usize| {
        let at = (f * hop + n) as isize - half as isize;
        if at >= 0 && (at as usize) < source.len() { source[at as usize] * fft.window[n] } else { 0.0 }
    };
    for f in (0..frames).step_by(2) {
        let pair = f + 1 < frames;
        for n in 0..size {
            re[n] = sample(f, n);
            im[n] = if pair { sample(f + 1, n) } else { 0.0 };
        }
        fft.run(&mut re, &mut im);
        cr.fill(0.0);
        ci.fill(0.0);
        cepstrum(f, &mut cr);
        if pair {
            cepstrum(f + 1, &mut ci);
        }
        fft.run(&mut cr, &mut ci);
        for k in 0..=half {
            let m = (size - k) % size;
            // Bin k of the two frames' spectra, from bins k and size - k of the transform of both.
            let spectra = [((re[k] + re[m]) * 0.5, (im[k] - im[m]) * 0.5), ((im[k] + im[m]) * 0.5, (re[m] - re[k]) * 0.5)];
            let cepstra = [((cr[k] + cr[m]) * 0.5, (ci[k] - ci[m]) * 0.5), ((ci[k] + ci[m]) * 0.5, (cr[m] - cr[k]) * 0.5)];
            let mut out = [(0f32, 0f32); 2];
            for j in 0..2 {
                let (gain, angle) = cepstra[j];
                let angle = angle + phase.filter(|_| j == 0 || pair).map_or(0.0, |p| p(f + j, k));
                let gain = exp(gain.clamp(-14.0, 6.0));
                let (s, c) = sin_cos(angle);
                let (c, s) = (gain * c, gain * s);
                let (a, b) = spectra[j];
                // Bins 0 and size / 2 count only with their real part, as the transform back keeps only real output.
                out[j] = if k == 0 || k == half { (a * c - b * s, 0.0) } else { (a * c - b * s, a * s + b * c) };
            }
            // The conjugate of out[0] + i out[1], and of its mirror at size - k, so that the forward transform gives the
            // inverse one's conjugate.
            let [(p, q), (r, s)] = out;
            re[k] = p - s;
            im[k] = -q - r;
            if m != k {
                re[m] = p + s;
                im[m] = q - r;
            }
        }
        fft.run(&mut re, &mut im);
        let scale = 1.0 / size as f32;
        for n in 0..size {
            sum[f * hop + n] += re[n] * scale * fft.window[n];
            sum[(f + 1) * hop + n] -= im[n] * scale * fft.window[n];
        }
    }
    let mut weight = vec![0f32; frames * hop + size];
    for f in 0..frames {
        for n in 0..size {
            weight[f * hop + n] += fft.window[n] * fft.window[n];
        }
    }
    (0..source.len()).map(|n| sum[n + half] / weight[n + half]).collect()
}

/// model.pulse_train: a band-limited pulse train with unit power, the frequency interpolated between
/// frames in the log domain, the phase carried across frames in 24-bit fractions of a cycle.
pub fn pulse_train(f0: &[f32], sample_rate: f32, hop: usize, limit: f32) -> Vec<f32> {
    let frames = f0.len();
    let knots: Vec<f32> = (0..=frames).map(|i| f0[i.min(frames - 1)].max(1.0).ln()).collect();
    let two_pi = (2.0 * PI) as f32;
    let top = limit * sample_rate;
    let mut out = vec![0f32; frames * hop];
    let (mut frequency, mut within) = (vec![0f32; hop], vec![0f32; hop]);
    let mut carried: i64 = 0;
    for t in 0..frames {
        let start = carried.rem_euclid(PHASE_STEPS) as f32 / PHASE_STEPS as f32;
        for (j, f) in frequency.iter_mut().enumerate() {
            let ramp = j as f32 / hop as f32;
            *f = exp(knots[t] * (1.0 - ramp) + knots[t + 1] * ramp);
        }
        // The cycles within the frame are added in f64 and each sum rounded to f32, as PyTorch's cumsum does on the CPU.
        // Added in f32, a steady F0 put each frame's end 20 to 84 of 2^24 steps off PyTorch's, the same way every frame,
        // and the audio of a monotone fell from 56 to 35 dB SNR between its first and last quarter (2026-11-24).
        let mut sum = 0f64;
        for (w, f) in within.iter_mut().zip(&frequency) {
            sum += f64::from(f / sample_rate);
            *w = sum as f32;
        }
        // Apart from the sum, so that this loop becomes SIMD.
        for ((o, &w), &f) in out[t * hop..(t + 1) * hop].iter_mut().zip(&within).zip(&frequency) {
            let cycles = w + start;
            let theta = two_pi * (cycles - cycles.floor());
            let harmonics = (top / f).max(1.0);
            let whole = harmonics.floor();
            let below = 2.0 * sin_cos(theta / 2.0).0;
            let peak = sin_cos((whole + 0.5) * theta).0 / below - 0.5;
            let core = if below.abs() < 1e-6 { whole } else { peak };
            *o = (core + (harmonics - whole) * sin_cos((whole + 1.0) * theta).1) * (2.0 / harmonics).sqrt();
        }
        let within = within[hop - 1];
        carried += ((within - within.floor()) * PHASE_STEPS as f32).round_ties_even() as i64;
    }
    out
}

/// model.edge_gain for one utterance: silence in the first quarter of the leading edge token's frames
/// and a raised-cosine rise in its second, the mirror image at the end.
pub fn edge_gain(audio: &mut [f32], lead: usize, trail: usize, hop: usize) {
    let quarter_lead = (lead * hop) as f32 / 4.0;
    let quarter_trail = (trail * hop) as f32 / 4.0;
    let end = audio.len() as f32;
    let rise = |x: f32| 0.5 - 0.5 * (std::f32::consts::PI * x.clamp(0.0, 1.0)).cos();
    for (n, v) in audio.iter_mut().enumerate() {
        let position = n as f32;
        let up = if quarter_lead > 0.0 { (position - quarter_lead) / quarter_lead.max(1.0) } else { 1.0 };
        let down = if quarter_trail > 0.0 { (end - quarter_trail - position) / quarter_trail.max(1.0) } else { end - position };
        // rise(1) is exactly 1 in float32, so the samples away from both edges stay as they are.
        if up >= 1.0 && down >= 1.0 {
            continue;
        }
        *v *= rise(up) * rise(down);
    }
}

/// Standard normal noise from a small counter-based generator (not PyTorch's): value 2k and 2k + 1 from Box and Muller's
/// transform of uniform values 2k and 2k + 1, in float32.
pub fn gaussian(count: usize, seed: u32) -> Vec<f32> {
    // Uniform value k, in [0, 1) with 24 bits, so that 1 - u is never 0.
    let uniform = |k: u32| {
        let state = seed.wrapping_add(0x9E37_79B9).wrapping_add(0x6D2B_79F5u32.wrapping_mul(k + 1));
        let mut z = (state ^ (state >> 15)).wrapping_mul(state | 1);
        z ^= z.wrapping_add((z ^ (z >> 7)).wrapping_mul(z | 61));
        ((z ^ (z >> 14)) >> 8) as f32 * (1.0 / 16_777_216.0)
    };
    let two_pi = (2.0 * PI) as f32;
    let mut out = vec![0f32; count.next_multiple_of(2)];
    for (k, pair) in out.chunks_exact_mut(2).enumerate() {
        let radius = (-2.0 * ln(1.0 - uniform(2 * k as u32))).sqrt();
        let (sin, cos) = sin_cos(two_pi * uniform(2 * k as u32 + 1));
        pair[0] = radius * cos;
        pair[1] = radius * sin;
    }
    out.truncate(count);
    out
}

/// model.phase_field: white noise [steps + 2 * smooth, bins] smoothed over time with a unit-norm Hann
/// kernel, scaled by `depth` and ramped in from `start` to `full` Hz; returns [steps, bins].
#[allow(clippy::too_many_arguments)]
pub fn phase_field(white: &[f32], bins: usize, smooth: usize, depth: f32, start: f32, full: f32, sample_rate: f32, fft_size: usize) -> Vec<f32> {
    let width = 2 * smooth + 1;
    let kernel: Vec<f64> = (1..=width).map(|n| 0.5 - 0.5 * (2.0 * PI * n as f64 / (width + 2) as f64).cos()).collect();
    let norm = kernel.iter().map(|k| k * k).sum::<f64>().sqrt();
    let kernel: Vec<f32> = kernel.iter().map(|k| (k / norm) as f32).collect();
    let steps = white.len() / bins - (width - 1);
    let ramp: Vec<f32> = (0..bins).map(|k| ((k as f32 * (sample_rate / fft_size as f32) - start) / (full - start)).clamp(0.0, 1.0)).collect();
    let mut out = vec![0f32; steps * bins];
    for s in 0..steps {
        for (j, weight) in kernel.iter().enumerate() {
            for k in 0..bins {
                out[s * bins + k] += weight * white[(s + j) * bins + k];
            }
        }
        for k in 0..bins {
            out[s * bins + k] *= depth * ramp[k];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_has_zero_mean_and_unit_variance() {
        let noise = gaussian(1_000_001, 7);
        assert_eq!(noise.len(), 1_000_001);
        let n = noise.len() as f64;
        let mean = noise.iter().map(|&v| v as f64).sum::<f64>() / n;
        let variance = noise.iter().map(|&v| (v as f64 - mean).powi(2)).sum::<f64>() / n;
        let tails = noise.iter().filter(|v| v.abs() > 3.0).count() as f64 / n;
        assert!(mean.abs() < 0.005 && (variance - 1.0).abs() < 0.01, "mean {mean}, variance {variance}");
        // P(|z| > 3) of a standard normal is 0.0027.
        assert!((tails - 0.0027).abs() < 0.0005, "{tails} beyond 3");
    }
}
