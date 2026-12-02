// Copyright (C) 2026 apikun
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! Manual pitch correction (NewTone-style): the pYIN pitch tracker and the TD-PSOLA pitch shifter, ported from
//! the MiniDAW WebView's MPCS DSP (`src/mpcs-dsp.ts`, in turn from Melvox), itself after Mauch & Dixon (pYIN),
//! Colotte & Laprie (pitch marking PSOLA) and the DAFx-2023 dynamic pitch warping.
//!
//! The flow, as Melodyne's: `analyze` once (a pitch curve per frame plus the notes it segments into), then
//! `render` again every time a note is edited — the render re-uses the analysis, so dragging a note is cheap.
//! `shift_curve` is the same shift the render applies, for drawing the result line.
//!
//! - `analyze`: mono in, three downsampled bands (110 Hz–2.2 kHz, 58–280 Hz, 28–75 Hz) so the wide range
//!   stays accurate; each frame yields up to eight F0 candidates (Beta-weighted pYIN thresholds), and an HMM
//!   with Viterbi picks the smooth path over 25-cent bins plus an unvoiced state; the segmentation splits with
//!   hysteresis, energy valleys, ornament absorption and vibrato merging.
//! - `render`: each run of contiguous notes renders as one TD-PSOLA chain, the shift ratio moving smoothly
//!   across note boundaries (no steps at the borders); pitch marks are picked by local correlation and
//!   refined to fractional positions, grains are Hann windows of two periods placed at the new period.
//!
//! Monophonic only, as the source. Stereo is rendered one channel at a time with the same track and notes.

use std::f64::consts::PI;

/// The pitch range tracked (28 Hz–2.2 kHz: 808 / bass up to a high synth).
pub const FMIN: f64 = 28.0;
pub const FMAX: f64 = 2200.0;

/// The MIDI note of `hz` (A4 at 440 Hz = 69).
pub fn midi_of(hz: f64) -> f64 {
    69.0 + 12.0 * (hz / 440.0).log2()
}

/// The frequency (Hz) of MIDI note `midi`.
pub fn hz_of(midi: f64) -> f64 {
    440.0 * 2f64.powf((midi - 69.0) / 12.0)
}

fn clamp01(v: f64) -> f64 {
    v.clamp(0.0, 1.0)
}

/// The median of `a` (a copy is sorted; the mean of the two middles for an even length).
fn median(a: &[f64]) -> f64 {
    let mut b = a.to_vec();
    b.sort_by(|p, q| p.partial_cmp(q).unwrap_or(std::cmp::Ordering::Equal));
    let m = b.len() >> 1;
    if b.len() % 2 == 1 {
        b[m]
    } else {
        (b[m - 1] + b[m]) / 2.0
    }
}

/// The pitch curve of an analysis: one F0 (Hz, 0 = unvoiced) per hop, with the frame energies.
#[derive(Debug, Clone)]
pub struct PitchTrack {
    /// The sample rate of the audio analysed.
    pub sr: u32,
    /// The hop between frames, in samples of the original audio.
    pub hop: usize,
    /// The F0 (Hz) of each frame; 0 where the frame has no pitch.
    pub f0: Vec<f32>,
    /// The RMS of each frame (32 ms window).
    pub rms: Vec<f32>,
    /// The short energy envelope of each frame (24 ms window).
    pub env: Vec<f32>,
}

impl PitchTrack {
    /// The number of frames.
    pub fn frames(&self) -> usize {
        self.f0.len()
    }

    /// The seconds of one frame.
    pub fn secs_per_frame(&self) -> f64 {
        self.hop as f64 / self.sr as f64
    }

    /// The seconds at the start of frame `f`.
    pub fn frame_secs(&self, f: usize) -> f64 {
        f as f64 * self.secs_per_frame()
    }
}

/// One note of the analysis: its span in pitch-track frames, its sung pitch and its correction target.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    /// The first frame (inclusive).
    pub s: usize,
    /// The frame after the last (exclusive).
    pub e: usize,
    /// The sung pitch (MIDI, fractional): the median of the middle of the note.
    pub midi: f64,
    /// The correction target (MIDI, whole semitones unless dragged by hand).
    pub target: f64,
    /// The target was set by hand: `snap_targets` leaves it alone.
    pub manual: bool,
    /// The drift (slow pitch wander) kept, 1 = all of it.
    pub drift: f64,
    /// The vibrato kept, 1 = all of it.
    pub vib: f64,
}

impl Note {
    /// A note spanning frames `s..e`, sung at `midi`, targeting `target`.
    pub fn new(s: usize, e: usize, midi: f64, target: f64) -> Note {
        Note { s, e, midi, target, manual: false, drift: 1.0, vib: 1.0 }
    }

    /// The seconds at the start of the note.
    pub fn start_secs(&self, track: &PitchTrack) -> f64 {
        track.frame_secs(self.s)
    }

    /// The seconds at the end of the note.
    pub fn end_secs(&self, track: &PitchTrack) -> f64 {
        track.frame_secs(self.e)
    }
}

/// The render controls (the NewTone knobs): how strongly to correct, how much drift and vibrato to keep,
/// and how wide the smooth zone at a note change is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Controls {
    /// The correction strength to the target (0 = none, 1 = full).
    pub center: f64,
    /// The drift and vibrato kept (0 = flat, 1 = all of it).
    pub variation: f64,
    /// The transition width (0 = instant, 0.5 = 45 ms, 1 = 300 ms).
    pub transition: f64,
}

impl Default for Controls {
    fn default() -> Self {
        Controls { center: 1.0, variation: 1.0, transition: 0.5 }
    }
}

/// The controls resolved for a render: the glide kept at a note join and the transition width in ms.
#[derive(Debug, Clone, Copy)]
struct Resolved {
    center: f64,
    variation: f64,
    glide: f64,
    trans_ms: f64,
}

/// The smooth zone's width (ms) for `transition`: 2 ms (0) → 45 ms (0.5) → 300 ms (1), exponential so it
/// feels even across the knob.
fn transition_ms(t: f64) -> f64 {
    let t = clamp01(t);
    if t <= 0.5 {
        2.0 * 22.5f64.powf(2.0 * t)
    } else {
        45.0 * (300.0f64 / 45.0).powf(2.0 * t - 1.0)
    }
}

fn resolve_ctl(c: Controls) -> Resolved {
    let t = clamp01(c.transition);
    Resolved {
        center: clamp01(c.center),
        variation: clamp01(c.variation),
        glide: if t <= 0.5 { 2.0 * t } else { (2.0 - 2.0 * t).powi(2) },
        trans_ms: transition_ms(t),
    }
}

// The pYIN constants (the MPCS values).
const BIN_CENTS: f64 = 25.0; // the HMM state's pitch resolution
/// The HMM's pitch bins: `ceil(1200 * log2(FMAX / FMIN) / BIN_CENTS) + 1` = 304.
const NBIN: usize = 304;
const MAXC: usize = 8; // F0 candidates per frame
const JUMP: usize = 6; // the largest pitch jump between frames (bins), ~1.5 semitones per ~6 ms
const NTH: usize = 32; // the pYIN thresholds
const MAXV: usize = 40; // valleys at most per band per frame

fn bin_hz(b: f64) -> f64 {
    FMIN * 2f64.powf(b * BIN_CENTS / 1200.0)
}

fn bin_of(hz: f64) -> f64 {
    1200.0 * (hz / FMIN).log2() / BIN_CENTS
}

/// One downsampled band of the analysis.
struct Band {
    sig: Vec<f32>,
    sr: f64,
    /// The downsample factor against the ~24 kHz analysis rate.
    k: usize,
    /// The YIN window (samples of the band).
    w: usize,
    tmin: usize,
    tmax: usize,
}

/// The per-frame YIN scratch (shared across frames, as the source's).
struct YinScratch {
    dif: Vec<f64>,
    cm: Vec<f64>,
    seg: Vec<f32>,
    v_hz: Vec<f64>,
    v_cm: Vec<f64>,
    order: Vec<i32>,
    c_hz: Vec<f64>,
    c_cm: Vec<f64>,
    pr: Vec<f64>,
    used: Vec<u8>,
}

impl YinScratch {
    fn new(max_tau: usize, max_len: usize) -> Self {
        let nv = 3 * MAXV + 2;
        YinScratch {
            dif: vec![0.0; max_tau + 2],
            cm: vec![0.0; max_tau + 2],
            seg: vec![0.0; max_len + 4],
            v_hz: vec![0.0; nv],
            v_cm: vec![0.0; nv],
            order: vec![0; nv],
            c_hz: vec![0.0; nv],
            c_cm: vec![0.0; nv],
            pr: vec![0.0; nv],
            used: vec![0; nv],
        }
    }
}

/// The YIN valleys (the cumulative-mean-normalised difference's local minima) of one frame in one band:
/// the candidate frequencies into `v_hz` / `v_cm` at `start`, the count returned, and the lowest CMND reached.
fn valleys(s: &mut YinScratch, bd: &Band, fi: usize, hop_a: usize, start: usize) -> (usize, f64) {
    let (sig, w, tau_min, tau_max, sr_x) = (&bd.sig, bd.w, bd.tmin, bd.tmax, bd.sr);
    let st = (fi * hop_a / bd.k) as isize - (w as isize >> 1);
    let len = w + tau_max + 1;
    for j in 0..len {
        s.seg[j] = sig.get((st + j as isize) as usize).copied().unwrap_or(0.0);
    }
    for tau in 1..=tau_max {
        let mut sum = 0.0;
        for j in 0..w {
            let df = f64::from(s.seg[j]) - f64::from(s.seg[j + tau]);
            sum += df * df;
        }
        s.dif[tau] = sum;
    }
    let mut run = 0.0;
    let mut min_cm = 1.0f64;
    s.cm[0] = 1.0;
    for tau in 1..=tau_max {
        run += s.dif[tau];
        s.cm[tau] = if run > 0.0 { s.dif[tau] * tau as f64 / run } else { 1.0 };
    }
    let mut nv = 0;
    let mut cnt = 0;
    for tau in tau_min..tau_max {
        if s.cm[tau] < min_cm {
            min_cm = s.cm[tau];
        }
        if s.cm[tau] < 0.75
            && s.cm[tau] < s.cm[tau - 1]
            && s.cm[tau] <= s.cm[tau + 1]
            && cnt < MAXV
            && start + nv < s.v_hz.len()
        {
            let (a, b, g) = (s.cm[tau - 1], s.cm[tau], s.cm[tau + 1]);
            let den = a - 2.0 * b + g;
            let dl = if den > 0.0 { (0.5 * (a - g) / den).clamp(-1.0, 1.0) } else { 0.0 };
            s.v_hz[start + nv] = sr_x / (tau as f64 + dl);
            s.v_cm[start + nv] = b;
            nv += 1;
            cnt += 1;
        }
    }
    (nv, min_cm)
}

