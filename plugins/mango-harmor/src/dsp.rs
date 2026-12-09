// Copyright (C) 2026 apikun
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! Mango Harmor sound: an additive voice rendered from a single-cycle wavetable
//! built from harmonic magnitudes — Harmor's resynthesis core, in miniature.
//!
//! Two sources feed the partials: the Timbre profile (synth mode) and the vocal
//! image (vocal mode: the sample's spectrogram, read at the note's harmonic
//! frequencies). The table is rebuilt when the partials change (a new vocal
//! frame, a moved knob) or the note's pitch drifts far, and is band-limited to
//! the note's Nyquist, so a voice costs one table lookup per sample, not one
//! sine per partial. The sections (Prism, Harmonizer, Pluck, Phaser, filter,
//! EQ, unison, vibrato) work on that table or on the summed output.

use std::f64::consts::PI;
use std::sync::Arc;

use os_engine::envelope;
use os_model::Envelope as ModelEnvelope;

use crate::analyze::{mag_at, VocalImage};

/// Harmonics per part.
pub const PARTIALS: usize = 64;
/// Wavetable length (one cycle).
pub const TABLE: usize = 2048;
/// Modulation is updated every this many samples.
pub const CTL: usize = 32;
pub const MAX_VOICES: usize = 32;
/// Note-off fade without a volume envelope (raised cosine).
pub const FADE_SECONDS: f64 = 0.010;
/// Key 60 sounds C6.
pub const KEY60_HZ: f64 = 523.251_130_601_197_2;

/// Per-block settings, resolved from the preset patch plus the offsets.
#[derive(Clone, Debug)]
pub struct Block {
    pub shape: i32,
    pub tilt: f64, // -100..100
    pub part_mix: f64, // 0..100 (0 = part A, 100 = part B)
    pub prism: f64, // -100..100
    pub harm_mix: f64, // 0..1
    pub harm_interval: f64, // semitones
    pub pluck: f64, // 0..1
    pub ph_rate: f64,
    pub ph_depth: f64, // 0..1
    pub ph_mix: f64, // 0..1
    pub filter_type: i32, // 0 off, 1 LP, 2 HP
    pub cutoff: f64, // 0..100
    pub resonance: f64, // 0..100
    pub eq_low: f64, // -100..100
    pub eq_high: f64, // -100..100
    pub env: envelope::Params,
    pub unison: usize, // 1..4
    pub unison_detune: f64, // cents total spread
    pub vib_rate: f64, // Hz
    pub vib_depth: f64, // cents
    pub volume: f64, // 0..1
    pub vocal_mode: bool,
    pub vocal_loop: bool,
    pub bend: f64, // cents
}

/// What the wavetable is built from (synth partials or a vocal frame).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimbreKey {
    pub shape: i32,
    pub tilt: i32,
    pub part_mix: i32,
    pub prism: i32,
    /// Vocal frame the table is from (-1 = synth mode).
    pub frame: i64,
}

/// Percent (0..100) to a filter cutoff in Hz.
pub fn cutoff_hz(pct: f64) -> f64 {
    40.0 * 2f64.powf(pct.clamp(0.0, 100.0) / 100.0 * 9.0)
}

/// Percent (0..100) to an envelope knob (0..65536 in the FL law: 0 s .. ~1.5 s).
fn pct_to_knob(pct: f64) -> i32 {
    (100.0 + (pct.clamp(0.0, 100.0) / 100.0).powf(1.5) * 30000.0) as i32
}

/// The volume envelope of the block's percents.
pub fn volume_env(attack: f64, decay: f64, sustain: f64, release: f64) -> envelope::Params {
    let e = ModelEnvelope {
        enabled: true,
        delay: 0,
        attack: pct_to_knob(attack),
        hold: 0,
        decay: pct_to_knob(decay),
        sustain: (sustain.clamp(0.0, 100.0) * 1.28) as i32,
        release: pct_to_knob(release),
        amount: 0,
        attack_tension: 0,
        decay_tension: 0,
        release_tension: 0,
        flags: 0,
        lfo_delay: 0,
        lfo_attack: 0,
        lfo_amount: 0,
        lfo_speed: 0,
        lfo_shape: 0,
    };
    envelope::Params::new(&e).expect("enabled")
}

