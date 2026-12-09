// Copyright (C) 2026 apikun
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! The vocal sample as a time-frequency image (Harmor's IMG tab, in spirit): a
//! vocal is analysed into log-spaced spectral bands per frame, and a note reads
//! the image at its own harmonic frequencies — the pitch comes from the
//! keyboard, the tone colour from the sample. No pitch tracking is needed: the
//! image is the spectrogram itself, smoothed across bands.

/// Spectral bands of the image (log-spaced, 50 Hz .. 12 kHz).
pub const N_BANDS: usize = 96;
/// STFT window and hop, in samples at 44.1 kHz.
pub const WIN: usize = 2048;
pub const HOP: usize = 512;
/// Analysis stops here: longer samples keep their first two minutes.
pub const MAX_SECONDS: f64 = 120.0;
/// The analysis sample rate.
pub const RATE: u32 = 44100;

/// One analysed vocal sample: the image, its timing and its overall level.
#[derive(Clone, Debug)]
pub struct VocalImage {
    /// Per frame (hop `HOP`), one magnitude per band (0..1, global peak = 1).
    pub frames: Vec<[f32; N_BANDS]>,
    /// Seconds per frame.
    pub hop_seconds: f64,
    /// Seconds of audio analysed.
    pub duration: f64,
}

/// Band edges (N_BANDS + 1), log-spaced.
fn edges() -> [f32; N_BANDS + 1] {
    let mut e = [0.0f32; N_BANDS + 1];
    let lo = 50.0f32;
    let hi = 12000.0f32;
    for i in 0..=N_BANDS {
        e[i] = lo * (hi / lo).powf(i as f32 / N_BANDS as f32);
    }
    e
}

/// Band centres, for lookup.
fn centres() -> [f32; N_BANDS] {
    let e = edges();
    let mut c = [0.0f32; N_BANDS];
    for i in 0..N_BANDS {
        c[i] = (e[i] * e[i + 1]).sqrt();
    }
    c
}

/// Linear resample of `x` from `rate` to 44.1 kHz (analysis only).
fn resample_44k(x: &[f32], rate: u32) -> Vec<f32> {
    if rate == RATE || x.is_empty() {
        return x.to_vec();
    }
    let ratio = f64::from(rate) / f64::from(RATE);
    let n = ((x.len() as f64 / ratio) as usize).max(1);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let pos = i as f64 * ratio;
        let j = pos as usize;
        let f = (pos - j as f64) as f32;
        let a = x.get(j).copied().unwrap_or(0.0);
        let b = x.get(j + 1).copied().unwrap_or(0.0);
        out.push(a + (b - a) * f);
    }
    out
}

/// Analyse mono audio into a vocal image; `None` when there is nothing to analyse
/// (too short or silent).
pub fn analyze(mono: &[f32], rate: u32) -> Option<VocalImage> {
    let x = resample_44k(mono, rate);
    let max_len = (MAX_SECONDS * f64::from(RATE)) as usize;
    let x = &x[..x.len().min(max_len)];
    if x.len() < WIN {
        return None;
    }
    let edges = edges();
    let bin_hz = f64::from(RATE) / WIN as f64;
    // Hann window.
    let mut win = [0.0f32; WIN];
    for (i, w) in win.iter_mut().enumerate() {
        *w = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / WIN as f32).cos();
    }
    let mut frames: Vec<[f32; N_BANDS]> = Vec::new();
    let mut global_max = 0.0f32;
    let mut start = 0;
    while start + WIN <= x.len() {
        let mut re = [0.0f32; WIN];
        let mut im = [0.0f32; WIN];
        for i in 0..WIN {
            re[i] = x[start + i] * win[i];
        }
        crate::fft::fft(&mut re, &mut im);
        // Magnitude per bin (0..=WIN/2), square-rooted for a perceptual scale.
        let mut band = [0.0f32; N_BANDS];
        for b in 0..N_BANDS {
            let lo = (edges[b] as f64 / bin_hz).floor() as usize;
            let hi = (edges[b + 1] as f64 / bin_hz).ceil() as usize;
            let mut m = 0.0f32;
            for k in lo.max(1)..hi.min(WIN / 2 + 1) {
                let v = (re[k] * re[k] + im[k] * im[k]).sqrt();
                if v > m {
                    m = v;
                }
            }
            band[b] = m.sqrt();
        }
        // Smooth across bands (3-tap), so neighbouring harmonics do not jump.
        let mut sm = [0.0f32; N_BANDS];
        for b in 0..N_BANDS {
            let a = band[b.saturating_sub(1)];
            let c = band[(b + 1).min(N_BANDS - 1)];
            sm[b] = 0.25 * a + 0.5 * band[b] + 0.25 * c;
        }
        for v in sm {
            if v > global_max {
                global_max = v;
            }
        }
        frames.push(sm);
        start += HOP;
    }
    if frames.is_empty() || global_max <= 0.0 {
        return None;
    }
    let g = global_max;
    for f in frames.iter_mut() {
        for v in f.iter_mut() {
            *v /= g;
        }
    }
    Some(VocalImage { duration: x.len() as f64 / f64::from(RATE), hop_seconds: HOP as f64 / f64::from(RATE), frames })
}