/// The pitch track and notes of mono `x` (`sr` Hz): the pYIN tracker and the segmentation of the source.
pub fn analyze(x: &[f32], sr: u32) -> (PitchTrack, Vec<Note>) {
    let d = ((sr as f64 / 24000.0).round() as usize).max(1);
    let sr_a = sr as f64 / d as f64;
    let n = x.len() / d;
    let mut xs = vec![0.0f32; n];
    for i in 0..n {
        let mut a = 0.0f32;
        for k in 0..d {
            a += x[i * d + k];
        }
        xs[i] = a / d as f32;
    }
    let hop_a = 128usize;
    let hop = hop_a * d;
    let band = |k: usize, fmin: f64, fmax: f64, wf: f64| -> Band {
        let mut sig = xs.clone();
        if k > 1 {
            let m = n / k;
            let mut down = vec![0.0f32; m];
            for i in 0..m {
                let mut a = 0.0f32;
                for q in 0..k {
                    a += xs[i * k + q];
                }
                down[i] = a / k as f32;
            }
            sig = down;
        }
        let sr2 = sr_a / k as f64;
        let tmin = ((sr2 / fmax).floor() as usize).max(2);
        let tmax = (sr2 / fmin).ceil() as usize;
        let w = if wf == 2.5 { 256 } else { 0 }.max((wf * tmax as f64).round() as usize);
        Band { sig, sr: sr2, k, w, tmin, tmax }
    };
    let bands = [band(1, 110.0, FMAX, 2.5), band(4, 58.0, 280.0, 2.2), band(8, FMIN, 75.0, 2.3)];
    let frames = (n / hop_a).max(1);
    let mut f0 = vec![0.0f32; frames];
    let mut rms = vec![0.0f32; frames];
    let mut env = vec![0.0f32; frames];
    // 1) The level of each frame.
    let rw = ((0.032 * sr_a).round() as usize).max(64);
    for fi in 0..frames {
        let st = fi as isize * hop_a as isize - (rw as isize >> 1);
        let mut e = 0.0f64;
        for j in 0..rw {
            let v = f64::from(xs.get((st + j as isize) as usize).copied().unwrap_or(0.0));
            e += v * v;
        }
        rms[fi] = (e / rw as f64).sqrt() as f32;
    }
    let ew = ((0.024 * sr_a).round() as usize).max(16);
    for fi in 0..frames {
        let st = fi as isize * hop_a as isize - (ew as isize >> 1);
        let mut e = 0.0f64;
        for j in 0..ew {
            let v = f64::from(xs.get((st + j as isize) as usize).copied().unwrap_or(0.0));
            e += v * v;
        }
        env[fi] = (e / ew as f64).sqrt() as f32;
    }
    let mut sorted: Vec<f64> = rms.iter().map(|v| f64::from(*v)).collect();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let reference = sorted.get((sorted.len() as f64 * 0.95).floor() as usize).copied().unwrap_or(0.0);
    let p10 = sorted.get((sorted.len() as f64 * 0.10).floor() as usize).copied().unwrap_or(0.0);
    // The adaptive level gate: from the sample's own noise floor (the 10th percentile), bounded to -48..-28 dB
    // of the loudest part.
    let gate = 0.0004f64.max((0.04 * reference).min((0.004 * reference).max(2.5 * p10)));
    // The LOCAL reference (the max within ±150 ms): a quiet note next to a loud one is not called quiet
    // because of a global reference.
    let lr = ((0.15 * sr_a / hop_a as f64).round() as usize).max(1);
    let mut ref_loc = vec![0.0f32; frames];
    for fi in 0..frames {
        let mut m = 0.0f32;
        for k in fi.saturating_sub(lr)..=(frames - 1).min(fi + lr) {
            if rms[k] > m {
                m = rms[k];
            }
        }
        ref_loc[fi] = m;
    }
    // The pYIN thresholds: Beta(2,18) weights; a candidate is the first valley under each threshold.
    let mut th = [0.0f64; NTH];
    let mut wt = [0.0f64; NTH];
    let mut sum = 0.0;
    for k in 0..NTH {
        let s = (k as f64 + 0.5) / NTH as f64;
        th[k] = s;
        wt[k] = s * (1.0 - s).powi(17);
        sum += wt[k];
    }
    for k in 0..NTH {
        wt[k] /= sum;
    }
    // 2) The F0 candidates and the voiced probability of each frame.
    let mut cand_bin = vec![0.0f64; frames * MAXC];
    let mut cand_p = vec![0.0f64; frames * MAXC];
    let mut n_cand = vec![0u8; frames];
    let mut pv_a = vec![0.0f32; frames];
    let max_tau = bands.iter().map(|b| b.tmax).max().unwrap_or(0);
    let max_len = bands.iter().map(|b| b.w + b.tmax).max().unwrap_or(0);
    let mut scratch = YinScratch::new(max_tau, max_len);
    for fi in 0..frames {
        if rms[fi] > 1e-4 {
            let mut nv = 0usize;
            let mut min_cm = 1.0f64;
            for bd in &bands {
                let (n2, m2) = valleys(&mut scratch, bd, fi, hop_a, nv);
                nv += n2;
                if m2 < min_cm {
                    min_cm = m2;
                }
            }
            // Sort the frequencies descending (= tau ascending) and merge twins across bands (within
            // 40 cents: keep the one with the lower CMND).
            for i in 0..nv {
                let mut k = i;
                while k > 0 && scratch.v_hz[scratch.order[k - 1] as usize] < scratch.v_hz[i] {
                    scratch.order[k] = scratch.order[k - 1];
                    k -= 1;
                }
                scratch.order[k] = i as i32;
            }
            let mut nc = 0usize;
            for q in 0..nv {
                let i = scratch.order[q] as usize;
                if nc > 0 && scratch.c_hz[nc - 1] / scratch.v_hz[i] < 1.0234 {
                    if scratch.v_cm[i] < scratch.c_cm[nc - 1] {
                        scratch.c_hz[nc - 1] = scratch.v_hz[i];
                        scratch.c_cm[nc - 1] = scratch.v_cm[i];
                    }
                    continue;
                }
                scratch.c_hz[nc] = scratch.v_hz[i];
                scratch.c_cm[nc] = scratch.v_cm[i];
                nc += 1;
            }
            for i in 0..nc {
                scratch.pr[i] = 0.0;
                scratch.used[i] = 0;
            }
            let mut pv = 0.0f64;
            if nc > 0 {
                let mut gi = 0usize;
                for i in 1..nc {
                    if scratch.c_cm[i] < scratch.c_cm[gi] {
                        gi = i;
                    }
                }
                for k in 0..NTH {
                    let mut hit: isize = -1;
                    for i in 0..nc {
                        if scratch.c_cm[i] < th[k] {
                            hit = i as isize;
                            break;
                        }
                    }
                    if hit >= 0 {
                        scratch.pr[hit as usize] += wt[k];
                        pv += wt[k];
                    } else {
                        scratch.pr[gi] += wt[k] * 0.01;
                        pv += wt[k] * 0.01;
                    }
                }
                // Soft evidence: a deep valley still counts even above the thresholds (a glide).
                for i in 0..nc {
                    scratch.pr[i] += 0.02 * (1.0 - scratch.c_cm[i]).powi(4);
                }
                let m = MAXC.min(nc);
                for _ in 0..m {
                    let mut bi: isize = -1;
                    for i in 0..nc {
                        if scratch.used[i] == 0 && (bi < 0 || scratch.pr[i] > scratch.pr[bi as usize]) {
                            bi = i as isize;
                        }
                    }
                    scratch.used[bi as usize] = 1;
                    let q = n_cand[fi] as usize;
                    cand_bin[fi * MAXC + q] = bin_of(scratch.c_hz[bi as usize]);
                    cand_p[fi * MAXC + q] = scratch.pr[bi as usize];
                    n_cand[fi] += 1;
                }
            }
            // A gliding / noisy frame: a shallow valley (CMND 0.3–0.5) is still periodic evidence, given
            // enough energy relative to the LOCAL level.
            let soft = ((0.75 - min_cm) / 0.45).clamp(0.0, 1.0)
                * (f64::from(rms[fi]) / (0.1 * f64::from(ref_loc[fi]) + 1e-9)).clamp(0.0, 1.0);
            pv_a[fi] = (0.98f64).min((1.0f64).min(pv).max(0.85 * soft)) as f32;
        }
    }
    // 3) The HMM: states are the NBIN pitch bins (25 cents) plus one unvoiced state, Viterbi.
    let l_stay = 0.99f64.ln();
    let l_switch = 0.01f64.ln();
    let l_to_v = (0.01 / NBIN as f64).ln();
    let mut tr_w = [0.0f64; JUMP + 1];
    for k in 0..=JUMP {
        tr_w[k] = (0.99 * (JUMP + 1 - k) as f64 / (JUMP + 1) as f64).ln();
    }
    let mut bp = vec![0u8; frames * NBIN];
    let mut u_back = vec![0i16; frames];
    let mut dv = vec![0.0f64; NBIN];
    let mut nvv = vec![0.0f64; NBIN];
    let mut du = 0.0f64;
    let mut g = vec![0.0f64; NBIN];
    let sq2pi = (2.0 * PI).sqrt();
    for fi in 0..frames {
        let pe = f64::from(pv_a[fi]);
        let nc = n_cand[fi] as usize;
        g.fill(0.0);
        let mut ps = 0.0;
        for q in 0..nc {
            ps += cand_p[fi * MAXC + q];
        }
        if nc > 0 && ps > 0.0 {
            for q in 0..nc {
                let bc = cand_bin[fi * MAXC + q];
                let pw = cand_p[fi * MAXC + q] / ps / sq2pi;
                let lo = (bc.floor() as isize - 3).max(0);
                let hi = (bc.ceil() as isize + 3).min(NBIN as isize - 1);
                for b in lo..=hi {
                    let b = b as usize;
                    g[b] += pw * (-0.5 * (b as f64 - bc) * (b as f64 - bc)).exp();
                }
            }
        } else {
            g.fill(1.0 / NBIN as f64);
        }
        let l_eu = (1.0 - pe + 1e-6).ln();
        // High energy (against the local level) means the singer is still voiced: moving to the
        // unvoiced state costs more (a glide or a note's tail is not thrown away easily).
        let hot = (f64::from(rms[fi]) / (0.15 * f64::from(ref_loc[fi]) + 1e-9)).clamp(0.0, 1.0);
        let l_sw = l_switch - 1.6 * hot;
        for b in 0..NBIN {
            g[b] = (2.5 * g[b]).min(1.0);
        }
        if fi == 0 {
            for b in 0..NBIN {
                dv[b] = (pe * (0.9 * g[b] + 0.1 / NBIN as f64) + 1e-12).ln() - (2.0 * NBIN as f64).ln();
            }
            du = l_eu - 2.0f64.ln();
        } else {
            let mut best_v = f64::NEG_INFINITY;
            let mut best_vi = 0usize;
            for b in 0..NBIN {
                if dv[b] > best_v {
                    best_v = dv[b];
                    best_vi = b;
                }
            }
            let from_u = du + l_to_v;
            for b in 0..NBIN {
                let mut best = from_u;
                let mut code: u8 = 254;
                for dd in -(JUMP as isize)..=(JUMP as isize) {
                    let pb = b as isize - dd;
                    if pb < 0 || pb >= NBIN as isize {
                        continue;
                    }
                    let v = dv[pb as usize] + tr_w[dd.unsigned_abs()];
                    if v > best {
                        best = v;
                        code = (dd + JUMP as isize) as u8;
                    }
                }
                nvv[b] = best + (pe * (0.9 * g[b] + 0.1 / NBIN as f64) + 1e-12).ln();
                bp[fi * NBIN + b] = code;
            }
            let stay_u = du + l_stay;
            let from_v = best_v + l_sw;
            if stay_u >= from_v {
                u_back[fi] = -1;
                du = stay_u + l_eu;
            } else {
                u_back[fi] = best_vi as i16;
                du = from_v + l_eu;
            }
            std::mem::swap(&mut dv, &mut nvv);
            let mut mx = du;
            for b in 0..NBIN {
                if dv[b] > mx {
                    mx = dv[b];
                }
            }
            du -= mx;
            for b in 0..NBIN {
                dv[b] -= mx;
            }
        }
    }
    // Backtrack.
    let mut state: isize = NBIN as isize;
    let mut best_end = du;
    for b in 0..NBIN {
        if dv[b] > best_end {
            best_end = dv[b];
            state = b as isize;
        }
    }
    let mut path_bin = vec![-1i16; frames];
    for fi in (0..frames).rev() {
        path_bin[fi] = if state == NBIN as isize { -1 } else { state as i16 };
        if fi == 0 {
            break;
        }
        if state == NBIN as isize {
            state = if u_back[fi] >= 0 { u_back[fi] as isize } else { NBIN as isize };
        } else {
            let code = bp[fi * NBIN + state as usize];
            state = if code == 254 { NBIN as isize } else { state - (code as isize - JUMP as isize) };
        }
    }
    for fi in 0..frames {
        let b = path_bin[fi];
        if b < 0 {
            continue;
        }
        let mut hz = bin_hz(b as f64);
        let mut bd = 2.01f64;
        for q in 0..n_cand[fi] as usize {
            let dd = (cand_bin[fi * MAXC + q] - b as f64).abs();
            if dd < bd {
                bd = dd;
                hz = bin_hz(cand_bin[fi * MAXC + q]);
            }
        }
        f0[fi] = hz as f32;
    }
    // The level gate: a frame drowned in the noise floor has no pitch.
    for i in 0..frames {
        if f64::from(rms[i]) < gate {
            f0[i] = 0.0;
        }
    }
    // Patch a gap between two voiced parts so one note is not cut in two: at most ~70 ms, and only
    // when the pitch on both sides agrees and the energy does not fall away (a real gap between notes
    // has near-zero energy, so it is not patched).
    let gap_max = ((0.07 * sr as f64 / hop as f64).round() as usize).max(4);
    let mut i = 1usize;
    while i + 1 < frames {
        if f0[i] != 0.0 {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < frames && f0[j] == 0.0 {
            j += 1;
        }
        if j < frames && j - i <= gap_max && f0[i - 1] != 0.0 {
            let a = f64::from(f0[i - 1]).ln();
            let b = f64::from(f0[j]).ln();
            let short = j - i <= 3;
            let mut me = f64::INFINITY;
            for k in i..j {
                me = me.min(f64::from(env[k]));
            }
            let edge = f64::from(env[i - 1]).min(f64::from(env[j]));
            if (a - b).abs() < (if short { 0.12 } else { 0.06 }) && (short || me >= 0.2 * edge) {
                for k in i..j {
                    f0[k] = (a + (b - a) * (k - i + 1) as f64 / (j - i + 1) as f64).exp() as f32;
                }
            }
        }
        i = j + 1;
    }
    let track = PitchTrack { sr, hop, f0, rms, env };
    let mut notes = segment(&track);
    if notes.is_empty() {
        // A real acapella can defeat the segmentation (heavy vibrato, reverb, octave wobble)
        // while the tracker still hears pitch: without this the dialog shows an empty grid
        // and every button is dead — the "frozen" dialog of v0.13.14. Fall back to one rough
        // note per voiced run (median pitch), so there is always something to drag.
        notes = fallback_notes(&track);
    }
    extend_edges(x, &track, &mut notes);
    snap_targets(&mut notes);
    (track, notes)
}

/// Last resort when `segment` finds nothing but the tracker heard pitch: one note per voiced
/// run, at the run's median pitch. The blocks are rough, but they are draggable — an empty
/// grid leaves the user with a dialog whose every button is dead.
fn fallback_notes(track: &PitchTrack) -> Vec<Note> {
    // Shorter than a real note, but long enough to be a pitch blip rather than noise.
    const MIN_RUN: usize = 4;
    let mut notes = Vec::new();
    let mut i = 0;
    while i < track.f0.len() {
        while i < track.f0.len() && track.f0[i] == 0.0 {
            i += 1;
        }
        let s = i;
        while i < track.f0.len() && track.f0[i] > 0.0 {
            i += 1;
        }
        if i - s >= MIN_RUN {
            let mut midis: Vec<f64> = (s..i).map(|k| midi_of(f64::from(track.f0[k]))).collect();
            midis.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            notes.push(Note::new(s, i, midis[midis.len() / 2], 0.0));
        }
    }
    notes
}

/// Extend a note's edges into voiced parts the tracker only caught late: at a word's start (a voiced
/// consonant, a hoarse voice) and at a note's release, the tracker switches on a few frames after the
/// signal is already periodic. Those frames sit outside the note, so the original audio passes through
/// UNCORRECTED there — including the pitch jump at the word's start — then crossfades into the corrected
/// part: that is what is heard as a loud jump at a word change. Here the edge moves up to ~35 ms out to
/// frames that are still periodic (the autocorrelation at the note's period is above 0.7) and loud enough.
/// Consonant frames (friction / plosives, not periodic) fail this test and are not corrected.
fn extend_edges(x: &[f32], track: &PitchTrack, notes: &mut [Note]) {
    let (sr, hop, f0, rms) = (track.sr, track.hop, &track.f0, &track.rms);
    let frames = f0.len();
    let max_ext = ((0.035 * sr as f64 / hop as f64).round() as usize).max(2);
    let periodic = |k: isize, hz_n: f64, reference: f32| -> bool {
        if k < 0 || k as usize >= frames || f0[k as usize] > 0.0 || rms[k as usize] < 0.12 * reference {
            return false;
        }
        let t = sr as f64 / hz_n;
        let w = ((2.0 * t).round() as usize).max(96);
        let c = (k as usize * hop) as isize;
        let a = c - (w as isize >> 1);
        if a < 0 || a + w as isize + (t * 1.04).ceil() as isize + 2 >= x.len() as isize {
            return false;
        }
        let mut best = 0.0f64;
        let mut lag = (t * 0.97).floor() as isize;
        let hi = (t * 1.03).ceil() as isize;
        while lag <= hi {
            let (mut sc, mut e0, mut e1) = (0.0f64, 0.0f64, 0.0f64);
            for i in 0..w {
                let p = f64::from(x[(a + i as isize) as usize]);
                let q = f64::from(x[(a + i as isize + lag) as usize]);
                sc += p * q;
                e0 += p * p;
                e1 += q * q;
            }
            best = best.max(sc / (e0 * e1 + 1e-12).sqrt());
            lag += 1;
        }
        best > 0.7
    };
    let mut order: Vec<usize> = (0..notes.len()).collect();
    order.sort_by_key(|&i| notes[i].s);
    for (pos, &idx) in order.iter().enumerate() {
        let hz_n = hz_of(notes[idx].midi);
        let prev_e = if pos > 0 { notes[order[pos - 1]].e } else { 0 };
        let next_s = if pos + 1 < order.len() { notes[order[pos + 1]].s } else { frames };
        let mut reference = 0.0f32;
        for u in notes[idx].s..notes[idx].e {
            if rms[u] > reference {
                reference = rms[u];
            }
        }
        let mut n = 0;
        while n < max_ext && notes[idx].s > 0 && notes[idx].s - 1 >= prev_e && periodic(notes[idx].s as isize - 1, hz_n, reference) {
            notes[idx].s -= 1;
            n += 1;
        }
        let mut n = 0;
        while n < max_ext && notes[idx].e < next_s && periodic(notes[idx].e as isize, hz_n, reference) {
            notes[idx].e += 1;
            n += 1;
        }
    }
}

// The segmentation constants (the MPCS values).
const MINLEN: usize = 6; // the shortest piece when splitting
const MINNOTE: usize = 8; // a final note shorter than this (~46 ms) is dropped: usually a tracker flicker
const VALLEY: f64 = 0.36; // the valley/peak energy ratio (24 ms envelope)
const MERGE_GAP: usize = 12; // the gap (frames, ~70 ms) between two pieces still joined into one note

/// The median pitch of the middle of a span (the ends often hold a glide from or to another note).
fn trimmed_midi(mid: &[f32], s: usize, e: usize) -> f64 {
    let len = e - s;
    let m = if len >= 10 { len * 20 / 100 } else { 0 };
    let mut v: Vec<f64> = Vec::new();
    for t in s + m..e.saturating_sub(m) {
        if mid[t] > 0.0 {
            v.push(f64::from(mid[t]));
        }
    }
    if v.is_empty() {
        for t in s..e {
            if mid[t] > 0.0 {
                v.push(f64::from(mid[t]));
            }
        }
    }
    if v.is_empty() {
        0.0
    } else {
        median(&v)
    }
}

/// The voiced parts of `track` as notes.
fn segment(track: &PitchTrack) -> Vec<Note> {
    let f0 = &track.f0;
    let frames = f0.len();
    let mut notes: Vec<Note> = Vec::new();
    let mut mid = vec![0.0f32; frames];
    for i in 0..frames {
        mid[i] = if f0[i] > 0.0 { midi_of(f64::from(f0[i])) as f32 } else { 0.0 };
    }
    // A 5-frame median so vibrato does not split a note.
    let mut sm = vec![0.0f32; frames];
    for i in 0..frames {
        if f0[i] == 0.0 {
            continue;
        }
        let mut nb: Vec<f64> = Vec::new();
        for k in i.saturating_sub(2)..=(frames - 1).min(i + 2) {
            if f0[k] > 0.0 {
                nb.push(f64::from(mid[k]));
            }
        }
        sm[i] = median(&nb) as f32;
    }
    let env = &track.env;
    const HI: f64 = 0.75;
    const LO: f64 = 0.35;
    const CONFIRM: usize = 4; // hysteresis (Schmitt): enter above HI, cancel only when back below LO
    let mut i = 0usize;
    while i < frames {
        if f0[i] == 0.0 {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < frames && f0[j] > 0.0 {
            j += 1;
        }
        if j - i >= MINLEN {
            let mut run: Vec<(usize, usize)> = Vec::new();
            let mut s = i;
            let mut buf: Vec<f64> = vec![f64::from(sm[i])];
            let mut cand: isize = -1;
            let mut cnt = 0usize;
            for k in i + 1..j {
                let base: &[f64] = if buf.len() > 160 { &buf[buf.len() - 160..] } else { &buf[..] };
                let dev = (f64::from(sm[k]) - median(base)).abs();
                if dev > HI {
                    if cand < 0 {
                        cand = k as isize;
                    }
                    cnt += 1;
                } else if dev < LO {
                    cand = -1;
                    cnt = 0;
                }
                if cnt >= CONFIRM {
                    run.push((s, cand as usize));
                    s = cand as usize;
                    buf = Vec::new();
                    for q in cand as usize..=k {
                        buf.push(f64::from(sm[q]));
                    }
                    cand = -1;
                    cnt = 0;
                } else {
                    buf.push(f64::from(sm[k]));
                }
            }
            run.push((s, j));
            // A piece too short is joined to its neighbour.
            let mut r = 0usize;
            while r < run.len() {
                if run[r].1 - run[r].0 < MINLEN {
                    if r > 0 {
                        run[r - 1].1 = run[r].1;
                        run.remove(r);
                        r -= 1;
                    } else if run.len() > 1 {
                        run[1].0 = run[0].0;
                        run.remove(0);
                        r = r.saturating_sub(1);
                    }
                }
                r += 1;
            }
            // A repeated note at the same pitch: a deep energy valley in the middle of one piece is a
            // re-articulation.
            let mut split: Vec<(usize, usize)> = Vec::new();
            for &(qs, qe) in &run {
                let mut st = qs;
                let mut m = qs + MINLEN;
                while m < qe.saturating_sub(MINLEN) {
                    let mut is_min = true;
                    for u in m.saturating_sub(3)..=(frames - 1).min(m + 3) {
                        if env[u] < env[m] {
                            is_min = false;
                            break;
                        }
                    }
                    if !is_min {
                        m += 1;
                        continue;
                    }
                    let mut lm = 0.0f32;
                    for u in qs.max(m.saturating_sub(40))..m {
                        if env[u] > lm {
                            lm = env[u];
                        }
                    }
                    let mut rm = 0.0f32;
                    for u in m + 1..qe.min(m + 41) {
                        if env[u] > rm {
                            rm = env[u];
                        }
                    }
                    if m - st >= MINLEN && f64::from(env[m]) < VALLEY * f64::from(lm.min(rm)) {
                        split.push((st, m));
                        st = m;
                        m += MINLEN + 1;
                    } else {
                        m += 1;
                    }
                }
                split.push((st, qe));
            }
            run = split;
            for &(qs, qe) in &run {
                let m = trimmed_midi(&mid, qs, qe);
                if m > 0.0 {
                    notes.push(Note::new(qs, qe, m, m));
                }
            }
        }
        i = j;
    }
    // (a) A tail decayed more than 30 dB from the note's peak (a long reverb / release) is not part of
    // the note: cut it.
    for nt in notes.iter_mut() {
        let mut pk = 0.0f32;
        for u in nt.s..nt.e {
            if env[u] > pk {
                pk = env[u];
            }
        }
        while nt.e - 1 > nt.s + MINLEN && env[nt.e - 1] < 0.03 * pk {
            nt.e -= 1;
        }
    }
    // (b) Neighbouring pieces, same pitch, no deep energy valley between them = one note the tracker cut
    // in two: join them.
    let mut k = 0usize;
    while k + 1 < notes.len() {
        let (a, b) = (notes[k].clone(), notes[k + 1].clone());
        if b.s - a.e <= MERGE_GAP && (a.midi - b.midi).abs() < 0.5 {
            let mut pa = 0.0f32;
            for u in a.s.max(a.e.saturating_sub(40))..a.e {
                if env[u] > pa {
                    pa = env[u];
                }
            }
            let mut pb = 0.0f32;
            for u in b.s..b.e.min(b.s + 40) {
                if env[u] > pb {
                    pb = env[u];
                }
            }
            let mut vmin = f32::INFINITY;
            for u in a.s.max(a.e.saturating_sub(6))..b.e.min(b.s + 6) {
                if env[u] < vmin {
                    vmin = env[u];
                }
            }
            if f64::from(vmin) >= VALLEY * f64::from(pa.min(pb)) {
                let mm = trimmed_midi(&mid, a.s, b.e);
                let m = if mm > 0.0 { mm } else { a.midi };
                notes.splice(k..k + 2, [Note::new(a.s, b.e, m, m)]);
                continue;
            }
        }
        k += 1;
    }
    // (b2) A scoop / fall: a short piece at the START or END of a run, stuck to a much longer note and
    // close in pitch, is an ornament, not a note of its own: absorbed into the long note.
    const ORN: usize = 18;
    let mut k = 0usize;
    while k < notes.len() {
        let a = notes[k].clone();
        let la = a.e - a.s;
        let prev = if k > 0 && a.s - notes[k - 1].e <= 3 { Some(notes[k - 1].clone()) } else { None };
        let next = if k + 1 < notes.len() && notes[k + 1].s - a.e <= 3 { Some(notes[k + 1].clone()) } else { None };
        if la < ORN {
            let has_next = next.is_some();
            if prev.is_none() {
                if let Some(nxt) = next {
                    if (nxt.e - nxt.s) as f64 >= 2.5 * la as f64 && (a.midi - nxt.midi).abs() < 2.0 {
                        notes[k + 1].s = a.s;
                        notes.remove(k);
                        continue;
                    }
                }
            }
            if !has_next {
                if let Some(prv) = prev {
                    if (prv.e - prv.s) as f64 >= 2.5 * la as f64 && (a.midi - prv.midi).abs() < 2.0 {
                        notes[k - 1].e = a.e;
                        notes.remove(k);
                        continue;
                    }
                }
            }
        }
        k += 1;
    }
    // (b3) Wide vibrato (over ±0.75 semitones) passes the hysteresis and cuts one note into zig-zag
    // pieces (up-down in turn, each about half a cycle). Five or more short contiguous pieces whose
    // pitches alternate up and down within a 2.4-semitone range = one vibrato note: joined.
    let is_short = |nt: &Note| nt.e - nt.s <= 40;
    let mut k = 0usize;
    while k + 4 < notes.len() {
        let mut j = k;
        let mut lo = notes[k].midi;
        let mut hi = lo;
        let mut last = 0i8;
        while j + 1 < notes.len() {
            let (a, b) = (notes[j].clone(), notes[j + 1].clone());
            let dm = b.midi - a.midi;
            let dir = if dm > 0.0 { 1 } else if dm < 0.0 { -1 } else { 0 };
            if b.s - a.e > 3 || !is_short(&a) || !is_short(&b) || dm.abs() < 0.4 || dir == last {
                break;
            }
            let (nlo, nhi) = (lo.min(b.midi), hi.max(b.midi));
            if nhi - nlo > 2.4 {
                break;
            }
            lo = nlo;
            hi = nhi;
            last = dir;
            j += 1;
        }
        if j - k + 1 >= 5 {
            let (s0, e0) = (notes[k].s, notes[j].e);
            let mm = trimmed_midi(&mid, s0, e0);
            notes.splice(k..=j, [Note::new(s0, e0, mm, mm)]);
        } else {
            k += 1;
        }
    }
    // (b4) Wide glides and layered scoops / falls. A singer rarely changes note at once: there is a
    // 50–200 ms glide sweeping 2–5 semitones, and the tracker cuts it into short pieces each rounded
    // to its own semitone — a correction would come out as a semitone staircase that sounds like a
    // slide. (1) A glide: short pieces in a row between two long notes, sweeping from one note to the
    // other: removed; the long notes' border sits at the middle of the glide (where the pitch crosses
    // the middle of the two notes), so the change is exactly one jump. (2) A scoop / fall: short
    // pieces at the start / end of a run of notes, approaching or leaving a long note: absorbed.
    let short = ((0.1 * track.sr as f64 / track.hop as f64).round() as usize).max(6);
    let chain_max = ((0.24 * track.sr as f64 / track.hop as f64).round() as usize).max(10);
    let near = |a: &Note, b: &Note| b.s - a.e <= 3;
    let sweep = |f: &Note| -> f64 {
        let q = ((f.e - f.s) / 4).max(1);
        let mut av: Vec<f64> = Vec::new();
        let mut bv: Vec<f64> = Vec::new();
        for u in f.s..(f.s + q).min(f.e) {
            if mid[u] > 0.0 {
                av.push(f64::from(mid[u]));
            }
        }
        for u in f.e.saturating_sub(q)..f.e {
            if mid[u] > 0.0 {
                bv.push(f64::from(mid[u]));
            }
        }
        if av.is_empty() || bv.is_empty() {
            0.0
        } else {
            median(&bv) - median(&av)
        }
    };
    let orn_ok = |frag: &[Note], n: &Note, sgn: f64| -> bool {
        frag.iter().all(|f| (f.midi - n.midi).abs() <= if frag.len() > 1 { 4.2 } else { 2.2 })
            || (frag.len() == 1
                && (frag[0].midi - n.midi).abs() <= 3.4
                && sweep(&frag[0]) * sgn >= 0.6)
    };
    let long_min = (short + 1).max((0.13 * track.sr as f64 / track.hop as f64).round() as usize);
    let is_long = |nt: &Note| nt.e - nt.s >= long_min;
    let mut guard = 0;
    let mut changed = true;
    while changed && guard < 200 {
        guard += 1;
        changed = false;
        // (1) A glide between two long notes.
        for k in 0..notes.len() {
            if changed {
                break;
            }
            let a = notes[k].clone();
            if !is_long(&a) {
                continue;
            }
            let mut j = k + 1;
            while j < notes.len() && !is_long(&notes[j]) && near(&notes[j - 1], &notes[j]) {
                j += 1;
            }
            if j == k + 1 || j >= notes.len() || !near(&notes[j - 1], &notes[j]) {
                continue;
            }
            let b = notes[j].clone();
            let frag: Vec<Note> = notes[k + 1..j].to_vec();
            let span = frag[frag.len() - 1].e - frag[0].s;
            if span > chain_max {
                continue;
            }
            let lo = a.midi.min(b.midi) - 0.6;
            let hi = a.midi.max(b.midi) + 0.6;
            let dir = if b.midi > a.midi { 1.0 } else if b.midi < a.midi { -1.0 } else { 0.0 };
            if (b.midi - a.midi).abs() < 0.6 || !frag.iter().all(|f| f.midi >= lo && f.midi <= hi) {
                continue;
            }
            let mut mono = true;
            for q in 1..frag.len() {
                if (frag[q].midi - frag[q - 1].midi) * dir < -0.3 {
                    mono = false;
                }
            }
            if !mono {
                continue;
            }
            let cut = (a.midi + b.midi) / 2.0;
            let mut bnd: isize = -1;
            for u in frag[0].s..frag[frag.len() - 1].e {
                if mid[u] > 0.0 && (f64::from(mid[u]) - cut) * dir >= 0.0 {
                    bnd = u as isize;
                    break;
                }
            }
            if bnd < 0 {
                bnd = ((frag[0].s + frag[frag.len() - 1].e) / 2) as isize;
            }
            notes[k].e = bnd as usize;
            notes[j].s = bnd as usize;
            notes.splice(k + 1..j, []);
            changed = true;
        }
        if changed {
            continue;
        }
        // (1b) A valley / bump between two long notes of the SAME pitch: usually a bridge over a
        // consonant gap between words. The piece is not a note: split in two to the left and right
        // notes, so the join between words stays straight.
        for k in 0..notes.len() {
            if changed {
                break;
            }
            let a = notes[k].clone();
            if !is_long(&a) {
                continue;
            }
            let mut j = k + 1;
            while j < notes.len() && !is_long(&notes[j]) && near(&notes[j - 1], &notes[j]) {
                j += 1;
            }
            if j == k + 1 || j >= notes.len() || !near(&notes[j - 1], &notes[j]) {
                continue;
            }
            let b = notes[j].clone();
            let frag: Vec<Note> = notes[k + 1..j].to_vec();
            let (fa, fb) = (frag[0].s, frag[frag.len() - 1].e);
            if fb - fa > chain_max || (b.midi - a.midi).abs() >= 0.6 || !frag.iter().all(|f| (f.midi - a.midi).abs() <= 3.4) {
                continue;
            }
            let mdp = (fa + fb) / 2;
            notes[k].e = mdp;
            notes[j].s = mdp;
            notes.splice(k + 1..j, []);
            changed = true;
        }
        if changed {
            continue;
        }
        // (2a) A scoop at the start of a run: short pieces climbing to a long note.
        for k in 0..notes.len() {
            if changed {
                break;
            }
            if k > 0 && near(&notes[k - 1], &notes[k]) {
                continue;
            }
            let mut j = k;
            while j < notes.len() && !is_long(&notes[j]) && (j == k || near(&notes[j - 1], &notes[j])) {
                j += 1;
            }
            if j == k || j >= notes.len() || !near(&notes[j - 1], &notes[j]) {
                continue;
            }
            let n = notes[j].clone();
            let frag: Vec<Note> = notes[k..j].to_vec();
            let span = n.s - frag[0].s;
            if span > chain_max || n.e - n.s < 2 * span || !orn_ok(&frag, &n, (n.midi - frag[0].midi).signum()) {
                continue;
            }
            notes[j].s = frag[0].s;
            notes.splice(k..j, []);
            changed = true;
        }
        if changed {
            continue;
        }
        // (2b) A fall at the end of a run.
        for k in (0..notes.len()).rev() {
            if changed {
                break;
            }
            if k + 1 < notes.len() && near(&notes[k], &notes[k + 1]) {
                continue;
            }
            let mut j = k as isize;
            while j >= 0 && !is_long(&notes[j as usize]) && (j as usize == k || near(&notes[j as usize], &notes[j as usize + 1])) {
                j -= 1;
            }
            if j as usize == k || j < 0 || !near(&notes[j as usize], &notes[j as usize + 1]) {
                continue;
            }
            let n = notes[j as usize].clone();
            let frag: Vec<Note> = notes[j as usize + 1..=k].to_vec();
            let span = frag[frag.len() - 1].e - n.e;
            if span > chain_max || n.e - n.s < 2 * span || !orn_ok(&frag, &n, (frag[0].midi - n.midi).signum()) {
                continue;
            }
            notes[j as usize].e = frag[frag.len() - 1].e;
            notes.splice(j as usize + 1..=k, []);
            changed = true;
        }
    }
    // (c) Short flickers are dropped.
    notes.retain(|nt| nt.e - nt.s >= MINNOTE);
    notes
}

/// Snap the targets to semitones, with hysteresis: a note contiguous with the previous one keeps the
/// old target until its pitch passes the boundary plus a margin, so a pitch wobbling on a semitone
/// boundary does not make the target jump back and forth.
pub fn snap_targets(notes: &mut [Note]) {
    snap_targets_hyst(notes, 0.15, 12);
}

fn snap_targets_hyst(notes: &mut [Note], hyst: f64, gap_frames: usize) {
    let mut order: Vec<usize> = (0..notes.len()).collect();
    order.sort_by_key(|&i| notes[i].s);
    let mut prev: Option<usize> = None;
    for idx in order {
        if notes[idx].manual {
            prev = Some(idx);
            continue;
        }
        let mut t = notes[idx].midi.round();
        if let Some(p) = prev {
            if notes[idx].s - notes[p].e <= gap_frames && (notes[idx].midi - notes[p].target).abs() < 0.5 + hyst {
                t = notes[p].target;
            }
        }
        notes[idx].target = t;
        prev = Some(idx);
    }
}

/// Cubic (Catmull-Rom) interpolation of `x` at the fractional position `p`; 0 outside the safe range.
fn cubic(x: &[f32], p: f64) -> f64 {
    let i = p.floor() as isize;
    let f = p - i as f64;
    if i < 1 || i as usize >= x.len().saturating_sub(2) {
        return 0.0;
    }
    let (y0, y1, y2, y3) = (
        f64::from(x[(i - 1) as usize]),
        f64::from(x[i as usize]),
        f64::from(x[(i + 1) as usize]),
        f64::from(x[(i + 2) as usize]),
    );
    y1 + 0.5 * f * (y2 - y0 + f * (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3 + f * (3.0 * (y1 - y2) + y3 - y0)))
}

/// The pitch marks (epochs) of `x[a..b]`: peaks of the dominant polarity; a candidate whose distance
/// does not fit the period is dropped, the rest are picked by local correlation with the previous cycle,
/// then refined to a fractional position (parabola). `f` is the F0 (Hz) at a sample position.
fn epoch_marks(x: &[f32], a: usize, b: usize, f: &dyn Fn(f64) -> f64, sr: u32) -> Vec<f64> {
    let n = x.len();
    let mut pos = 0.0f64;
    let mut neg = 0.0f64;
    let mut t = a;
    while t < b {
        let period = ((sr as f64 / f(t as f64)).round() as usize).max(8);
        let e = b.min(t + period);
        let mut mx = 0.0f32;
        let mut mn = 0.0f32;
        for j in t..e {
            if x[j] > mx {
                mx = x[j];
            }
            if x[j] < mn {
                mn = x[j];
            }
        }
        pos += f64::from(mx);
        neg -= f64::from(mn);
        t += period;
    }
    let pol = if neg > pos * 1.1 { -1.0 } else { 1.0 };
    let v = |i: isize| -> f64 {
        if i < 0 || i as usize >= n {
            0.0
        } else {
            pol * f64::from(x[i as usize])
        }
    };
    let frac = |c: isize| -> f64 {
        let (y0, y1, y2) = (v(c - 1), v(c), v(c + 1));
        let den = y0 - 2.0 * y1 + y2;
        if den < 0.0 {
            (0.5 * (y0 - y2) / den).clamp(-0.5, 0.5)
        } else {
            0.0
        }
    };
    let ncc = |p: isize, q: isize, l: usize| -> f64 {
        let (mut sp, mut sq, mut sc) = (0.0f64, 0.0f64, 0.0f64);
        for u in -(l as isize)..=(l as isize) {
            let (a, b) = (v(p + u), v(q + u));
            sc += a * b;
            sp += a * a;
            sq += b * b;
        }
        sc / (sp * sq + 1e-12).sqrt()
    };
    let mut marks: Vec<f64> = Vec::new();
    let mut period = sr as f64 / f(a as f64);
    let from = (a as isize - period.round() as isize).max(0);
    let to = (from + period.round() as isize).min(n as isize);
    let mut m = from;
    for j in from..to {
        if v(j) > v(m) {
            m = j;
        }
    }
    marks.push(m as f64 + frac(m));
    let mut guard = 0u32;
    while (m as f64) < b as f64 + period && guard < 4_000_000 {
        guard += 1;
        period = sr as f64 / f(m as f64);
        if !period.is_finite() || period <= 0.0 {
            break;
        }
        let exp = m as f64 + period;
        let lo = (m + 1).max((m as f64 + 0.75 * period).ceil() as isize);
        let hi = ((n as isize - 2).min((m as f64 + 1.25 * period).floor() as isize)).max(lo - 1);
        let hi = hi.min(n as isize - 2);
        if lo >= n as isize - 2 {
            break;
        }
        let mut cand: Vec<isize> = Vec::new();
        for j in lo..=hi {
            if v(j) > v(j - 1) && v(j) >= v(j + 1) {
                cand.push(j);
            }
        }
        if cand.is_empty() {
            let mut p = lo;
            for j in lo..=hi {
                if v(j) > v(p) {
                    p = j;
                }
            }
            cand.push(if hi >= lo { p } else { exp.round() as isize });
        }
        if cand.len() > 3 {
            cand.sort_by(|p, q| v(*q).partial_cmp(&v(*p)).unwrap_or(std::cmp::Ordering::Equal));
            cand.truncate(3);
        }
        let l = ((period * 0.5).round() as usize).max(4);
        let mut best = cand[0];
        let mut bs = f64::NEG_INFINITY;
        for &c in &cand {
            let sc = ncc(m, c, l) - 0.8 * (c as f64 - exp).abs() / period;
            if sc > bs {
                bs = sc;
                best = c;
            }
        }
        if (best as f64 - exp).abs() > 0.3 * period {
            best = (n as isize - 2).min(exp.round() as isize);
        }
        if best <= m {
            best = (n as isize - 2).min(m + (period.round() as isize).max(1));
        }
        m = best;
        // Fine alignment: shift the fractional position so one period of waveform around this mark
        // matches the previous period (correlation, 0.1-sample resolution), not just a peak plus a
        // parabola. A sharp / noisy peak misses by ~0.5–1 sample, and that miss turns the phase of the
        // upper harmonics between grains — the harsh ("burik") sound.
        let prev = *marks.last().unwrap();
        let p0 = m as f64 + frac(m);
        let lr = ((period * 0.5).round() as usize).max(6);
        let cs = |c: f64, d: f64| -> f64 {
            let (mut sc, mut sp, mut sq) = (0.0f64, 0.0f64, 0.0f64);
            for u in -(lr as isize)..=(lr as isize) {
                let a = pol * cubic(x, prev + u as f64);
                let b = pol * cubic(x, c + d + u as f64);
                sc += a * b;
                sp += a * a;
                sq += b * b;
            }
            sc / (sp * sq + 1e-12).sqrt()
        };
        let mut bd: isize = 0;
        let mut bv = -2.0f64;
        let mut vals: Vec<f64> = Vec::new();
        for q in -10..=10isize {
            let d = q as f64 * 0.1;
            let v2 = cs(p0, d);
            vals.push(v2);
            if v2 > bv {
                bv = v2;
                bd = q;
            }
        }
        let mut dd = bd as f64 * 0.1;
        if bd > -10 && bd < 10 {
            let (a2, b2, c2) = (vals[(bd + 9) as usize], vals[(bd + 10) as usize], vals[(bd + 11) as usize]);
            let dn = a2 - 2.0 * b2 + c2;
            if dn < 0.0 {
                dd += 0.1 * (0.5 * (a2 - c2) / dn).clamp(-0.5, 0.5);
            }
        }
        marks.push(if bv > 0.5 { p0 + dd } else { p0 });
    }
    marks
}

/// Separate the slow drift from the fast vibrato: a moving average exactly ONE vibrato period wide
/// removes that vibrato entirely (a sinusoid dies at 1/T, at any phase). Twice in a row (a triangle)
/// shrinks what is left from an unstable vibrato rate or a non-integer period to under 1%. At a note's
/// ends the window is SHIFTED in (its length stays one full period), not cut: cutting leaves vibrato
/// remains in about the first / last half period.
fn box_clamp(a: &[f64], l: f64) -> Vec<f64> {
    let n = a.len();
    let mut out = vec![0.0; n];
    let mut pre = vec![0.0; n + 1];
    for i in 0..n {
        pre[i + 1] = pre[i] + a[i];
    }
    let c = |x: f64| -> f64 {
        let i = (x.floor() as isize).clamp(0, n as isize - 1) as usize;
        pre[i] + (x.min(n as f64) - i as f64) * a[i]
    };
    let w = l.min(n as f64);
    for i in 0..n {
        let mut lo = i as f64 + 0.5 - w / 2.0;
        let mut hi = i as f64 + 0.5 + w / 2.0;
        if lo < 0.0 {
            hi -= lo;
            lo = 0.0;
        }
        if hi > n as f64 {
            lo -= hi - n as f64;
            hi = n as f64;
        }
        out[i] = (c(hi) - c(lo.max(0.0))) / (hi - lo.max(0.0)).max(1e-9);
    }
    out
}

/// The dominant vibrato rate in 3.5–8.5 Hz, from a Hann-windowed DFT of the pitch deviation; `None`
/// when there is no meaningful vibrato (under 3 cents) or the note is too short.
fn vib_period(dev: &[f64], fps: f64) -> Option<f64> {
    let n = dev.len();
    if (n as f64) < 0.3 * fps {
        return None;
    }
    let mu = dev.iter().sum::<f64>() / n as f64;
    let mut best_a = 0.0f64;
    let mut best_f = 0.0f64;
    for k in 0..=100 {
        let f = 3.5 + 0.05 * k as f64;
        let (mut re, mut im, mut ws) = (0.0f64, 0.0f64, 0.0f64);
        for i in 0..n {
            let w = 0.5 - 0.5 * (2.0 * PI * (i as f64 + 0.5) / n as f64).cos();
            let p = 2.0 * PI * f * i as f64 / fps;
            let r = (dev[i] - mu) * w;
            re += r * p.cos();
            im -= r * p.sin();
            ws += w;
        }
        let amp = 2.0 * (re * re + im * im).sqrt() / ws;
        if amp > best_a {
            best_a = amp;
            best_f = f;
        }
    }
    if best_a > 0.03 {
        Some(fps / best_f)
    } else {
        None
    }
}

fn slow_part(dev: &[f64], fps: f64) -> Vec<f64> {
    let t = vib_period(dev, fps).unwrap_or(0.2 * fps);
    box_clamp(&box_clamp(dev, t), t)
}

/// The shift curve (semitones) of one run of contiguous notes: the fixed part per note (smoothed in the
/// transition zone) plus the drift / vibrato correction per note. Shared by `render` and the display
/// (`shift_curve`) so the line drawn is what is heard.
struct GroupShift {
    gs: usize,
    sh: Vec<f64>,
    ab: Vec<f64>,
    aw: Vec<f64>,
}

fn group_shift(g: &[Note], f0: &[f32], hop: usize, sr: u32, r: Resolved) -> Option<GroupShift> {
    let gs = g[0].s;
    let ge = g[g.len() - 1].e;
    let l = ge - gs;
    if l < 2 {
        return None;
    }
    let fps = sr as f64 / hop as f64;
    let z = (((r.trans_ms / 1000.0 * sr as f64 / hop as f64).round() as usize).max(1)) | 1;
    let zh = (z - 1) / 2;
    let mut kern = vec![0.0f64; z];
    let mut ks = 0.0;
    for q in -(zh as isize)..=(zh as isize) {
        kern[(q + zh as isize) as usize] = 0.5 + 0.5 * (PI * q as f64 / (zh as f64 + 1.0)).cos();
        ks += kern[(q + zh as isize) as usize];
    }
    for q in 0..z {
        kern[q] /= ks;
    }
    let mut step = vec![0.0f64; l];
    let mut has = vec![false; l];
    let mut extra = vec![0.0f64; l];
    let mut mstep = vec![0.0f64; l];
    let mut rho_f = vec![1.0f64; l];
    // The join zone around each border between contiguous notes: the original pitch deviation there is
    // a GLIDE between notes, and the Transition knob decides how much of it stays (glide = 1 keeps it;
    // towards 0 it is dropped and the note change is set by the transition kernel). Full weight (1) for
    // ±45 ms so the whole glide (usually 30–100 ms) is removed, then a cosine fall to ±90 ms.
    let wz = ((0.09 * fps).round() as usize).max(zh + 1);
    let wp = ((wz as f64 / 2.0).round()) as usize;
    let mut jw: Option<Vec<f64>> = None;
    if r.glide < 1.0 {
        let mut jw2 = vec![0.0f64; l];
        for i in 1..g.len() {
            let jc = ((g[i - 1].e + g[i].s) as f64 / 2.0).round() as isize - gs as isize;
            for q in -(wz as isize)..=(wz as isize) {
                let f = jc + q;
                if f < 0 || f >= l as isize {
                    continue;
                }
                let d = q.unsigned_abs();
                let w = if d <= wp { 1.0 } else { 0.5 + 0.5 * (PI * (d - wp) as f64 / (wz - wp) as f64).cos() };
                if w > jw2[f as usize] {
                    jw2[f as usize] = w;
                }
            }
        }
        jw = Some(jw2);
    }
    for nt in g {
        let k = if nt.manual { 1.0 } else { r.center };
        for f in nt.s..nt.e {
            step[f - gs] = k * (nt.target - nt.midi);
            mstep[f - gs] = nt.midi;
            has[f - gs] = true;
        }
        let dk = nt.drift * r.variation;
        let vk = nt.vib * r.variation;
        for f in nt.s..nt.e {
            rho_f[f - gs] = r.glide * dk;
        }
        if dk != 1.0 || vk != 1.0 || jw.is_some() {
            let len = nt.e - nt.s;
            let mut dev = vec![0.0f64; len];
            for q in 0..len {
                let hz = f0[nt.s + q];
                dev[q] = if hz > 0.0 {
                    (midi_of(f64::from(hz)) - nt.midi).clamp(-5.0, 5.0)
                } else if q > 0 {
                    dev[q - 1]
                } else {
                    0.0
                };
            }
            let slow = slow_part(&dev, fps);
            for q in 0..len {
                let gf = nt.s + q - gs;
                let nrm = (dk - 1.0) * slow[q] + (vk - 1.0) * (dev[q] - slow[q]);
                let w = jw.as_ref().map(|j| j[gf]).unwrap_or(0.0);
                extra[gf] = if w > 0.0 {
                    (1.0 - w) * nrm + w * (r.glide * dk - 1.0) * dev[q]
                } else {
                    nrm
                };
            }
        }
    }
    for f in 1..l {
        if !has[f] {
            step[f] = step[f - 1];
            mstep[f] = mstep[f - 1];
        }
    }
    let smooth = |a: &[f64], f: usize| -> f64 {
        let mut v = 0.0;
        for q in -(zh as isize)..=(zh as isize) {
            let idx = (f as isize + q).clamp(0, l as isize - 1) as usize;
            v += kern[(q + zh as isize) as usize] * a[idx];
        }
        v
    };
    let mut sh = vec![0.0f64; l];
    for f in 0..l {
        sh[f] = smooth(&step, f) + extra[f];
        // The legato / sharp term: the original glide is only kept by rho; the rest is replaced by a
        // synthetic note change shaped by the transition kernel — the difference between the smoothed
        // and the sharp note centre (rho = 1 makes this term zero, the result as before).
        if let Some(j) = &jw {
            if j[f] > 0.0 && has[f] {
                sh[f] += j[f] * (1.0 - rho_f[f]) * (smooth(&mstep, f) - mstep[f]);
            }
        }
    }
    // A note whose variation is fully off (drift = vibrato = 0) has a result pitch ALREADY known without
    // the tracker: the note centre (smoothed in the transition zone). Using this absolute pitch (open
    // loop) instead of "the tracker F0 minus the tracker deviation" (closed loop) keeps tracker errors
    // from becoming jumps — at a word's start, in dark consonant frames, in gap-patched unvoiced frames,
    // or when the deviation is clipped at ±5 semitones.
    let mut ab = vec![0.0f64; l];
    let mut aw = vec![0.0f64; l];
    for nt in g {
        if nt.drift * r.variation == 0.0 && nt.vib * r.variation == 0.0 {
            for f in nt.s..nt.e {
                aw[f - gs] = 1.0;
            }
        }
    }
    for f in 1..l {
        if !has[f] {
            aw[f] = aw[f - 1];
        }
    }
    for f in 0..l {
        if aw[f] > 0.0 {
            ab[f] = smooth(&step, f) + mstep[f]
                + if let Some(j) = &jw {
                    if j[f] > 0.0 { j[f] * (1.0 - rho_f[f]) * (smooth(&mstep, f) - mstep[f]) } else { 0.0 }
                } else {
                    0.0
                };
        }
    }
    Some(GroupShift { gs, sh, ab, aw })
}

/// Notes that run on (a gap of at most 3 frames) render as one chain so the shift can move smoothly
/// across the border.
fn group_notes(notes: &[Note]) -> Vec<Vec<Note>> {
    let mut sorted = notes.to_vec();
    sorted.sort_by_key(|nt| nt.s);
    let mut groups: Vec<Vec<Note>> = Vec::new();
    for nt in sorted {
        if let Some(g) = groups.last_mut() {
            if nt.s.saturating_sub(g[g.len() - 1].e) <= 3 {
                g.push(nt);
                continue;
            }
        }
        groups.push(vec![nt]);
    }
    groups
}

/// The shift (semitones) per pitch-track frame, exactly as `render` applies it: the result pitch at
/// frame f is `midi(f0[f]) + curve[f]`. For drawing the result line.
pub fn shift_curve(track: &PitchTrack, notes: &[Note], ctl: Controls) -> Vec<f32> {
    let mut out = vec![0.0f32; track.f0.len()];
    let r = resolve_ctl(ctl);
    for g in group_notes(notes) {
        if let Some(gs) = group_shift(&g, &track.f0, track.hop, track.sr, r) {
            for f in 0..gs.sh.len() {
                let h = track.f0[gs.gs + f];
                out[gs.gs + f] = if h > 0.0 && gs.aw[f] > 0.0 {
                    ((1.0 - gs.aw[f]) * gs.sh[f] + gs.aw[f] * (gs.ab[f] - midi_of(f64::from(h)))) as f32
                } else {
                    gs.sh[f] as f32
                };
            }
        }
    }
    out
}

/// Render mono `x` with the notes' targets: the TD-PSOLA render of the source, the audio the correction
/// (and the drift / vibrato kept by `ctl`) makes. The length does not change.
pub fn render(x: &[f32], track: &PitchTrack, notes: &[Note], ctl: Controls) -> Vec<f32> {
    render_ms(x, track, notes, 12.0, ctl)
}

fn render_ms(x: &[f32], track: &PitchTrack, notes: &[Note], fade_ms: f64, ctl: Controls) -> Vec<f32> {
    let (sr, hop, f0) = (track.sr, track.hop, &track.f0);
    let n = x.len();
    let r = resolve_ctl(ctl);
    let fade = (((sr as f64 * fade_ms / 1000.0).round() as usize).max(2)) & !1;
    let hf = fade / 2;
    let mut acc = vec![0.0f32; n];
    let mut wsum = vec![0.0f32; n];
    let ramp = |u: f64| -> f64 {
        if u <= 0.0 {
            0.0
        } else if u >= 1.0 {
            1.0
        } else {
            0.5 - 0.5 * (PI * u).cos()
        }
    };
    for g in group_notes(notes) {
        let gs = g[0].s;
        let ge = g[g.len() - 1].e;
        let l = ge - gs;
        // 1) The shift curve (shared with the display through `group_shift`).
        let Some(gsh) = group_shift(&g, f0, hop, sr, r) else {
            continue;
        };
        let (sh, ab, aw) = (gsh.sh, gsh.ab, gsh.aw);
        // 2) The F0 in the group: unvoiced frames are filled by log interpolation so F(t) always exists.
        let mut fg = vec![0.0f64; l];
        let mut any = false;
        for f in 0..l {
            fg[f] = f64::from(f0[gs + f]);
            if fg[f] > 0.0 {
                any = true;
            }
        }
        if !any {
            continue;
        }
        for f in 0..l {
            if fg[f] > 0.0 {
                continue;
            }
            let mut p: isize = f as isize - 1;
            while p >= 0 && fg[p as usize] == 0.0 {
                p -= 1;
            }
            let mut q = f + 1;
            while q < l && fg[q] == 0.0 {
                q += 1;
            }
            if p >= 0 && q < l {
                fg[f] = (fg[p as usize].ln() + (fg[q].ln() - fg[p as usize].ln()) * (f - p as usize) as f64 / (q - p as usize) as f64).exp();
            } else {
                fg[f] = if p >= 0 { fg[p as usize] } else { fg[q] };
            }
        }
        let mut peak = 0.0f64;
        for f in 0..l {
            let v = if aw[f] > 0.0 {
                (1.0 - aw[f]) * sh[f] + aw[f] * (ab[f] - midi_of(fg[f]))
            } else {
                sh[f]
            };
            peak = peak.max(v.abs());
        }
        if peak < 0.005 {
            continue;
        }
        let at = |arr: &[f64], t: f64| -> f64 {
            let fp = (t / hop as f64 - gs as f64).clamp(0.0, (l - 1) as f64);
            let i0 = fp.floor() as usize;
            let i1 = (i0 + 1).min(l - 1);
            arr[i0] + (arr[i1] - arr[i0]) * (fp - i0 as f64)
        };
        let f_at = |t: f64| at(&fg, t);
        let s_at = |t: f64| at(&sh, t);
        let aw_at = |t: f64| at(&aw, t);
        let ab_at = |t: f64| at(&ab, t);
        let ls = ((gs as f64 - 0.5) * hop as f64).round() as isize;
        let le = ((ge as f64 - 0.5) * hop as f64).round() as isize;
        let a = (ls - hf as isize).max(0) as usize;
        let b = (le + hf as isize).min(n as isize) as usize;
        if b - a < 8 {
            continue;
        }
        // 3) The analysis pitch marks.
        let marks = epoch_marks(x, a, b, &f_at, sr);
        // 4) Synthesis: a two-period Hann grain around the nearest analysis mark, placed at the new
        // period's distance, at a fractional position (cubic interpolation).
        let mut y = vec![0.0f32; b - a];
        let mut ts = a as f64;
        let mut k = 0usize;
        while ts < b as f64 {
            while k + 1 < marks.len() && (marks[k + 1] - ts).abs() <= (marks[k] - ts).abs() {
                k += 1;
            }
            let mk = marks[k];
            let ta = sr as f64 / f_at(mk);
            let t_new = sr as f64 / hz_of((1.0 - aw_at(ts)) * (midi_of(f_at(ts)) + s_at(ts)) + aw_at(ts) * ab_at(ts));
            let half = (ta.round() as usize).max(2);
            let gain = t_new / ta;
            let c = ts.floor() as isize;
            let fr = ts - c as f64;
            for j in -(half as isize)..=(half as isize + 1) {
                let idx = c + j - a as isize;
                if idx < 0 || idx as usize >= y.len() {
                    continue;
                }
                let dt = j as f64 - fr;
                if dt <= -(half as f64) || dt >= half as f64 {
                    continue;
                }
                y[idx as usize] += (cubic(x, mk + dt) * (0.5 + 0.5 * (PI * dt / half as f64).cos()) * gain) as f32;
            }
            ts += t_new;
        }
        // 5) Mix into the output: the weight only rises / falls at the group's ends (inside a group
        // there are no more borders).
        for t in a..b {
            let w = ramp((t as f64 - (ls - hf as isize) as f64) / fade as f64)
                * ramp(((le + hf as isize) as f64 - t as f64) / fade as f64);
            acc[t] += y[t - a] * w as f32;
            wsum[t] += w as f32;
        }
    }
    let mut out = vec![0.0f32; n];
    for t in 0..n {
        let w = wsum[t].min(1.0);
        out[t] = x[t] * (1.0 - w) + acc[t];
    }
    out
}

/// The notes shifted by `semis` semitones (their targets; the sung pitch stays), for a harmony layer.
/// The targets are marked manual so `snap_targets` does not pull them back.
pub fn harmony_notes(notes: &[Note], semis: i32) -> Vec<Note> {
    notes
        .iter()
        .map(|nt| {
            let mut n = nt.clone();
            n.target += semis as f64;
            n.manual = true;
            n
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pitch;

    /// A sine at `hz` for `secs` (44.1 kHz, 0.5 amplitude, with 20 ms fades so the edges do not
    /// ring the tracker).
    fn sine(hz: f64, secs: f64) -> Vec<f32> {
        let rate = 44100usize;
        let n = (rate as f64 * secs) as usize;
        let fade = (rate as f64 * 0.02) as usize;
        (0..n)
            .map(|i| {
                let w = if i < fade {
                    i as f64 / fade as f64
                } else if i >= n - fade {
                    (n - i) as f64 / fade as f64
                } else {
                    1.0
                };
                (0.5 * w * (2.0 * PI * hz * i as f64 / rate as f64).sin()) as f32
            })
            .collect()
    }

    /// Two sines back to back, `secs` each.
    fn two_tones(hz1: f64, hz2: f64, secs: f64) -> Vec<f32> {
        let mut x = sine(hz1, secs);
        x.extend(sine(hz2, secs));
        x
    }

    #[test]
    fn a_sine_tracks_to_its_note() {
        let x = sine(440.0, 1.0);
        let (track, notes) = analyze(&x, 44100);
        assert_eq!(notes.len(), 1, "one note, got {notes:?}");
        assert!((notes[0].midi - 69.0).abs() < 0.1, "A4, got {}", notes[0].midi);
        assert!((notes[0].target - 69.0).abs() < 0.01, "snapped to A4, got {}", notes[0].target);
        assert!(track.frames() > 100, "a full curve");
        let voiced = track.f0.iter().filter(|&&f| f > 0.0).count();
        assert!(voiced as f64 / track.frames() as f64 > 0.9, "mostly voiced: {voiced}/{}", track.frames());
    }

    #[test]
    fn two_notes_segment() {
        let x = two_tones(440.0, 523.25, 0.6);
        let (_, notes) = analyze(&x, 44100);
        assert_eq!(notes.len(), 2, "two notes, got {notes:?}");
        assert!((notes[0].midi - 69.0).abs() < 0.15, "A4 first, got {}", notes[0].midi);
        assert!((notes[1].midi - 72.0).abs() < 0.15, "C5 second, got {}", notes[1].midi);
        assert_eq!(notes[0].target as i32, 69);
        assert_eq!(notes[1].target as i32, 72);
    }

    /// A sung phrase, as a voice (not a lab sine): harmonics, 5.5 Hz vibrato, syllable gaps and
    /// breath-level noise between syllables. The segmentation must still find the notes — a real
    /// acapella (v0.13.14) showed its pitch curve but no note blocks at all.
    fn vocal(notes: &[(f64, f64)]) -> Vec<f32> {
        let rate = 44100usize;
        let mut x: Vec<f32> = Vec::new();
        for &(midi, secs) in notes {
            let f0 = 440.0 * 2f64.powf((midi - 69.0) / 12.0);
            let n = (rate as f64 * secs) as usize;
            let fade = (rate as f64 * 0.03) as usize;
            // The phase is the integral of the (vibrato-varying) frequency: `f * t` would
            // chirp the pitch by `t * f'(t)` (up to ~120 Hz mid-note) and is not a vibrato.
            let mut phase = 0.0f64;
            for i in 0..n {
                let t = i as f64 / rate as f64;
                // Vibrato: +/-0.4 semitones at 5.5 Hz.
                let vib = 0.4 * (2.0 * PI * 5.5 * t).sin();
                let f = f0 * 2f64.powf(vib / 12.0);
                phase += 2.0 * PI * f / rate as f64;
                let mut s = 0.0;
                for (h, a) in [(1.0, 1.0), (2.0, 0.5), (3.0, 0.28), (4.0, 0.14)] {
                    s += a * (h * phase).sin();
                }
                let w = if i < fade { i as f64 / fade as f64 } else if i >= n - fade { (n - i) as f64 / fade as f64 } else { 1.0 };
                x.push((0.32 * w * s) as f32);
            }
            // A breath gap between syllables (120 ms of near-silence with faint noise).
            let gap = (rate as f64 * 0.12) as usize;
            let mut seed = 1234567u32;
            for _ in 0..gap {
                seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
                let nz = ((seed >> 16) as f32 / 32768.0 - 1.0) * 0.004;
                x.push(nz);
            }
        }
        x
    }

    #[test]
    fn a_sung_phrase_segments_into_notes() {
        let x = vocal(&[(69.0, 0.7), (72.0, 0.7), (76.0, 0.7)]);
        let (track, notes) = analyze(&x, 44100);
        let voiced = track.f0.iter().filter(|&&f| f > 0.0).count();
        assert!(voiced as f64 / track.frames() as f64 > 0.5, "mostly voiced: {voiced}/{}", track.frames());
        assert_eq!(notes.len(), 3, "three sung notes, got {notes:?}");
        assert!((notes[0].midi - 69.0).abs() < 0.3, "A4 first, got {}", notes[0].midi);
        assert!((notes[1].midi - 72.0).abs() < 0.3, "C5 second, got {}", notes[1].midi);
        assert!((notes[2].midi - 76.0).abs() < 0.3, "E5 third, got {}", notes[2].midi);
    }

    /// Diagnostic (run with --nocapture): where do the notes die on a realistic vocal?
    /// Prints the voiced share, the longest voiced run, the f0 midi range, and every note found.
    #[test]
    fn vocal_segmentation_diag() {
        let x = vocal(&[(69.0, 0.7), (72.0, 0.7), (76.0, 0.7)]);
        let (track, notes) = analyze(&x, 44100);
        let frames = track.frames();
        let voiced = track.f0.iter().filter(|&&f| f > 0.0).count();
        let mut longest = 0usize;
        let mut run = 0usize;
        for &f in track.f0.iter() {
            if f > 0.0 {
                run += 1;
                longest = longest.max(run);
            } else {
                run = 0;
            }
        }
        let midis: Vec<f64> = track.f0.iter().filter(|&&f| f > 0.0).map(|&f| 69.0 + 12.0 * (f64::from(f) / 440.0).log2()).collect();
        let (lo, hi) = midis.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &m| (a.min(m), b.max(m)));
        eprintln!("DIAG frames={frames} voiced={voiced} ({:.0}%) longest_run={longest} frames f0_midi=[{lo:.1},{hi:.1}] notes={}", 100.0 * voiced as f64 / frames as f64, notes.len());
        for n in &notes {
            eprintln!("DIAG note midi={:.2} target={:.1} frames {}..{} ({:.0} ms)", n.midi, n.target, n.s, n.e, (n.e - n.s) as f64 * 5.8);
        }
    }

    /// The fallback itself: a hand-built track with two voiced runs gives two notes at the
    /// runs' median pitches, and a 3-frame blip is ignored.
    #[test]
    fn fallback_notes_from_voiced_runs() {
        let mut f0 = vec![0.0f32; 3];
        f0.extend([440.0; 20]);
        f0.extend([0.0; 5]);
        f0.extend([523.25; 20]);
        f0.extend([0.0; 3]);
        f0.extend([440.0; 3]);
        let n = f0.len();
        let track = PitchTrack { sr: 44100, hop: 256, f0, rms: vec![0.5; n], env: vec![0.5; n] };
        let notes = fallback_notes(&track);
        assert_eq!(notes.len(), 2, "two voiced runs, got {notes:?}");
        assert!((notes[0].midi - 69.0).abs() < 0.01, "A4 first, got {}", notes[0].midi);
        assert!((notes[1].midi - 72.0).abs() < 0.01, "C5 second, got {}", notes[1].midi);
        assert_eq!((notes[0].s, notes[0].e), (3, 23));
        assert_eq!((notes[1].s, notes[1].e), (28, 48));
    }

    /// Short pitch bursts defeat the segmentation (each run is under its minimum length) but
    /// the analysis must still return notes: the dialog must never come up empty on pitched
    /// audio. 40 ms bursts of A4/C5, 40 ms apart.
    #[test]
    fn short_bursts_still_give_notes() {
        let rate = 44100usize;
        let mut x = Vec::new();
        for k in 0..8 {
            let hz = if k % 2 == 0 { 440.0 } else { 523.25 };
            x.extend(sine(hz, 0.04));
            x.extend(vec![0.0f32; (rate as f64 * 0.04) as usize]);
        }
        let (track, notes) = analyze(&x, 44100);
        assert!(!track.f0.iter().all(|&f| f == 0.0), "the tracker hears the bursts");
        assert_eq!(notes.len(), 8, "one note per burst, got {notes:?}");
        for (k, n) in notes.iter().enumerate() {
            let want = if k % 2 == 0 { 69.0 } else { 72.0 };
            assert!((n.midi - want).abs() < 0.5, "burst {k} is {want}, got {}", n.midi);
        }
    }

    /// The pitch of `y` (Hz) from YIN on a middle frame.
    fn measured_pitch(y: &[f32], rate: u32) -> Option<f64> {
        let mid = y.len() / 2;
        let frame = ((rate as f64 * 0.0464).round() as usize).max(8);
        pitch::yin(&y[mid - frame / 2..mid + frame / 2], rate)
    }

    #[test]
    fn render_shifts_the_pitch_up_two_semitones() {
        let x = sine(440.0, 1.0);
        let (track, mut notes) = analyze(&x, 44100);
        assert_eq!(notes.len(), 1);
        notes[0].target = 71.0;
        notes[0].manual = true;
        let y = render(&x, &track, &notes, Controls::default());
        assert_eq!(y.len(), x.len(), "the length does not change");
        let f = measured_pitch(&y, 44100).expect("a pitch in the render");
        let want = 440.0 * 2f64.powf(2.0 / 12.0);
        assert!((f - want).abs() / want < 0.02, "shifted to B4 ({want:.1} Hz), got {f:.1}");
    }

    #[test]
    fn render_without_a_shift_keeps_the_sound() {
        let x = sine(440.0, 1.0);
        let (track, notes) = analyze(&x, 44100);
        let y = render(&x, &track, &notes, Controls::default());
        assert_eq!(y.len(), x.len());
        for (i, (&a, &b)) in x.iter().zip(y.iter()).enumerate() {
            assert!((a - b).abs() < 1e-6, "sample {i} differs: {a} vs {b}");
        }
    }

    #[test]
    fn harmony_shifts_the_targets() {
        let x = two_tones(440.0, 523.25, 0.6);
        let (_, notes) = analyze(&x, 44100);
        let harm = harmony_notes(&notes, 7);
        assert_eq!(harm.len(), 2);
        assert_eq!(harm[0].target, 76.0);
        assert_eq!(harm[1].target, 79.0);
        assert_eq!(harm[0].midi, notes[0].midi, "the sung pitch stays");
        assert!(harm.iter().all(|n| n.manual), "manual so snap leaves them alone");
        // And the harmony actually renders a fifth higher.
        let (track, _) = analyze(&x, 44100);
        let y = render(&x, &track, &harm, Controls::default());
        let f = measured_pitch(&y, 44100).expect("a pitch in the harmony");
        let want = 440.0 * 2f64.powf(7.0 / 12.0);
        assert!((f - want).abs() / want < 0.02, "a fifth up ({want:.1} Hz), got {f:.1}");
    }

    #[test]
    fn shift_curve_matches_the_render() {
        let x = sine(440.0, 1.0);
        let (track, mut notes) = analyze(&x, 44100);
        notes[0].target = 71.0;
        notes[0].manual = true;
        let curve = shift_curve(&track, &notes, Controls::default());
        assert_eq!(curve.len(), track.frames());
        let mid = track.frames() / 2;
        assert!((f64::from(curve[mid]) - 2.0).abs() < 0.2, "the curve says +2 semitones, got {}", curve[mid]);
    }
}