/// The Timbre profile's magnitudes: shape `shape`, tilt `tilt` (-100..100),
/// prism shift `prism` (-100..100, octaves of harmonic-index shift), part B
/// mixed in at `part_mix` (0..100). Signed magnitudes (triangle alternates).
pub fn profile(shape: i32, tilt: f64, prism: f64, part_mix: f64) -> [f32; PARTIALS] {
    let mut a = [0.0f32; PARTIALS];
    let mut b = [0.0f32; PARTIALS];
    for k in 1..=PARTIALS {
        let kf = k as f32;
        let base = match shape {
            0 => {
                if k == 1 {
                    1.0
                } else {
                    0.0
                }
            }
            1 => {
                if k % 2 == 1 {
                    let s = if (k / 2) % 2 == 0 { 1.0 } else { -1.0 };
                    s / (kf * kf)
                } else {
                    0.0
                }
            }
            2 => {
                if k % 2 == 1 {
                    1.0 / kf
                } else {
                    0.0
                }
            }
            3 => 1.0 / kf,
            4 => 1.0 / kf.powf(1.5),
            _ => {
                // Noise: deterministic pseudo-random magnitudes (the voice re-rolls per note).
                let mut x = (k as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
                x ^= x >> 29;
                x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
                x ^= x >> 32;
                ((x >> 11) as f64 / (1u64 << 52) as f64 * 2.0 - 1.0) as f32 / kf.sqrt()
            }
        };
        // Tilt: brighter (+) lifts the highs, darker (-) the lows.
        let tilted = base * kf.powf(tilt as f32 / 50.0);
        a[k - 1] = tilted;
        // Part B: the same profile read a prism shift up the harmonic series.
        let shift = 2f32.powf(prism as f32 / 100.0);
        let at = kf / shift;
        b[k - 1] = sample_profile(shape, tilt, at);
    }
    let m = (part_mix.clamp(0.0, 100.0) / 100.0) as f32;
    let mut out = [0.0f32; PARTIALS];
    for k in 0..PARTIALS {
        out[k] = a[k] * (1.0 - m) + b[k] * m;
    }
    out
}

/// The Timbre profile (without the part-B shift) at fractional harmonic `at`.
fn sample_profile(shape: i32, tilt: f64, at: f32) -> f32 {
    if at < 1.0 {
        return 0.0;
    }
    let k0 = (at as usize).min(PARTIALS);
    let k1 = (k0 + 1).min(PARTIALS);
    let f = at - k0 as f32;
    let mag = |k: usize| -> f32 {
        let kf = k as f32;
        let base = match shape {
            0 => {
                if k == 1 {
                    1.0
                } else {
                    0.0
                }
            }
            1 => {
                if k % 2 == 1 {
                    let s = if (k / 2) % 2 == 0 { 1.0 } else { -1.0 };
                    s / (kf * kf)
                } else {
                    0.0
                }
            }
            2 => {
                if k % 2 == 1 {
                    1.0 / kf
                } else {
                    0.0
                }
            }
            3 => 1.0 / kf,
            4 => 1.0 / kf.powf(1.5),
            _ => 0.0,
        };
        base * kf.powf(tilt as f32 / 50.0)
    };
    mag(k0) * (1.0 - f) + mag(k1) * f
}

/// The vocal image's partials at `time` for a note of `freq` Hz: the image read
/// at the note's harmonic frequencies.
pub fn vocal_partials(img: &VocalImage, time: f64, freq: f64) -> [f32; PARTIALS] {
    let mut out = [0.0f32; PARTIALS];
    for k in 1..=PARTIALS {
        out[k - 1] = mag_at(img, time, (k as f64 * freq) as f32);
    }
    out
}

/// A single-cycle table from partial magnitudes, band-limited to `freq`'s
/// Nyquist and peak-normalised to 0.9.
pub fn build_table(mags: &[f32; PARTIALS], freq: f64, rate: f64) -> [f32; TABLE] {
    let mut re = [0.0f32; TABLE];
    let mut im = [0.0f32; TABLE];
    let nyq = rate * 0.5 * 0.98;
    for k in 1..=PARTIALS {
        if k as f64 * freq >= nyq {
            break;
        }
        // Sine-phase partials: +k bin gets -i*m/2, -k bin +i*m/2.
        let m = mags[k - 1] / 2.0;
        re[k] = 0.0;
        im[k] = -m;
        re[TABLE - k] = 0.0;
        im[TABLE - k] = m;
    }
    crate::fft::ifft(&mut re, &mut im);
    let peak = re.iter().fold(0.0f32, |a, &x| a.max(x.abs()));
    let g = if peak > 1e-6 { 0.9 / peak } else { 0.0 };
    let mut out = [0.0f32; TABLE];
    for (i, o) in re.iter().zip(out.iter_mut()) {
        *o = *i * g;
    }
    out
}

/// A biquad (RBJ cookbook) for the voice filter and the output EQ.
#[derive(Clone, Copy, Debug, Default)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Biquad {
    fn set(&mut self, b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) {
        self.b0 = (b0 / a0) as f32;
        self.b1 = (b1 / a0) as f32;
        self.b2 = (b2 / a0) as f32;
        self.a1 = (a1 / a0) as f32;
        self.a2 = (a2 / a0) as f32;
    }

    pub fn lowpass(&mut self, freq: f64, q: f64, rate: f64) {
        let w = 2.0 * PI * (freq / rate).clamp(0.0001, 0.49);
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q.max(0.1));
        self.set(
            (1.0 - cos) / 2.0,
            1.0 - cos,
            (1.0 - cos) / 2.0,
            1.0 + alpha,
            -2.0 * cos,
            1.0 - alpha,
        );
    }

    pub fn highpass(&mut self, freq: f64, q: f64, rate: f64) {
        let w = 2.0 * PI * (freq / rate).clamp(0.0001, 0.49);
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q.max(0.1));
        self.set(
            (1.0 + cos) / 2.0,
            -(1.0 + cos),
            (1.0 + cos) / 2.0,
            1.0 + alpha,
            -2.0 * cos,
            1.0 - alpha,
        );
    }

    pub fn low_shelf(&mut self, freq: f64, gain_db: f64, rate: f64) {
        let a = 10f64.powf(gain_db / 40.0);
        let w = 2.0 * PI * (freq / rate).clamp(0.0001, 0.49);
        let (sin, cos) = w.sin_cos();
        let alpha = sin / 2.0 * (2.0f64).sqrt();
        let sq = 2.0 * alpha.mul_add(a.sqrt(), 0.0);
        self.set(
            a * ((a + 1.0) - (a - 1.0) * cos + sq),
            2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
            a * ((a + 1.0) - (a - 1.0) * cos - sq),
            (a + 1.0) + (a - 1.0) * cos + sq,
            -2.0 * ((a - 1.0) + (a + 1.0) * cos),
            (a + 1.0) + (a - 1.0) * cos - sq,
        );
    }

    pub fn high_shelf(&mut self, freq: f64, gain_db: f64, rate: f64) {
        let a = 10f64.powf(gain_db / 40.0);
        let w = 2.0 * PI * (freq / rate).clamp(0.0001, 0.49);
        let (sin, cos) = w.sin_cos();
        let alpha = sin / 2.0 * (2.0f64).sqrt();
        let sq = 2.0 * alpha.mul_add(a.sqrt(), 0.0);
        self.set(
            a * ((a + 1.0) + (a - 1.0) * cos + sq),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
            a * ((a + 1.0) + (a - 1.0) * cos - sq),
            (a + 1.0) - (a - 1.0) * cos + sq,
            2.0 * ((a - 1.0) - (a + 1.0) * cos),
            (a + 1.0) - (a - 1.0) * cos - sq,
        );
    }

    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2 - self.a1 * self.y1 - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// A 4-stage allpass phaser (one per channel), LFO-driven.
