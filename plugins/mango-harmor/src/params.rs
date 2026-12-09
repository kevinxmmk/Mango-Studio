// Copyright (C) 2026 apikun
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! Mango Harmor parameters, factory presets and saved state.
//!
//! The sound is a factory preset's patch plus the section controls, which are
//! offsets over it (the plugin cannot write its own parameters back, so a
//! preset is a patch the engine reads, and every section knob lands on top of
//! it — the Mango Flex pattern). `preset` picks the patch; `volume`,
//! `vocal_mode`, `vocal_file` and `vocal_loop` are direct controls the presets
//! never touch. The vocal sample's file is persisted as `sample-path`, the same
//! field as Lemon Sampler's and Mango Trio's.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

use nih_plug::prelude::*;

/// Parameter count.
pub const COUNT: usize = 28;
/// Parameter indices.
pub const PRESET: usize = 0;
pub const SHAPE_STEP: usize = 1;
pub const TILT: usize = 2;
pub const PART_MIX: usize = 3;
pub const PRISM: usize = 4;
pub const HARM_MIX: usize = 5;
pub const HARM_INTERVAL: usize = 6;
pub const PLUCK: usize = 7;
pub const PH_RATE: usize = 8;
pub const PH_DEPTH: usize = 9;
pub const PH_MIX: usize = 10;
pub const FILTER_STEP: usize = 11;
pub const CUTOFF: usize = 12;
pub const RESONANCE: usize = 13;
pub const EQ_LOW: usize = 14;
pub const EQ_HIGH: usize = 15;
pub const ATTACK: usize = 16;
pub const DECAY: usize = 17;
pub const SUSTAIN: usize = 18;
pub const RELEASE: usize = 19;
pub const UNISON_STEP: usize = 20;
pub const UNISON_DETUNE: usize = 21;
pub const VIB_RATE: usize = 22;
pub const VIB_DEPTH: usize = 23;
pub const VOLUME: usize = 24;
pub const VOCAL_MODE: usize = 25;
pub const VOCAL_FILE: usize = 26;
pub const VOCAL_LOOP: usize = 27;

/// Timbre shapes (Harmor's Timbre is a harmonic profile; these are its presets).
pub const SHAPES: [&str; 6] = ["Sine", "Triangle", "Square", "Saw", "Soft saw", "Noise"];
/// Filter types: 0 off, 1 low pass, 2 high pass.
pub const FILTERS: [&str; 3] = ["Off", "Low pass", "High pass"];

/// How a parameter's value reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Text {
    /// Signed percent offset over the preset.
    Pct,
    /// Signed semitones.
    Semis,
    /// Signed steps.
    Steps,
    OnOff,
    Preset,
    /// The vocal file's name (or "None").
    File,
    /// Plain 0..100.
    Plain,
}

/// One parameter: id, name, stored range, default, text.
#[derive(Clone, Debug)]
pub struct Def {
    pub id: String,
    pub name: String,
    pub min: i32,
    pub max: i32,
    pub default: i32,
    pub text: Text,
}

/// A factory preset's patch: the section values (0..100 unless noted).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Patch {
    pub shape: i32,         // 0..5 (SHAPES)
    pub tilt: i32,          // -100..100
    pub part_mix: i32,      // 0..100
    pub prism: i32,         // -100..100
    pub harm_mix: i32,      // 0..100
    pub harm_interval: i32, // -12..12 semitones
    pub pluck: i32,         // 0..100
    pub ph_rate: i32,       // 0..100
    pub ph_depth: i32,      // 0..100
    pub ph_mix: i32,        // 0..100
    pub filter_type: i32,   // 0..2 (FILTERS)
    pub cutoff: i32,        // 0..100
    pub resonance: i32,     // 0..100
    pub eq_low: i32,        // -100..100
    pub eq_high: i32,       // -100..100
    pub attack: i32,        // 0..100
    pub decay: i32,         // 0..100
    pub sustain: i32,       // 0..100
    pub release: i32,       // 0..100
    pub unison: i32,        // 1..4
    pub unison_detune: i32, // 0..100
    pub vib_rate: i32,      // 0..100
    pub vib_depth: i32,     // 0..100
}

/// The factory presets (name, patch).
pub const PRESET_COUNT: usize = 12;

pub fn preset_name(index: usize) -> &'static str {
    const NAMES: [&str; PRESET_COUNT] = [
        "Deep Bass", "Sub Bass", "Pluck Keys", "Soft Pad", "Bright Lead", "Acid", "Bell", "Choir", "Dark Drone",
        "Funk Pluck", "Harmor Strings", "Vocal Pad",
    ];
    NAMES[index.min(PRESET_COUNT - 1)]
}

