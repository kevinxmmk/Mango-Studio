// Copyright (C) 2026 apikun
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! Mango Harmor: an additive synthesizer with a vocal resynthesis mode, as a
//! VST3 / CLAP plugin (nih-plug) — the plugin side of the Harmor workflow:
//! a vocal sample is loaded, analysed into a spectrogram ("image"), and its
//! pitch is played from the piano roll.
//!
//! No custom editor: on Android the host shows the generic parameter list
//! (capped at 80% of the work area since v0.13.44), and every control —
//! including the vocal sample picker — is a named parameter there. On desktop
//! the host's generic UI opens instead.

mod analyze;
mod dsp;
mod fft;
mod params;

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use nih_plug::prelude::*;
use os_engine::sample;
use os_engine::sample::Sample;

use dsp::{volume_env, Block, Engine};
use params::{HarmorParams, MAX_VOCAL_FILES};

pub use analyze::{analyze, VocalImage};
pub use params::{patch, preset_name, COUNT};

/// The block's settings, resolved from the preset patch plus the offsets.
fn block(p: &HarmorParams, bend: f64) -> Block {
    let v = |i: usize| p.v(i) as f64;
    let patch = patch(p.v(params::PRESET) as usize);
    // Offsets sit on top of the preset patch (flex-style: the preset is the patch, the knobs are offsets).
    let shape = (patch.shape + v(params::SHAPE_STEP) as i32).clamp(0, 5);
    let tilt = (patch.tilt as f64 + v(params::TILT)).clamp(-100.0, 100.0);
    let part_mix = (patch.part_mix as f64 + v(params::PART_MIX)).clamp(0.0, 100.0);
    let prism = (patch.prism as f64 + v(params::PRISM)).clamp(-100.0, 100.0);
    let harm_mix = (patch.harm_mix as f64 + v(params::HARM_MIX)).clamp(0.0, 100.0);
    let harm_interval = (patch.harm_interval as f64 + v(params::HARM_INTERVAL)).clamp(-12.0, 12.0);
    let pluck = (patch.pluck as f64 + v(params::PLUCK)).clamp(0.0, 100.0);    let ph_rate = (patch.ph_rate as f64 + v(params::PH_RATE)).clamp(-100.0, 100.0);
    let ph_depth = (patch.ph_depth as f64 + v(params::PH_DEPTH)).clamp(0.0, 100.0);
    let ph_mix = (patch.ph_mix as f64 + v(params::PH_MIX)).clamp(0.0, 100.0);
    let filter_type = (patch.filter_type + v(params::FILTER_STEP) as i32).clamp(0, 2);
    let cutoff = (patch.cutoff as f64 + v(params::CUTOFF)).clamp(0.0, 100.0);
    let resonance = (patch.resonance as f64 + v(params::RESONANCE)).clamp(0.0, 100.0);
    let eq_low = (patch.eq_low as f64 + v(params::EQ_LOW)).clamp(-100.0, 100.0);
    let eq_high = (patch.eq_high as f64 + v(params::EQ_HIGH)).clamp(-100.0, 100.0);
    let attack = (patch.attack as f64 + v(params::ATTACK)).clamp(0.0, 100.0);
    let decay = (patch.decay as f64 + v(params::DECAY)).clamp(0.0, 100.0);
    let sustain = (patch.sustain as f64 + v(params::SUSTAIN)).clamp(0.0, 100.0);
    let release = (patch.release as f64 + v(params::RELEASE)).clamp(0.0, 100.0);
    let unison = ((patch.unison + v(params::UNISON_STEP) as i32).clamp(1, 4)) as usize;
    let unison_detune = (patch.unison_detune as f64 + v(params::UNISON_DETUNE)).clamp(0.0, 100.0);
    Block {
        shape,
        tilt,
        part_mix,
        prism,
        harm_mix: harm_mix / 100.0,
        harm_interval,
        pluck: pluck / 100.0,
        ph_rate,
        ph_depth: ph_depth / 100.0,
        ph_mix: ph_mix / 100.0,
        filter_type,
        cutoff,
        resonance,
        eq_low,
        eq_high,
        env: volume_env(attack, decay, sustain, release),
        unison,
        unison_detune,
        vib_rate: 0.5 * 2f64.powf((patch.vib_rate as f64 + v(params::VIB_RATE)).clamp(-100.0, 100.0) / 100.0 * 4.6),
        vib_depth: (patch.vib_depth as f64 + v(params::VIB_DEPTH)).clamp(0.0, 100.0),
        volume: v(params::VOLUME) / 100.0,
        vocal_mode: v(params::VOCAL_MODE) > 0.0,
        vocal_loop: v(params::VOCAL_LOOP) > 0.0,
        bend,
    }
}

/// Scan the host's sample folders for vocal files (wav/mp3/flac/ogg).
fn scan_vocal_files(params: &HarmorParams) {
    let folders = sample::search_folders();
    let mut files: Vec<PathBuf> = Vec::new();
    for folder in folders {
        if let Ok(rd) = std::fs::read_dir(&folder) {
            for entry in rd.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                if ["wav", "mp3", "flac", "ogg", "aif", "aiff"].contains(&ext.as_str()) {
                    files.push(path);
                }
            }
        }
    }
    files.sort();
    files.truncate(MAX_VOCAL_FILES);
    if let Ok(mut f) = params.files.lock() {
        *f = files;
    }
}