/// The image's magnitude at `time` seconds and `freq` Hz (bilinear over frame and
/// band, 0 outside the image).
pub fn mag_at(img: &VocalImage, time: f64, freq: f32) -> f32 {
    if img.frames.is_empty() || freq <= 0.0 || time < 0.0 || time > img.duration {
        return 0.0;
    }
    let centres = centres();
    // Frame position (linear).
    let fp = (time / img.hop_seconds).clamp(0.0, (img.frames.len() - 1) as f64);
    let f0 = fp as usize;
    let f1 = (f0 + 1).min(img.frames.len() - 1);
    let ff = (fp - f0 as f64) as f32;
    // Band position (log frequency).
    let logf = freq.ln();
    let mut b = 0;
    while b + 1 < N_BANDS && logf > centres[b + 1].ln() {
        b += 1;
    }
    let b0 = b;
    let b1 = (b0 + 1).min(N_BANDS - 1);
    let l0 = centres[b0].ln();
    let l1 = centres[b1].ln();
    let bf = if l1 > l0 { ((logf - l0) / (l1 - l0)).clamp(0.0, 1.0) } else { 0.0 };
    let a00 = img.frames[f0][b0];
    let a01 = img.frames[f0][b1];
    let a10 = img.frames[f1][b0];
    let a11 = img.frames[f1][b1];
    let a0 = a00 + (a01 - a00) * bf;
    let a1 = a10 + (a11 - a10) * bf;
    a0 + (a1 - a0) * ff
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A synthetic "vocal": a harmonic tone whose fundamental glides (like a
    /// singer), with a formant bump around 800 Hz.
    fn synth_vocal() -> Vec<f32> {
        let rate = 44100.0;
        let mut x = Vec::with_capacity(44100 * 2);
        let mut phase = 0.0f64;
        for n in 0..44100 * 2 {
            let t = n as f64 / rate;
            let f0 = 180.0 + 40.0 * (2.0 * std::f64::consts::PI * 2.0 * t).sin();
            phase += 2.0 * std::f64::consts::PI * f0 / rate;
            // Harmonics with a formant: partials near 800 Hz are louder.
            let mut s = 0.0;
            for k in 1..=12 {
                let f = k as f64 * f0;
                let formant = (-((f - 800.0) / 400.0).powi(2)).exp();
                let m = (1.0 / k as f64) * (0.3 + 0.7 * formant);
                s += m * (phase * k as f64).sin();
            }
            x.push((s * 0.3) as f32);
        }
        x
    }

    #[test]
    fn analysis_finds_the_vocal_image() {
        let img = analyze(&synth_vocal(), 44100).expect("analysed");
        assert!(img.frames.len() > 100, "frames {}", img.frames.len());
        assert!((img.duration - 2.0).abs() < 0.05, "duration {}", img.duration);
        // The formant band (~800 Hz) holds more energy than the top band.
        let mid: f32 = img.frames.iter().map(|f| f[48]).sum::<f32>() / img.frames.len() as f32;
        let top: f32 = img.frames.iter().map(|f| f[90]).sum::<f32>() / img.frames.len() as f32;
        assert!(mid > top * 3.0, "formant band {mid} vs top {top}");
        // Lookup is 0 outside the image and positive inside it.
        assert_eq!(mag_at(&img, 99.0, 440.0), 0.0);
        assert!(mag_at(&img, 1.0, 800.0) > 0.1, "mag {}", mag_at(&img, 1.0, 800.0));
    }

    #[test]
    fn silence_and_short_audio_analyse_to_nothing() {
        assert!(analyze(&vec![0.0f32; 44100], 44100).is_none());
        assert!(analyze(&vec![0.5f32; 100], 44100).is_none());
        assert!(analyze(&[], 44100).is_none());
    }
}