pub fn patch(index: usize) -> Patch {
    // (shape, tilt, part_mix, prism, harm_mix, harm_interval, pluck, ph_rate, ph_depth, ph_mix,
    //  filter_type, cutoff, resonance, eq_low, eq_high, attack, decay, sustain, release,
    //  unison, unison_detune, vib_rate, vib_depth)
    const P: [[i32; 23]; PRESET_COUNT] = [
        [3, 40, 30, 0, 0, 0, 40, 0, 0, 0, 1, 25, 30, 0, 0, 5, 30, 70, 20, 1, 0, 0, 0],
        [1, 60, 0, 0, 0, 0, 0, 0, 0, 0, 1, 20, 10, 0, 0, 5, 20, 85, 15, 1, 0, 0, 0],
        [2, 0, 50, 20, 20, 12, 80, 0, 0, 0, 1, 60, 20, 0, 0, 0, 45, 0, 25, 1, 0, 0, 0],
        [3, 20, 50, 10, 15, 7, 0, 20, 40, 30, 1, 55, 15, 0, 0, 60, 40, 80, 60, 4, 25, 30, 15],
        [3, -30, 40, 30, 25, 12, 20, 0, 0, 0, 1, 80, 40, 0, 0, 5, 25, 75, 30, 2, 15, 40, 20],
        [2, 10, 0, 0, 0, 0, 60, 0, 0, 0, 1, 35, 75, 0, 0, 0, 30, 20, 15, 1, 0, 0, 0],
        [0, 0, 50, 60, 30, 19, 70, 0, 0, 0, 0, 50, 0, 0, 0, 0, 60, 0, 40, 1, 0, 0, 0],
        [3, 30, 60, 15, 40, 12, 0, 0, 0, 40, 1, 65, 10, 0, 0, 40, 30, 85, 50, 4, 30, 35, 25],
        [3, 60, 70, -20, 20, -12, 0, 0, 0, 0, 1, 30, 20, 0, 0, 70, 30, 90, 70, 3, 20, 0, 0],
        [2, -10, 0, 0, 0, 0, 85, 0, 0, 0, 1, 70, 35, 0, 0, 0, 35, 0, 20, 1, 0, 0, 0],
        [3, 10, 50, 5, 10, 7, 0, 0, 0, 0, 1, 60, 10, 0, 0, 50, 40, 85, 55, 4, 35, 25, 10],
        [1, 20, 50, 25, 35, 12, 0, 0, 0, 35, 1, 70, 10, 0, 0, 55, 35, 85, 60, 3, 25, 30, 20],
    ];
    let p = P[index.min(PRESET_COUNT - 1)];
    Patch {
        shape: p[0],
        tilt: p[1],
        part_mix: p[2],
        prism: p[3],
        harm_mix: p[4],
        harm_interval: p[5],
        pluck: p[6],
        ph_rate: p[7],
        ph_depth: p[8],
        ph_mix: p[9],
        filter_type: p[10],
        cutoff: p[11],
        resonance: p[12],
        eq_low: p[13],
        eq_high: p[14],
        attack: p[15],
        decay: p[16],
        sustain: p[17],
        release: p[18],
        unison: p[19],
        unison_detune: p[20],
        vib_rate: p[21],
        vib_depth: p[22],
    }
}

/// The parameter table, in order.
pub fn defs() -> Vec<Def> {
    let d = |id: &str, name: &str, min: i32, max: i32, default: i32, text: Text| Def {
        id: id.into(),
        name: name.into(),
        min,
        max,
        default,
        text,
    };
    vec![
        d("preset", "Preset", 0, PRESET_COUNT as i32 - 1, 0, Text::Preset),
        d("shape_step", "Timbre shape step", -2, 2, 0, Text::Steps),
        d("tilt", "Timbre tilt", -100, 100, 0, Text::Pct),
        d("part_mix", "Part A/B mix", -100, 100, 0, Text::Pct),
        d("prism", "Prism", -100, 100, 0, Text::Pct),
        d("harm_mix", "Harmonizer mix", -100, 100, 0, Text::Pct),
        d("harm_interval", "Harmonizer interval", -12, 12, 0, Text::Semis),
        d("pluck", "Pluck", -100, 100, 0, Text::Pct),
        d("ph_rate", "Phaser rate", -100, 100, 0, Text::Pct),
        d("ph_depth", "Phaser depth", -100, 100, 0, Text::Pct),
        d("ph_mix", "Phaser mix", -100, 100, 0, Text::Pct),
        d("filter_step", "Filter type step", -1, 1, 0, Text::Steps),
        d("cutoff", "Filter cutoff", -100, 100, 0, Text::Pct),
        d("resonance", "Filter resonance", -100, 100, 0, Text::Pct),
        d("eq_low", "EQ low", -100, 100, 0, Text::Pct),
        d("eq_high", "EQ high", -100, 100, 0, Text::Pct),
        d("attack", "Attack", -100, 100, 0, Text::Pct),
        d("decay", "Decay", -100, 100, 0, Text::Pct),
        d("sustain", "Sustain", -100, 100, 0, Text::Pct),
        d("release", "Release", -100, 100, 0, Text::Pct),
        d("unison_step", "Unison voices step", -3, 3, 0, Text::Steps),
        d("unison_detune", "Unison detune", -100, 100, 0, Text::Pct),
        d("vib_rate", "Vibrato rate", -100, 100, 0, Text::Pct),
        d("vib_depth", "Vibrato depth", -100, 100, 0, Text::Pct),
        d("volume", "Volume", 0, 100, 80, Text::Plain),
        d("vocal_mode", "Vocal mode", 0, 1, 0, Text::OnOff),
        d("vocal_file", "Vocal sample", 0, 127, 0, Text::File),
        d("vocal_loop", "Vocal loop", 0, 1, 1, Text::OnOff),
    ]
}

