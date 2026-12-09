// Copyright (C) 2026 battlemountain2
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio
//
// Fast Fourier Transform (radix-2 Cooley-Tukey), copied from Mango Wavetable
// (plugins/lemon-wavetable/src/fft.rs) for the additive wavetable build and the
// vocal analysis. Only fft/ifft are used here.

use std::f32::consts::PI;

/// In-place radix-2 Cooley-Tukey FFT. `real` and `imag` must have equal lengths that are powers of 2.
pub fn fft(real: &mut [f32], imag: &mut [f32]) {
    transform(real, imag, false);
}

/// In-place radix-2 Cooley-Tukey Inverse FFT with 1/N scaling.
pub fn ifft(real: &mut [f32], imag: &mut [f32]) {
    transform(real, imag, true);
    let scale = 1.0 / real.len() as f32;
    for (r, i) in real.iter_mut().zip(imag.iter_mut()) {
        *r *= scale;
        *i *= scale;
    }
}

fn transform(real: &mut [f32], imag: &mut [f32], inverse: bool) {
    let n = real.len();
    assert!(n.is_power_of_two() && n == imag.len(), "length must be a power of two");

    // Bit-reversal permutation
    let mut j = 0;
    for i in 0..n {
        if i < j {
            real.swap(i, j);
            imag.swap(i, j);
        }
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
    }

    // Cooley-Tukey butterfly stages
    let sign = if inverse { 1.0 } else { -1.0 };
    let mut len = 2;
    while len <= n {
        let half = len / 2;
        let angle = sign * 2.0 * PI / len as f32;
        let w_step_r = angle.cos();
        let w_step_i = angle.sin();

        let mut i = 0;
        while i < n {
            let mut w_r = 1.0;
            let mut w_i = 0.0;
            for k in 0..half {
                let u_r = real[i + k];
                let u_i = imag[i + k];

                let v_r = real[i + k + half] * w_r - imag[i + k + half] * w_i;
                let v_i = real[i + k + half] * w_i + imag[i + k + half] * w_r;

                real[i + k] = u_r + v_r;
                imag[i + k] = u_i + v_i;
                real[i + k + half] = u_r - v_r;
                imag[i + k + half] = u_i - v_i;

                let next_w_r = w_r * w_step_r - w_i * w_step_i;
                let next_w_i = w_r * w_step_i + w_i * w_step_r;
                w_r = next_w_r;
                w_i = next_w_i;
            }
            i += len;
        }
        len <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_of_a_sine_finds_its_bin() {
        let n = 2048;
        let mut re = vec![0.0f32; n];
        let mut im = vec![0.0f32; n];
        for i in 0..n {
            re[i] = (2.0 * PI * 5.0 * i as f32 / n as f32).sin();
        }
        fft(&mut re, &mut im);
        let mag = |k: usize| (re[k] * re[k] + im[k] * im[k]).sqrt();
        assert!(mag(5) > 1000.0, "bin 5 magnitude {}", mag(5));
        assert!(mag(6) < 1.0, "bin 6 magnitude {}", mag(6));
    }

    #[test]
    fn ifft_round_trips() {
        let n = 2048;
        let mut re: Vec<f32> = (0..n).map(|i| (i as f32 * 0.37).sin()).collect();
        let mut im = vec![0.0f32; n];
        let orig = re.clone();
        fft(&mut re, &mut im);
        ifft(&mut re, &mut im);
        for (a, b) in orig.iter().zip(re.iter()) {
            assert!((a - b).abs() < 1e-4, "{a} vs {b}");
        }
    }
}