/// The vocal file the plugin currently plays, by path.
fn loaded_path(params: &HarmorParams) -> String {
    params.sample_path.read().map(|p| p.clone()).unwrap_or_default()
}

pub struct MangoHarmor {
    params: Arc<HarmorParams>,
    engine: Engine,
    bend: f64,
    /// The vocal file index the engine last loaded (-1 = none).
    loaded_file: i32,
    /// The engine's vocal image version (bumped on every new analysis).
    vocal_version: u64,
    /// The host told us a note is sounding (used by the editor; kept for the host's generic UI).
    sounding: [AtomicBool; 128],
}

impl Default for MangoHarmor {
    fn default() -> Self {
        MangoHarmor {
            params: Arc::new(HarmorParams::default()),
            engine: Engine::new(48000.0),
            bend: 0.0,
            loaded_file: -1,
            vocal_version: 0,
            sounding: std::array::from_fn(|_| AtomicBool::new(false)),
        }
    }
}

impl MangoHarmor {
    fn publish_sounding(&self) {
        let bits: [bool; 128] = std::array::from_fn(|k| self.engine.sounding().any(|key| key as usize == k));
        for (a, b) in self.sounding.iter().zip(bits) {
            a.store(b, Ordering::Relaxed);
        }
    }

    /// Load and analyse the vocal file at `index` (0 = none). Runs synchronously:
    /// switching samples drops the audio briefly.
    fn load_vocal(&mut self, index: i32) {
        if index <= 0 {
            self.engine.vocal = None;
            self.engine.vocal_version = self.engine.vocal_version.wrapping_add(1);
            self.loaded_file = 0;
            if let Ok(mut p) = self.params.sample_path.write() {
                p.clear();
            }
            return;
        }
        let path = {
            let files = self.params.files.lock().map(|f| f.clone()).unwrap_or_default();
            files.get((index - 1) as usize).cloned()
        };
        let Some(path) = path else {
            return;
        };
        let path_str = path.to_string_lossy().into_owned();
        match sample::load_shared(&path) {
            Ok(shared) => {
                let mono: Vec<f32> = match shared.as_ref() {
                    Sample { left, right, .. } => {
                        let n = left.len().min(right.len());
                        (0..n).map(|i| (left[i] + right[i]) * 0.5).collect()
                    }
                };
                let rate = shared.rate;
                match analyze(&mono, rate) {
                    Some(img) => {
                        self.engine.vocal = Some(Arc::new(img));
                        self.engine.vocal_version = self.engine.vocal_version.wrapping_add(1);
                        self.loaded_file = index;
                        if let Ok(mut p) = self.params.sample_path.write() {
                            *p = path_str;
                        }
                    }
                    None => {
                        nih_log!("Mango Harmor: vocal sample too short or silent: {path_str}");
                    }
                }
            }
            Err(e) => {
                nih_log!("Mango Harmor: cannot load vocal sample {path_str}: {e}");
            }
        }
    }

    /// The vocal file the parameters name, (re)loaded when it changed.
    fn take_vocal(&mut self) {
        let idx = self.params.v(params::VOCAL_FILE);
        if idx != self.loaded_file {
            self.load_vocal(idx);
        }
    }
}