fn plural(v: i32, one: &str, many: &str) -> String {
    let sign = if v >= 0 { "+" } else { "" };
    format!("{sign}{v} {}", if v.abs() <= 1 { one } else { many })
}

/// A parameter's value text (not the file one: that needs the file list).
pub fn value_text(t: Text, v: i32) -> String {
    match t {
        Text::Pct => {
            let sign = if v >= 0 { "+" } else { "" };
            format!("{sign}{v}%")
        }
        Text::Semis => plural(v, "semitone", "semitones"),
        Text::Steps => plural(v, "step", "steps"),
        Text::OnOff => {
            if v != 0 {
                "On".into()
            } else {
                "Off".into()
            }
        }
        Text::Preset => format!("{} {}", v.clamp(0, PRESET_COUNT as i32 - 1) + 1, preset_name(v as usize)),
        Text::File => v.to_string(),
        Text::Plain => format!("{v}%"),
    }
}

/// A typed value in a parameter's units: a number, a preset's name/number, or On/Off.
pub fn parse_text(t: Text, s: &str, min: i32, max: i32) -> Option<i32> {
    let s = s.trim();
    match t {
        Text::Preset => {
            let num: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = num.parse::<i32>() {
                return Some((n - 1).clamp(min, max));
            }
            (0..PRESET_COUNT).find(|&i| preset_name(i).eq_ignore_ascii_case(s)).map(|i| i as i32)
        }
        Text::OnOff => match s.to_ascii_lowercase().as_str() {
            "on" | "1" | "yes" => Some(1),
            "off" | "0" | "no" => Some(0),
            _ => None,
        },
        _ => {
            let num: String = s.chars().take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+')).collect();
            let x: f64 = num.parse().ok()?;
            Some((x.round() as i32).clamp(min, max))
        }
    }
}

/// The vocal file list: audio files in the host's search folders, sorted by name.
/// Index 0 is always "None" (synth mode); 1..=len() are the files.
pub const MAX_VOCAL_FILES: usize = 127;

pub fn file_text(files: &[PathBuf], v: i32) -> String {
    if v <= 0 {
        return "None".into();
    }
    files
        .get((v - 1) as usize)
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "None".into())
}

pub struct HarmorParams {
    /// The parameters in order.
    pub p: Vec<IntParam>,
    pub defs: Vec<Def>,
    /// Audio files the vocal sample can be picked from (index 0 = none).
    pub files: Arc<Mutex<Vec<PathBuf>>>,
    /// The vocal sample's file ("" = none), persisted as `sample-path`.
    pub sample_path: RwLock<String>,
}

impl Default for HarmorParams {
    fn default() -> Self {
        let defs = defs();
        let files: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
        let p = defs
            .iter()
            .enumerate()
            .map(|(k, d)| {
                let mut ip = if k == VOCAL_FILE {
                    let files = files.clone();
                    IntParam::new(d.name.clone(), d.default, IntRange::Linear { min: d.min, max: d.max })
                        .with_value_to_string(Arc::new(move |v| {
                            let list = files.lock().map(|f| f.clone()).unwrap_or_default();
                            file_text(&list, v)
                        }))
                        .with_string_to_value(Arc::new(move |s| {
                            let s = s.trim();
                            if s.eq_ignore_ascii_case("none") {
                                return Some(0);
                            }
                            let num: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
                            num.parse::<i32>().ok()
                        }))
                } else {
                    let (text, min, max) = (d.text, d.min, d.max);
                    IntParam::new(d.name.clone(), d.default, IntRange::Linear { min: d.min, max: d.max })
                        .with_value_to_string(Arc::new(move |v| value_text(text, v)))
                        .with_string_to_value(Arc::new(move |s| parse_text(text, s, min, max)))
                };
                if d.text == Text::File {
                    ip = ip.non_automatable();
                }
                ip
            })
            .collect();
        HarmorParams { p, defs, files, sample_path: RwLock::default() }
    }
}