#[derive(Clone, Debug, Default)]
pub struct Phaser {
    x: [[f32; 4]; 2],
    y: [[f32; 4]; 2],
    lfo: f64,
}

impl Phaser {
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], rate: f64, lfo_hz: f64, depth: f64, mix: f64) {
        let n = l.len().min(r.len());
        for i in 0..n {
            self.lfo += lfo_hz / rate;
            if self.lfo >= 1.0 {
                self.lfo -= 1.0;
            }
            let w = (2.0 * PI * self.lfo).sin();
            let c = (0.15 + 0.7 * depth * (0.5 + 0.5 * w)) as f32;
            for (ch, s) in [(0, &mut l[i]), (1, &mut r[i])].into_iter() {
                let x = *s;
                let mut v = x;
                for st in 0..4 {
                    let out = -c * v + self.x[ch][st] + c * self.y[ch][st];
                    self.x[ch][st] = v;
                    self.y[ch][st] = out;
                    v = out;
                }
                *s = (x as f64 * (1.0 - mix) + v as f64 * mix) as f32;
            }
        }
    }
}

/// One voice.
pub struct Voice {
    pub key: u8,
    pub id: Option<i32>,
    pub host: bool,
    pub vel: f64,
    pub n: u64,
    pub off: Option<u64>,
    pub cut: Option<u64>,
    pub tune: f64,
    pub ph: [f64; 4],
    pub harm_ph: f64,
    pub vib_ph: f64,
    pub vocal_pos: f64,
    pub table: Arc<[f32; TABLE]>,
    pub table_key: TimbreKey,
    pub table_freq: f64,
    pub harm_table: Option<Arc<[f32; TABLE]>>,
    pub harm_freq: f64,
    pub filt: [Biquad; 2],
    pub done: bool,
}