impl Plugin for MangoHarmor {
    const NAME: &'static str = "Mango Harmor";
    const VENDOR: &'static str = "Mango Studio";
    const URL: &'static str = "";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[AudioIOLayout {
        main_input_channels: None,
        main_output_channels: NonZeroU32::new(2),
        ..AudioIOLayout::const_default()
    }];
    const MIDI_INPUT: MidiConfig = MidiConfig::MidiCCs;
    const SAMPLE_ACCURATE_AUTOMATION: bool = false;

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    /// No custom editor: the host's generic parameter list is the UI (Android shows the docked list).
    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        None
    }

    fn initialize(&mut self, _layout: &AudioIOLayout, config: &BufferConfig, _ctx: &mut impl InitContext<Self>) -> bool {
        self.engine.set_rate(config.sample_rate);
        scan_vocal_files(&self.params);
        // A restored state names a vocal sample: resolve it to the scanned list, or load it by path.
        let path = loaded_path(&self.params);
        if !path.is_empty() {
            let idx = {
                let files = self.params.files.lock().map(|f| f.clone()).unwrap_or_default();
                files.iter().position(|f| f.to_string_lossy() == path).map(|i| (i + 1) as i32)
            };
            match idx {
                Some(i) => self.load_vocal(i),
                None => {
                    // The file is not in the scanned folders (moved or renamed): load it by path.
                    if let Ok(shared) = sample::load_shared(std::path::Path::new(&path)) {
                        let mono: Vec<f32> = {
                            let Sample { left, right, .. } = shared.as_ref();
                            let n = left.len().min(right.len());
                            (0..n).map(|i| (left[i] + right[i]) * 0.5).collect()
                        };
                        let rate = shared.rate;
                        if let Some(img) = analyze(&mono, rate) {
                            self.engine.vocal = Some(Arc::new(img));
                            self.engine.vocal_version = self.engine.vocal_version.wrapping_add(1);
                            self.loaded_file = -2; // loaded by path, not by index
                        }
                    }
                }
            }
        }
        self.vocal_version = self.engine.vocal_version;
        true
    }

    fn reset(&mut self) {
        self.engine.reset();
        self.publish_sounding();
    }

    fn process(&mut self, buffer: &mut Buffer, _aux: &mut AuxiliaryBuffers, ctx: &mut impl ProcessContext<Self>) -> ProcessStatus {
        self.take_vocal();
        let mut blk = block(&self.params, self.bend);
        let len = buffer.samples();
        let out = buffer.as_slice();
        for ch in out.iter_mut() {
            ch.fill(0.0);
        }
        if out.len() < 2 {
            return ProcessStatus::Normal;
        }
        let mut at = 0;
        while let Some(ev) = ctx.next_event() {
            let t = (ev.timing() as usize).min(len);
            if t > at {
                let (left, right) = out.split_at_mut(1);
                self.engine.render(&mut left[0][at..t], &mut right[0][at..t], &blk);
                at = t;
            }
            match ev {
                NoteEvent::NoteOn { note, velocity, voice_id, .. } => self.engine.host_note_on(note, velocity, voice_id),
                NoteEvent::NoteOff { note, voice_id, .. } => self.engine.note_off_id(note, voice_id),
                NoteEvent::Choke { note, .. } => self.engine.choke(note),
                // Portamento and slide notes (spec: audio/channel-voices.md): the host's tuning of a key's voices.
                NoteEvent::PolyTuning { note, voice_id, tuning, .. } => self.engine.tune(note, voice_id, f64::from(tuning)),
                NoteEvent::MidiPitchBend { value, .. } => {
                    // ±2 semitones, as Lemon Sampler.
                    self.bend = f64::from(value * 2.0 - 1.0) * 200.0;
                    blk.bend = self.bend;
                }
                NoteEvent::MidiCC { cc: 120 | 123, .. } => self.engine.all_off(),
                _ => {}
            }
        }
        if at < len {
            let (left, right) = out.split_at_mut(1);
            self.engine.render(&mut left[0][at..len], &mut right[0][at..len], &blk);
        }
        // Voice ends go back to the host, at the end of the block (spec: audio/voices.md §4).
        let last = (len as u32).saturating_sub(1);
        for (note, voice_id) in self.engine.take_ended() {
            ctx.send_event(NoteEvent::VoiceTerminated { timing: last, voice_id, channel: 0, note });
        }
        self.publish_sounding();
        if self.engine.has_voices() { ProcessStatus::KeepAlive } else { ProcessStatus::Normal }
    }
}

impl ClapPlugin for MangoHarmor {
    const CLAP_ID: &'static str = "org.openstudio.mango-harmor";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("Mango Studio's additive synthesizer with vocal resynthesis");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[ClapFeature::Instrument, ClapFeature::Synthesizer, ClapFeature::Stereo];
}

impl Vst3Plugin for MangoHarmor {
    const VST3_CLASS_ID: [u8; 16] = *b"MangoStudioHarmo";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] = &[Vst3SubCategory::Instrument, Vst3SubCategory::Synth];
}

// Built as a plugin module: the C entry points hosts look for. Linked into Mango Studio (`linked` feature): only the
// symbol-free table, so several Lemon plugins fit in one program (spec: plugins/plugin-formats.md).
#[cfg(not(feature = "linked"))]
nih_export_clap!(MangoHarmor);
#[cfg(not(feature = "linked"))]
nih_export_vst3!(MangoHarmor);
os_plugkit::linked_clap_entry!(MangoHarmor);

#[cfg(test)]
mod tests {
    use super::*;
    use nih_plug::prelude::Params;

    #[test]
    fn sample_path_round_trip() {
        // The vocal sample's path survives a state save/load (spec: plugins/plugin-formats.md).
        // (nih-plug exposes no setter for param values — ParamMut is pub(crate) — so the preset and
        // vocal-mode values are covered by the default-params test below and the dsp preset tests.)
        let p = HarmorParams::default();
        if let Ok(mut sp) = p.sample_path.write() {
            *sp = "/user/Sounds/vocal.wav".to_string();
        }
        let json = p.serialize_fields();
        let q = HarmorParams::default();
        q.deserialize_fields(&json);
        assert_eq!(loaded_path(&q), "/user/Sounds/vocal.wav");
    }

    #[test]
    fn block_resolves_default_preset() {
        // Defaults: preset 0 (Deep Bass: shape 3 saw, cutoff 25, resonance 30), all offsets 0, volume 80, synth mode.
        let p = HarmorParams::default();
        let b = block(&p, 0.0);
        assert_eq!(b.shape, 3);
        assert!((b.cutoff - 25.0).abs() < 1e-6, "cutoff {}", b.cutoff);
        assert!(!b.vocal_mode);
        assert!((b.volume - 0.8).abs() < 1e-6, "volume {}", b.volume);
    }
}