/// The persisted field holding `sample_path` (a JSON string, the same field as Lemon Sampler's).
pub const SAMPLE_FIELD: &str = "sample-path";

unsafe impl Params for HarmorParams {
    fn param_map(&self) -> Vec<(String, ParamPtr, String)> {
        self.p.iter().zip(&self.defs).map(|(p, d)| (d.id.clone(), p.as_ptr(), String::new())).collect()
    }

    fn serialize_fields(&self) -> BTreeMap<String, String> {
        let path = self.sample_path.read().map(|p| serde_json::to_string(&*p).unwrap_or_default()).unwrap_or_default();
        BTreeMap::from([(SAMPLE_FIELD.to_string(), path)])
    }

    fn deserialize_fields(&self, serialized: &BTreeMap<String, String>) {
        if let (Some(p), Ok(mut sp)) = (
            serialized.get(SAMPLE_FIELD).and_then(|s| serde_json::from_str::<String>(s).ok()),
            self.sample_path.write(),
        ) {
            *sp = p;
        }
    }
}

impl HarmorParams {
    /// Parameter `k`'s value.
    pub fn v(&self, k: usize) -> i32 {
        self.p[k].value()
    }

    /// The vocal sample's file the state names ("" = none).
    pub fn named_sample(&self) -> String {
        self.sample_path.read().map(|p| p.clone()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameter_table_is_well_formed() {
        let d = defs();
        assert_eq!(d.len(), COUNT);
        assert_eq!(d[PRESET].name, "Preset");
        assert_eq!(d[VOCAL_FILE].name, "Vocal sample");
        let mut ids: Vec<&str> = d.iter().map(|x| x.id.as_str()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), COUNT);
        let names: Vec<&str> = d.iter().map(|x| x.name.as_str()).collect();
        let mut names2 = names.clone();
        names2.sort();
        names2.dedup();
        assert_eq!(names2.len(), COUNT);
    }

    #[test]
    fn preset_names_and_patches_differ() {
        assert_eq!(preset_name(0), "Deep Bass");
        assert_eq!(value_text(Text::Preset, 0), "1 Deep Bass");
        assert_eq!(value_text(Text::Preset, 11), "12 Vocal Pad");
        assert_ne!(patch(0), patch(1));
        assert_ne!(patch(0).cutoff, patch(4).cutoff);
        for i in 0..PRESET_COUNT {
            let p = patch(i);
            assert!((0..6).contains(&p.shape), "preset {i} shape {}", p.shape);
            assert!((0..=2).contains(&p.filter_type), "preset {i} filter {}", p.filter_type);
            assert!((1..=4).contains(&p.unison), "preset {i} unison {}", p.unison);
        }
    }

    #[test]
    fn value_texts_read_right() {
        assert_eq!(value_text(Text::Pct, 20), "+20%");
        assert_eq!(value_text(Text::Pct, -30), "-30%");
        assert_eq!(value_text(Text::Semis, 12), "+12 semitones");
        assert_eq!(value_text(Text::Semis, -1), "-1 semitone");
        assert_eq!(value_text(Text::OnOff, 1), "On");
        assert_eq!(parse_text(Text::Preset, "3", 0, 11), Some(2));
        assert_eq!(parse_text(Text::Preset, "Soft Pad", 0, 11), Some(3));
        assert_eq!(parse_text(Text::OnOff, "off", 0, 1), Some(0));
    }

    #[test]
    fn file_text_names_files_or_none() {
        let files = vec![PathBuf::from("/x/Sounds/vocal.wav"), PathBuf::from("/x/Sounds/lead.mp3")];
        assert_eq!(file_text(&files, 0), "None");
        assert_eq!(file_text(&files, 1), "vocal.wav");
        assert_eq!(file_text(&files, 2), "lead.mp3");
        assert_eq!(file_text(&files, 3), "None");
    }

    #[test]
    fn sample_path_is_persisted() {
        let p = HarmorParams::default();
        assert_eq!(p.serialize_fields()[SAMPLE_FIELD], "\"\"");
        *p.sample_path.write().unwrap() = "/sdcard/vocal.wav".into();
        let fields = p.serialize_fields();
        let q = HarmorParams::default();
        q.deserialize_fields(&fields);
        assert_eq!(q.named_sample(), "/sdcard/vocal.wav");
        // A state without the field keeps the sample.
        q.deserialize_fields(&BTreeMap::new());
        assert_eq!(q.named_sample(), "/sdcard/vocal.wav");
    }
}