fn fade(t: f64) -> f64 {
    (1.0 + (PI * t / FADE_SECONDS).cos()) / 2.0
}

/// The engine: voices, the post-mix phaser and EQ.
pub struct Engine {
    rate: f64,
    voices: Vec<Voice>,
    ended: Vec<(u8, Option<i32>)>,
    rng: u64,
    /// Bumped when the table's timbre inputs change.
    pub vocal: Option<Arc<VocalImage>>,
    /// The image's version (bumped on every new analysis).
    pub vocal_version: u64,
    phaser: Phaser,
    eq_l: [Biquad; 2],
    eq_r: [Biquad; 2],
    eq_set: bool,
}

impl Engine {
    pub fn new(rate: f32) -> Self {
        Engine {
            rate: f64::from(rate),
            voices: Vec::with_capacity(MAX_VOICES),
            ended: Vec::with_capacity(MAX_VOICES * 2),
            rng: 0x9e37_79b9_7f4a_7c15,
            vocal: None,
            vocal_version: 0,
            phaser: Phaser::default(),
            eq_l: [Biquad::default(); 2],
            eq_r: [Biquad::default(); 2],
            eq_set: false,
        }
    }

    pub fn set_rate(&mut self, rate: f32) {
        self.rate = f64::from(rate);
        self.voices.clear();
        self.ended.clear();
        self.eq_set = false;
    }

    pub fn reset(&mut self) {
        self.voices.clear();
        self.ended.clear();
    }

    pub fn take_ended(&mut self) -> std::vec::Drain<'_, (u8, Option<i32>)> {
        self.ended.drain(..)
    }

    pub fn has_voices(&self) -> bool {
        !self.voices.is_empty()
    }

    pub fn sounding(&self) -> impl Iterator<Item = u8> + '_ {
        self.voices.iter().filter(|v| !v.done).map(|v| v.key)
    }

    fn noise(&mut self) -> f64 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        (x >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    }

    /// The partials of the block's timbre (synth mode).
    fn synth_partials(&self, b: &Block) -> [f32; PARTIALS] {
        profile(b.shape, b.tilt, b.prism, b.part_mix)
    }

    /// The partials of the block's timbre at `freq` (synth profile, or the vocal image at the voice's playhead).
    fn partials_for(&self, b: &Block, freq: f64, vocal_pos: f64) -> [f32; PARTIALS] {
        if b.vocal_mode {
            match &self.vocal {
                Some(img) => vocal_partials(img, vocal_pos, freq),
                None => [0.0; PARTIALS],
            }
        } else {
            self.synth_partials(b)
        }
    }

    /// (Re)build a voice's tables for `freq` when the timbre, the vocal frame
    /// or the pitch drifted far enough.
    fn ensure_tables(&mut self, vi: usize, b: &Block, freq: f64, key: TimbreKey) {
        let vocal_pos = self.voices[vi].vocal_pos;
        let (need_main, need_harm) = {
            let v = &self.voices[vi];
            let drift = (freq / v.table_freq.max(1e-9)).ln().abs();
            let main = v.table_key != key || drift > 0.05;
            let harm = if b.harm_mix > 0.0 {
                let hf = freq * 2f64.powf(b.harm_interval / 12.0);
                let hdrift = v.harm_table.as_ref().map_or(1.0, |_| (hf / v.harm_freq.max(1e-9)).ln().abs());
                main || v.harm_table.is_none() || hdrift > 0.05
            } else {
                false
            };
            (main, harm)
        };
        if need_main {
            let mags = self.partials_for(b, freq, vocal_pos);
            let rate = self.rate;
            let v = &mut self.voices[vi];
            v.table = Arc::new(build_table(&mags, freq, rate));
            v.table_key = key;
            v.table_freq = freq;
            v.harm_table = None;
        }
        if b.harm_mix > 0.0 {
            if need_harm {
                let hf = freq * 2f64.powf(b.harm_interval / 12.0);
                let mags = self.partials_for(b, hf, vocal_pos);
                let rate = self.rate;
                let v = &mut self.voices[vi];
                v.harm_table = Some(Arc::new(build_table(&mags, hf, rate)));
                v.harm_freq = hf;
            }
        } else {
            self.voices[vi].harm_table = None;
        }
    }

    pub fn host_note_on(&mut self, key: u8, velocity: f32, id: Option<i32>) {
        self.start(key, velocity, id, true);
    }

    fn start(&mut self, key: u8, velocity: f32, id: Option<i32>, host: bool) {
        if self.voices.len() >= MAX_VOICES {
            let v = self.voices.remove(0);
            if v.host {
                self.ended.push((v.key, v.id));
            }
        }
        let mut ph = [0.0; 4];
        for (i, p) in ph.iter_mut().enumerate() {
            *p = self.noise() * 0.5 * (i as f64 / 4.0);
        }
        let byte = (velocity.clamp(0.0, 1.0) * 128.0).round() as u8;
        let empty = Arc::new([0.0f32; TABLE]);
        self.voices.push(Voice {
            key,
            id,
            host,
            vel: (byte as f64 / 128.0).powf(1.5),
            n: 0,
            off: None,
            cut: None,
            tune: 0.0,
            ph,
            harm_ph: 0.0,
            vib_ph: 0.0,
            vocal_pos: 0.0,
            table: empty,
            table_key: TimbreKey { shape: -1, tilt: 0, part_mix: 0, prism: 0, frame: -2 },
            table_freq: 0.0,
            harm_table: None,
            harm_freq: 0.0,
            filt: [Biquad::default(); 2],
            done: false,
        });
    }

    pub fn note_off(&mut self, key: u8) {
        for v in self.voices.iter_mut().filter(|v| v.key == key && v.off.is_none()) {
            v.off = Some(v.n);
        }
    }

    pub fn note_off_id(&mut self, key: u8, id: Option<i32>) {
        if let Some(i) = id {
            if let Some(v) = self.voices.iter_mut().find(|v| v.id == Some(i) && v.off.is_none()) {
                v.off = Some(v.n);
                return;
            }
        }
        self.note_off(key);
    }

    pub fn tune(&mut self, key: u8, id: Option<i32>, semitones: f64) {
        if let Some(i) = id
            && let Some(v) = self.voices.iter_mut().find(|v| v.id == Some(i))
        {
            v.tune = semitones;
            return;
        }
        for v in self.voices.iter_mut().filter(|v| v.key == key) {
            v.tune = semitones;
        }
    }

    pub fn choke(&mut self, key: u8) {
        for v in self.voices.iter_mut().filter(|v| v.key == key && v.cut.is_none()) {
            v.cut = Some(v.n);
        }
    }

    pub fn all_off(&mut self) {
        for v in self.voices.iter_mut().filter(|v| v.cut.is_none()) {
            v.cut = Some(v.n);
        }
    }

    /// Voice gain at sample `n` (velocity, volume envelope, pluck, note-off fade); `None` once over.
    fn gain_at(&self, v: &Voice, b: &Block, n: u64) -> Option<f64> {
        let sr = self.rate;
        let t = n as f64 / sr;
        let off = v.off.map(|o| o as f64 / sr);
        let mut g = v.vel * b.volume;
        g *= b.env.level(t, off)?;
        // Pluck: a fast decay on top of the envelope.
        if b.pluck > 0.0 {
            let tau = 0.12;
            g *= (1.0 - b.pluck) + b.pluck * (-t / tau).exp();
        }
        if let Some(c) = v.cut {
            let s = (n.saturating_sub(c)) as f64 / sr;
            if s >= FADE_SECONDS {
                return None;
            }
            g *= fade(s);
        }
        Some(g)
    }

    pub fn render(&mut self, l: &mut [f32], r: &mut [f32], b: &Block) {
        let len = l.len().min(r.len());
        let mut at = 0;
        while at < len {
            let end = (at + CTL).min(len);
            self.span(&mut l[at..end], &mut r[at..end], b);
            at = end;
        }
        // Post-mix: phaser, then the two EQ shelves.
        if b.ph_mix > 0.0 {
            let hz = 0.05 * 2f64.powf(b.ph_rate / 100.0 * 7.0);
            self.phaser.process(l, r, self.rate, hz, b.ph_depth, b.ph_mix);
        }
        if b.eq_low != 0.0 || b.eq_high != 0.0 {
            if !self.eq_set {
                self.eq_l[0].low_shelf(200.0, b.eq_low * 0.15, self.rate);
                self.eq_l[1].high_shelf(4000.0, b.eq_high * 0.15, self.rate);
                self.eq_r = self.eq_l;
                self.eq_set = true;
            }
            for i in 0..len {
                let x = self.eq_l[0].process(l[i]);
                l[i] = self.eq_l[1].process(x);
                let y = self.eq_r[0].process(r[i]);
                r[i] = self.eq_r[1].process(y);
            }
        } else {
            self.eq_set = false;
        }
        let ended = &mut self.ended;
        self.voices.retain(|v| {
            if v.done && v.host {
                ended.push((v.key, v.id));
            }
            !v.done
        });
    }

    fn span(&mut self, l: &mut [f32], r: &mut [f32], b: &Block) {
        let len = l.len();
        let sr = self.rate;
        let mut voices = std::mem::take(&mut self.voices);
        for vi in 0..voices.len() {
            if voices[vi].done {
                continue;
            }
            let t0 = voices[vi].n as f64 / sr;
            let Some(g0) = self.gain_at(&voices[vi], b, voices[vi].n) else {
                voices[vi].done = true;
                continue;
            };
            let g1 = match self.gain_at(&voices[vi], b, voices[vi].n + len as u64) {
                Some(g) => g,
                None => {
                    voices[vi].done = true;
                    0.0
                }
            };
            // Pitch: vibrato + bend + the host's tuning.
            let vib = (2.0 * PI * voices[vi].vib_ph).sin() * b.vib_depth;
            let cents = vib + b.bend + voices[vi].tune * 100.0;
            let freq = KEY60_HZ * 2f64.powf((f64::from(voices[vi].key) - 60.0) / 12.0 + cents / 1200.0);
            // Vocal frame at the voice's playhead (-1 = synth mode).
            let frame = if b.vocal_mode {
                match &self.vocal {
                    Some(img) => (voices[vi].vocal_pos / img.hop_seconds).floor() as i64,
                    None => -1,
                }
            } else {
                -1
            };
            let key = TimbreKey { shape: b.shape, tilt: b.tilt as i32, part_mix: b.part_mix as i32, prism: b.prism as i32, frame };
            // (Re)build the tables for this pitch / frame. `ensure_tables` works on
            // `self.voices`, so the voices go back in for the call.
            let (table, harm_table) = {
                std::mem::swap(&mut self.voices, &mut voices);
                self.ensure_tables(vi, b, freq, key);
                std::mem::swap(&mut self.voices, &mut voices);
                let vv = &voices[vi];
                (vv.table.clone(), vv.harm_table.clone())
            };
            let v = &mut voices[vi];
            // Filter coefficients for this span (the pluck lifts the cutoff at the attack).
            let pluck_lift = if b.pluck > 0.0 { 1.0 + b.pluck * (-t0 / 0.12).exp() } else { 1.0 };
            let fc = cutoff_hz(b.cutoff) * pluck_lift;
            let q = 0.7 + b.resonance * 0.05;
            if b.filter_type != 0 {
                for f in v.filt.iter_mut() {
                    match b.filter_type {
                        1 => f.lowpass(fc, q, sr),
                        _ => f.highpass(fc, q, sr),
                    }
                }
            }
            let harm_freq = freq * 2f64.powf(b.harm_interval / 12.0);
            let uni = b.unison.max(1);
            let det = b.unison_detune / 2.0;
            for i in 0..len {
                let g = g0 + (g1 - g0) * (i as f64 / len as f64);
                // Vibrato moves the pitch inside the span.
                let vib_i = (2.0 * PI * (v.vib_ph + b.vib_rate * i as f64 / sr)).sin() * b.vib_depth;
                let f_i = freq * 2f64.powf((vib_i + b.bend + v.tune * 100.0 - cents) / 1200.0);
                let mut s = 0.0f64;
                for u in 0..uni {
                    let spread = if uni > 1 { (u as f64 / (uni - 1) as f64 - 0.5) * det } else { 0.0 };
                    let f_u = f_i * 2f64.powf(spread / 1200.0);
                    v.ph[u] = (v.ph[u] + f_u / sr).rem_euclid(1.0);
                    s += table_at(&table, v.ph[u]);
                }
                s /= uni as f64;
                if let Some(ht) = &harm_table {
                    v.harm_ph = (v.harm_ph + harm_freq / sr).rem_euclid(1.0);
                    s += table_at(ht, v.harm_ph) * b.harm_mix;
                }
                // Voice filter (coefficients set once per span above).
                let mut x = s as f32;
                if b.filter_type != 0 {
                    x = v.filt[0].process(x);
                    x = v.filt[1].process(x);
                }
                let out = (x as f64 * g) as f32;
                l[i] += out;
                r[i] += out;
            }
            v.n += len as u64;
            v.vib_ph = (v.vib_ph + b.vib_rate * len as f64 / sr).rem_euclid(1.0);
            // The vocal playhead walks in real time; at the end it loops or the voice ends.
            if b.vocal_mode {
                v.vocal_pos += len as f64 / sr;
                if let Some(img) = &self.vocal {
                    if v.vocal_pos >= img.duration {
                        if b.vocal_loop {
                            v.vocal_pos %= img.duration;
                        } else if v.off.is_none() {
                            v.off = Some(v.n);
                        }
                    }
                }
            }
        }
        self.voices = voices;
    }
}

/// A table lookup with linear interpolation.
fn table_at(table: &[f32; TABLE], phase: f64) -> f64 {
    let x = phase.rem_euclid(1.0) * TABLE as f64;
    let i0 = x as usize % TABLE;
    let i1 = (i0 + 1) % TABLE;
    let f = x - i0 as f64;
    f64::from(table[i0]) * (1.0 - f) + f64::from(table[i1]) * f
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::{patch, Patch};

    fn block_of(p: Patch) -> Block {
        Block {
            shape: p.shape,
            tilt: p.tilt as f64,
            part_mix: p.part_mix as f64,
            prism: p.prism as f64,
            harm_mix: p.harm_mix as f64 / 100.0,
            harm_interval: p.harm_interval as f64,
            pluck: p.pluck as f64 / 100.0,
            ph_rate: p.ph_rate as f64,
            ph_depth: p.ph_depth as f64 / 100.0,
            ph_mix: p.ph_mix as f64 / 100.0,
            filter_type: p.filter_type,
            cutoff: p.cutoff as f64,
            resonance: p.resonance as f64,
            eq_low: p.eq_low as f64,
            eq_high: p.eq_high as f64,
            env: volume_env(p.attack as f64, p.decay as f64, p.sustain as f64, p.release as f64),
            unison: p.unison as usize,
            unison_detune: p.unison_detune as f64,
            vib_rate: 0.5 * 2f64.powf(p.vib_rate as f64 / 100.0 * 4.6),
            vib_depth: p.vib_depth as f64,
            volume: 0.8,
            vocal_mode: false,
            vocal_loop: true,
            bend: 0.0,
        }
    }

    fn render_note(b: &Block, key: u8, secs: f64) -> (Vec<f32>, Vec<f32>) {
        let mut e = Engine::new(48000.0);
        e.host_note_on(key, 0.9, None);
        let n = (secs * 48000.0) as usize;
        let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
        let mut at = 0;
        while at < n {
            let end = (at + 512).min(n);
            e.render(&mut l[at..end], &mut r[at..end], b);
            at = end;
        }
        (l, r)
    }

    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0f32, |a, &v| a.max(v.abs()))
    }

    #[test]
    fn saw_profile_is_one_over_k() {
        let m = profile(3, 0.0, 0.0, 0.0);
        assert!((m[0] - 1.0).abs() < 1e-6, "fundamental {}", m[0]);
        assert!((m[1] - 0.5).abs() < 1e-6, "2nd {}", m[1]);
        assert!((m[2] - 1.0 / 3.0).abs() < 1e-6, "3rd {}", m[2]);
        let sq = profile(2, 0.0, 0.0, 0.0);
        assert!(sq[1].abs() < 1e-6, "square has no 2nd {}", sq[1]);
        assert!((sq[2] - 1.0 / 3.0).abs() < 1e-6, "square 3rd {}", sq[2]);
        let sine = profile(0, 0.0, 0.0, 0.0);
        assert_eq!(sine[1], 0.0);
    }

    #[test]
    fn table_is_band_limited_to_the_note() {
        // At 8 kHz, only the fundamental fits under Nyquist (24 kHz): the table is a sine.
        let m = profile(3, 0.0, 0.0, 0.0);
        let t = build_table(&m, 8000.0, 48000.0);
        // A sine table: max slope near zero crossings, no sharp edges.
        let mut max_step = 0.0f32;
        for i in 0..TABLE {
            let d = (t[(i + 1) % TABLE] - t[i]).abs();
            if d > max_step {
                max_step = d;
            }
        }
        assert!(max_step < 0.05, "max step {max_step}");
        // At 100 Hz the saw keeps its edge: a 64-partial saw's edge spans ~TABLE/64 samples,
        // so its steepest step is far above the sine's (0.9 * 2π / TABLE ≈ 0.003).
        let t2 = build_table(&m, 100.0, 48000.0);
        let mut max_step2 = 0.0f32;
        for i in 0..TABLE {
            let d = (t2[(i + 1) % TABLE] - t2[i]).abs();
            if d > max_step2 {
                max_step2 = d;
            }
        }
        assert!(max_step2 > 0.05, "saw edge {max_step2}");
        assert!(max_step2 > max_step * 10.0, "saw edge {max_step2} vs sine step {max_step}");
    }

    #[test]
    fn prism_changes_the_table() {
        let m0 = profile(3, 0.0, 0.0, 0.0);
        let m1 = profile(3, 0.0, 80.0, 100.0);
        assert_ne!(m0, m1);
        let t0 = build_table(&m0, 220.0, 48000.0);
        let t1 = build_table(&m1, 220.0, 48000.0);
        assert_ne!(t0, t1);
    }

    #[test]
    fn synth_note_sounds_and_ends() {
        let b = block_of(patch(0));
        // C5 (261 Hz): the Deep Bass preset's 190 Hz lowpass lets the fundamental through.
        let (l, _) = render_note(&b, 48, 0.5);
        assert!(peak(&l) > 0.05, "peak {}", peak(&l));
        // Note off: the release ends the voice.
        let mut e = Engine::new(48000.0);
        e.host_note_on(60, 0.9, None);
        let (mut l, mut r) = (vec![0.0f32; 4800], vec![0.0f32; 4800]);
        e.render(&mut l, &mut r, &b);
        e.note_off(60);
        let (mut l2, mut r2) = (vec![0.0f32; 48000 * 3], vec![0.0f32; 48000 * 3]);
        e.render(&mut l2, &mut r2, &b);
        assert!(!e.has_voices(), "voices ended");
        assert!(peak(&l2[48000 * 2..]) < 1e-4, "tail silent");
    }

    #[test]
    fn presets_sound_different() {
        let (a, _) = render_note(&block_of(patch(0)), 60, 0.3);
        let (c, _) = render_note(&block_of(patch(3)), 60, 0.3);
        let diff: f32 = a.iter().zip(c.iter()).map(|(x, y)| (x - y).abs()).sum::<f32>() / a.len() as f32;
        assert!(diff > 0.01, "presets differ by {diff}");
    }

    #[test]
    fn vocal_mode_resynthesises_a_sample() {
        // A synthetic "vocal": harmonic tone with a formant, analysed, then played back a fifth up.
        let mut x = Vec::with_capacity(44100);
        let mut phase = 0.0f64;
        for _ in 0..44100 {
            let f0 = 220.0;
            phase += 2.0 * std::f64::consts::PI * f0 / 44100.0;
            let mut s = 0.0;
            for k in 1..=8 {
                let f = k as f64 * f0;
                let formant = (-((f - 900.0) / 300.0).powi(2)).exp();
                s += (1.0 / k as f64) * (0.3 + 0.7 * formant) * (phase * k as f64).sin();
            }
            x.push((s * 0.3) as f32);
        }
        let img = crate::analyze::analyze(&x, 44100).expect("analysed");
        let mut b = block_of(patch(0));
        b.vocal_mode = true;
        let mut e = Engine::new(48000.0);
        e.vocal = Some(Arc::new(img));
        e.host_note_on(67, 0.9, None); // a fifth above the sample's pitch
        let (mut l, mut r) = (vec![0.0f32; 24000], vec![0.0f32; 24000]);
        e.render(&mut l, &mut r, &b);
        assert!(peak(&l) > 0.05, "vocal resynthesis peak {}", peak(&l));
    }

    #[test]
    fn filter_and_phaser_do_not_silence() {
        let mut p = patch(4);
        p.filter_type = 1;
        p.cutoff = 50;
        let mut b = block_of(p);
        b.ph_mix = 0.5;
        b.ph_depth = 0.6;
        let (l, _) = render_note(&b, 60, 0.3);
        assert!(peak(&l) > 0.05, "peak {}", peak(&l));
    }
}
