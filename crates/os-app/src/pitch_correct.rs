// Copyright (C) 2026 apikun
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! The pitch corrector (NewTone-style): analyse an audio clip's pitches, drag the notes on a pitch grid,
//! and render the correction (TD-PSOLA) back as audio — plus harmony layers. The DSP is `os_dsp::psola`
//! (the MiniDAW WebView's MPCS DSP, pYIN + TD-PSOLA); this module is the session, the background jobs
//! and the dialog's actions. The editor is `views/pitch_correct.rs`.
//!
//! The analysis and the render run on threads of their own, as the audio-to-MIDI conversion does
//! (`pitch_job`), so a long sample never stops the sound; the app collects the result in its tick.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};

use os_dsp::psola::{self, Controls, Note, PitchTrack};
use os_model::ClipSource;
use os_ui::Rect;

use crate::app::App;

/// The longest sample analysed (seconds): the MPCS limit — a longer sample is analysed from its start.
pub const MAX_SECS: f64 = 90.0;

/// The harmony intervals offered (semitones).
pub const HARMONY_INTERVALS: [i32; 7] = [3, 4, 5, 7, 12, -5, -12];

/// The flatten targets offered (MIDI notes C2–C5, scientific numbering: 60 = C4).
pub const FLATTEN_NOTES: [i32; 4] = [36, 48, 60, 72];

/// The scientific note name (60 = C4, as the MPCS "Datarin ke C3" means MIDI 48).
pub fn sci_name(midi: i32) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    format!("{}{}", NAMES[midi.rem_euclid(12) as usize], midi.div_euclid(12) - 1)
}

/// The dialog's default size (logical px); clamped to the screen in `open_pitch`, so it stays
/// clearly smaller than a phone screen (the old 720x480 filled ~82% of a ~873x393 screen and
/// the user still called it too big, v0.13.21).
pub const SIZE: (f32, f32) = (640.0, 400.0);
/// The keys strip's width (logical px).
pub const KEYS_W: f32 = 46.0;
/// The toolbar's button widths, in order: Flatten cycle, Datarin, -1, +1, Harmony cycle,
/// Buat Harmoni, Pasang ke Track, Pasang MIDI, Play/Stop. The toolbar wraps to a second row
/// when the dialog is too narrow for one (see `tool_rows`).
pub const TOOL_WS: [f32; 9] = [52.0, 64.0, 26.0, 26.0, 52.0, 92.0, 118.0, 92.0, 36.0];
/// The status line's height at the bottom (logical px).
pub const STATUS_H: f32 = 24.0;

/// A preview playing inside the dialog: when it started and how long the corrected audio is.
#[derive(Debug, Clone, Copy)]
pub struct PreviewPlay {
    pub started: std::time::Instant,
    pub secs: f64,
}

impl PreviewPlay {
    /// The seconds into the preview, if it is still playing.
    pub fn pos(&self) -> Option<f64> {
        let e = self.started.elapsed().as_secs_f64();
        (e < self.secs).then_some(e)
    }
}

/// What the dialog is busy with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Busy {
    Analyzing,
    Rendering,
    Harmony,
}

/// The pitch corrector's dialog state.
#[derive(Debug)]
pub struct PitchCorrectUi {
    /// Top-left corner (logical px).
    pub pos: (f32, f32),
    /// The dialog's size (logical px): `SIZE` clamped to the screen in `open_pitch`.
    pub size: (f32, f32),
    pub placed: bool,
    /// The source clip's playlist index and channel.
    pub clip: usize,
    pub ch: u16,
    /// The sample's file name and path.
    pub name: String,
    pub path: String,
    /// The analysis, when the job finished.
    pub track: Option<PitchTrack>,
    pub notes: Vec<Note>,
    /// The waveform peaks (min, max per bucket, mono mix), for drawing.
    pub peaks: Vec<(f32, f32)>,
    /// The source samples (mono mix, and the stereo pair) kept for rendering without re-reading the file.
    pub mono: Vec<f32>,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    pub rate: u32,
    /// Whether only the first 90 seconds were analysed.
    pub truncated: bool,
    pub selected: Option<usize>,
    /// The harmony interval chosen (semitones).
    pub harmony: i32,
    /// The flatten target (MIDI note).
    pub flatten: i32,
    /// A preview of the corrected audio playing inside the dialog, if any.
    pub playing: Option<PreviewPlay>,
    pub busy: Option<Busy>,
    pub message: Option<String>,
    /// The view: seconds at the grid's left edge, px per second, the top MIDI note, px per semitone.
    pub view_t: f64,
    pub px_per_sec: f32,
    pub top_note: f64,
    pub px_per_note: f32,
    /// The result shift curve, recomputed when the notes change.
    pub curve: Vec<f32>,
}

impl Default for PitchCorrectUi {
    fn default() -> Self {
        PitchCorrectUi {
            pos: (0.0, 0.0),
            size: SIZE,
            placed: false,
            clip: 0,
            ch: 0,
            name: String::new(),
            path: String::new(),
            track: None,
            notes: Vec::new(),
            peaks: Vec::new(),
            mono: Vec::new(),
            left: Vec::new(),
            right: Vec::new(),
            rate: 44100,
            truncated: false,
            selected: None,
            harmony: 7,
            flatten: 48,
            playing: None,
            busy: None,
            message: None,
            view_t: 0.0,
            px_per_sec: 100.0,
            top_note: 84.0,
            px_per_note: 14.0,
            curve: Vec::new(),
        }
    }
}

impl PitchCorrectUi {
    /// The dialog's rect.
    pub fn rect(&self) -> Rect {
        Rect::new(self.pos.0, self.pos.1, self.size.0, self.size.1)
    }

    /// The toolbar's rows of (x offset, width) per button, wrapping when the dialog is too
    /// narrow for one row (a portrait phone), so every button stays inside the dialog.
    pub fn tool_rows(&self) -> Vec<Vec<(f32, f32)>> {
        let mut rows: Vec<Vec<(f32, f32)>> = vec![Vec::new()];
        let mut bx = 8.0f32;
        for &w in &TOOL_WS {
            if bx + w > self.size.0 - 8.0 && !rows.last().unwrap().is_empty() {
                rows.push(Vec::new());
                bx = 8.0;
            }
            rows.last_mut().unwrap().push((bx, w));
            bx += w + 6.0;
        }
        rows
    }

    /// The toolbar's height under the title bar (logical px): 30 for one row, +26 per extra row.
    pub fn tool_h(&self) -> f32 {
        30.0 + (self.tool_rows().len() as f32 - 1.0) * 26.0
    }

    /// The pitch grid's rect (inside the dialog, right of the keys strip).
    pub fn grid_rect(&self) -> Rect {
        let r = self.rect();
        Rect::new(r.x + KEYS_W, r.y + 26.0 + self.tool_h(), r.w - KEYS_W - 6.0, r.h - 26.0 - self.tool_h() - STATUS_H - 4.0)
    }

    /// The keys strip's rect (left of the grid).
    pub fn keys_rect(&self) -> Rect {
        let g = self.grid_rect();
        Rect::new(g.x - KEYS_W, g.y, KEYS_W, g.h)
    }

    /// The seconds at the grid's right edge.
    pub fn view_end(&self) -> f64 {
        self.view_t + self.grid_rect().w as f64 / self.px_per_sec as f64
    }

    /// The seconds of the sample's end.
    pub fn secs(&self) -> f64 {
        self.mono.len() as f64 / self.rate.max(1) as f64
    }

    /// The grid x of `secs`.
    pub fn x_of(&self, secs: f64) -> f32 {
        self.grid_rect().x + ((secs - self.view_t) * self.px_per_sec as f64) as f32
    }

    /// The seconds at grid x `x`.
    pub fn secs_of(&self, x: f32) -> f64 {
        self.view_t + (x - self.grid_rect().x) as f64 / self.px_per_sec as f64
    }

    /// The grid y of MIDI note `midi`.
    pub fn y_of(&self, midi: f64) -> f32 {
        self.grid_rect().y + ((self.top_note - midi) * self.px_per_note as f64) as f32
    }

    /// The MIDI note at grid y `y`.
    pub fn midi_of_y(&self, y: f32) -> f64 {
        self.top_note - (y - self.grid_rect().y) as f64 / self.px_per_note as f64
    }

    /// A note's block on the grid (its target ± half a semitone).
    pub fn note_rect(&self, note: &Note) -> Rect {
        let Some(track) = &self.track else {
            return Rect::new(0.0, 0.0, 0.0, 0.0);
        };
        let x0 = self.x_of(note.start_secs(track));
        let x1 = self.x_of(note.end_secs(track));
        let y = self.y_of(note.target + 0.5);
        Rect::new(x0, y, (x1 - x0).max(3.0), self.px_per_note)
    }

    /// The note whose block holds `(x, y)`, if any (the topmost one wins).
    pub fn note_at(&self, x: f32, y: f32) -> Option<usize> {
        self.notes.iter().enumerate().rev().find(|(_, n)| self.note_rect(n).contains(x, y)).map(|(i, _)| i)
    }

    /// Fit the whole sample and the notes' range into the grid.
    pub fn fit_view(&mut self) {
        let g = self.grid_rect();
        let secs = self.secs().max(0.1);
        self.px_per_sec = (g.w as f64 / secs) as f32;
        self.view_t = 0.0;
        let (mut lo, mut hi) = (72.0f64, 72.0f64);
        for n in &self.notes {
            lo = lo.min(n.target - 1.0).min(n.midi - 1.0);
            hi = hi.max(n.target + 1.0).max(n.midi + 1.0);
        }
        if let Some(t) = &self.track {
            for &f in &t.f0 {
                if f > 0.0 {
                    let m = psola::midi_of(f64::from(f));
                    lo = lo.min(m - 1.0);
                    hi = hi.max(m + 1.0);
                }
            }
        }
        let span = (hi - lo).max(12.0);
        self.px_per_note = (g.h as f64 / span) as f32;
        self.top_note = hi + 1.0;
    }

    /// Recompute the result shift curve from the notes (what the render will sound like).
    pub fn refresh_curve(&mut self) {
        self.curve = match &self.track {
            Some(t) => psola::shift_curve(t, &self.notes, Controls::default()),
            None => Vec::new(),
        };
    }

    /// The preview's position in seconds, if one is playing.
    pub fn preview_pos(&self) -> Option<f64> {
        self.playing.and_then(|p| p.pos())
    }

    /// Pinch-zoom the time axis around grid x `x` (like the playlist): the time under the
    /// fingers stays put.
    pub fn zoom_time(&mut self, factor: f32, x: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let g = self.grid_rect();
        let t = self.secs_of(x);
        self.px_per_sec = (self.px_per_sec * factor).clamp(10.0, 2000.0);
        self.view_t = (t - (x - g.x) as f64 / self.px_per_sec as f64).max(0.0);
    }

    /// A semitone's row in the keys strip, aligned with its note block on the grid (the old
    /// keys were half a row off the blocks).
    pub fn key_row_rect(&self, midi: i32) -> Rect {
        let k = self.keys_rect();
        Rect::new(k.x, self.y_of(midi as f64 + 0.5), k.w, self.px_per_note)
    }

    /// A black key's rect: narrower than the strip (about three fifths of its width, from the
    /// strip's left edge, as a piano roll draws it) and on its own semitone's row.
    pub fn black_key_rect(&self, midi: i32) -> Rect {
        let r = self.key_row_rect(midi);
        Rect::new(r.x, r.y, (KEYS_W * 0.62).round(), r.h)
    }
}

/// A finished analysis: the track, the notes, the waveform peaks and the samples to render from.
pub struct AnalyzeDone {
    pub track: PitchTrack,
    pub notes: Vec<Note>,
    pub peaks: Vec<(f32, f32)>,
    pub mono: Vec<f32>,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    pub rate: u32,
    pub truncated: bool,
}

/// A finished render: the WAV file placed, under its label.
pub struct RenderDone {
    pub path: String,
    pub label: String,
}

/// What a job finished with.
pub enum JobDone {
    Analyzed(Option<AnalyzeDone>),
    /// One entry per rendered layer (corrected audio, or each harmony layer); empty when the render failed.
    Rendered(Vec<RenderDone>),
    /// A preview render finished: one entry (the preview WAV), empty when the render failed.
    /// The dialog plays it instead of placing a clip.
    Previewed(Vec<RenderDone>),
}

/// A running job.
pub struct Job {
    rx: Receiver<Option<JobDone>>,
}

impl Job {
    /// What the job finished with, when it finished.
    pub fn tick(&mut self) -> Option<Option<JobDone>> {
        self.rx.try_recv().ok()
    }
}

/// The waveform peaks of `mono`: 2048 buckets of (min, max).
fn peaks_of(mono: &[f32]) -> Vec<(f32, f32)> {
    const N: usize = 2048;
    let mut out = vec![(0.0f32, 0.0f32); N];
    if mono.is_empty() {
        return out;
    }
    let per = mono.len() as f64 / N as f64;
    for i in 0..N {
        let a = (i as f64 * per) as usize;
        let b = (((i + 1) as f64 * per) as usize).min(mono.len()).max(a + 1);
        let (mut mn, mut mx) = (f32::INFINITY, f32::NEG_INFINITY);
        for &v in &mono[a..b] {
            if v < mn {
                mn = v;
            }
            if v > mx {
                mx = v;
            }
        }
        out[i] = (mn, mx);
    }
    out
}

/// Write stereo `left` / `right` (`rate` Hz) as a 16-bit PCM WAV file.
pub fn write_wav(path: &Path, left: &[f32], right: &[f32], rate: u32) -> std::io::Result<()> {
    let n = left.len().min(right.len());
    let mut b = Vec::with_capacity(44 + n * 4);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&((36 + n * 4) as u32).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 4).to_le_bytes());
    b.extend_from_slice(&4u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&((n * 4) as u32).to_le_bytes());
    for i in 0..n {
        for v in [left[i], right[i]] {
            let s = (v.clamp(-1.0, 1.0) * 32767.0) as i16;
            b.extend_from_slice(&s.to_le_bytes());
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, b)
}

/// The folder rendered audio lands in (under the user folder, so it stays visible in the file manager).
pub fn out_dir() -> Option<PathBuf> {
    os_paths::user_dir().map(|d| d.join("Pitch corrected"))
}

/// A file name for a render: the sample's stem plus `suffix`, safe for the file system.
fn out_path(stem: &str, suffix: &str) -> Option<PathBuf> {
    let dir = out_dir()?;
    let clean: String = stem.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' { c } else { '_' }).collect();
    let clean = clean.trim();
    let clean = if clean.is_empty() { "Audio" } else { clean };
    Some(dir.join(format!("{clean} {suffix}.wav")))
}

/// Start the analysis of the sample at `path` on a thread.
fn start_analyze(path: String) -> Job {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(analyze(&path).map(|d| JobDone::Analyzed(Some(d))));
    });
    Job { rx }
}

fn analyze(path: &str) -> Option<AnalyzeDone> {
    let file = crate::plugins::resolve_sample(path);
    let s = os_engine::sample::load_shared(std::path::Path::new(&file)).ok()?;
    let rate = s.rate;
    let n = s.left.len().min(s.right.len());
    let max = (MAX_SECS * rate as f64) as usize;
    let truncated = n > max;
    let n = n.min(max);
    let left = s.left[..n].to_vec();
    let right = s.right[..n].to_vec();
    let mono: Vec<f32> = left.iter().zip(right.iter()).map(|(l, r)| 0.5 * (l + r)).collect();
    let (track, notes) = psola::analyze(&mono, rate);
    let peaks = peaks_of(&mono);
    Some(AnalyzeDone { track, notes, peaks, mono, left, right, rate, truncated })
}

/// Start a render on a thread: each `(notes, label)` becomes one WAV file in the output folder.
/// A preview render reports `JobDone::Previewed` instead, so the dialog can play it.
fn start_render(left: Vec<f32>, right: Vec<f32>, rate: u32, track: PitchTrack, layers: Vec<(Vec<Note>, String)>, stem: String, preview: bool) -> Job {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        for (notes, label) in layers {
            let Some(path) = out_path(&stem, &label) else {
                continue;
            };
            let l = psola::render(&left, &track, &notes, Controls::default());
            let r = psola::render(&right, &track, &notes, Controls::default());
            if write_wav(&path, &l, &r, rate).is_ok() {
                out.push(RenderDone { path: path.to_string_lossy().into_owned(), label });
            }
        }
        let _ = tx.send(Some(if preview { JobDone::Previewed(out) } else { JobDone::Rendered(out) }));
    });
    Job { rx }
}

/// The dialog's actions.
#[derive(Debug, Clone, PartialEq)]
pub enum PCAct {
    Close,
    /// Flatten every target to the flatten note.
    Flatten,
    /// Step the flatten target through C2–C5.
    FlattenCycle,
    /// Shift every target by `n` semitones.
    Transpose(i32),
    /// Step the harmony interval through +3/+4/+5/+7/+12/−5/−12.
    HarmonyCycle,
    /// Render a harmony layer at the chosen interval.
    MakeHarmony,
    /// Render the correction and place it as an audio clip.
    PlaceAudio,
    /// Place the corrected notes as a MIDI pattern.
    PlaceMidi,
    /// Press on a note's block: select it and start dragging its target.
    Note(usize),
    /// Press on the empty grid: deselect (and start panning the view on drag).
    Grid,
    /// Play the corrected audio inside the dialog (again: stop it).
    PlayToggle,
}

/// The audio clip the toolbar's Pitcher button (v0.13.26) would open the corrector on: the first selected audio
/// clip — a channel clip whose channel has a sample — else the hovered one. The same selection-then-hover order as
/// `Cmd::ToggleReverse`. `None` means the button is off.
pub fn pitch_target(s: &crate::app::State) -> Option<usize> {
    let clips = crate::playlist::clips(s);
    let audio = |i: usize| {
        clips.get(i).map_or(false, |c| match c.source {
            ClipSource::Channel(ch) => s.project.channel(ch).is_some_and(|chan| chan.sample_path.is_some()),
            ClipSource::Pattern(_) => false,
        })
    };
    s.playlist.sel.iter().copied().find(|&i| audio(i)).or_else(|| s.playlist.hover_clip.filter(|&i| audio(i)))
}

/// Open the corrector on audio clip `i`: the dialog opens and the sample is analysed on its thread.
pub fn open_from_clip(app: &mut App, i: usize) -> String {
    let s = &app.state;
    let Some(c) = crate::playlist::clips(s).get(i).copied() else {
        return "The clip is gone".into();
    };
    let ClipSource::Channel(ch) = c.source else {
        return "Only an audio clip has pitches to correct".into();
    };
    let Some(chan) = s.project.channel(ch) else {
        return "The clip's channel is gone".into();
    };
    let Some(path) = chan.sample_path.clone() else {
        return "The clip's channel has no sample".into();
    };
    if app.state.pitch_correct_job.is_some() {
        return "A pitch job is already running".into();
    }
    let name = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "sample".into());
    let ch_index = chan.index;
    // A preview playing in the dialog ends before the state is replaced, or its audio
    // would keep ringing with nowhere to stop it from.
    app.stop_pitch_preview();
    let pc = &mut app.state.pitch_correct;
    *pc = PitchCorrectUi { clip: i, ch: ch_index, name: name.clone(), path: path.clone(), busy: Some(Busy::Analyzing), ..Default::default() };
    app.state.pitch_correct_job = Some(start_analyze(path));
    app.open_pitch();
    format!("Analysing {name}...")
}

impl App {
    /// Open the pitch corrector dialog in front (centred over the main window the first time, then where
    /// it was left).
    pub(crate) fn open_pitch(&mut self) {
        let s = &mut self.state;
        // Clamp the dialog to the screen with a clear margin on every side, so it reads as a
        // small floating dialog instead of a near-fullscreen one: at most the default size,
        // at most ~80% of the height below the toolbar, and at least 24 px from the left/right
        // edges (on a ~873x393 phone that is 640x275, centred, with the toolbar, the keys,
        // every button and the status line on screen).
        // The position is clamped too, so a reopen after a rotation never lands off-screen.
        let wy = crate::views::work_y(s);
        let w = SIZE.0.min((s.screen.0 - 48.0).max(320.0));
        let h = SIZE.1.min(((s.screen.1 - wy) * 0.8).max(240.0));
        s.pitch_correct.size = (w, h);
        if !s.shown(crate::app::Win::Pitch) {
            if !s.pitch_correct.placed {
                s.pitch_correct.pos = (
                    ((s.screen.0 - w) / 2.0).max(24.0).round(),
                    ((s.screen.1 - h) / 2.0).max(wy + 8.0).round(),
                );
                s.pitch_correct.placed = true;
            }
            s.pitch_correct.pos = (
                s.pitch_correct.pos.0.clamp(24.0, (s.screen.0 - w).max(24.0)),
                s.pitch_correct.pos.1.clamp(wy + 8.0, (s.screen.1 - h).max(wy + 8.0)),
            );
        }
        s.raise(crate::app::Win::Pitch);
        self.invalidate();
    }

    /// A finished pitch job: the analysis fills the dialog, a render places its audio clips.
    pub(crate) fn pitch_correct_done(&mut self, done: Option<JobDone>) {
        let Some(done) = done else {
            self.state.pitch_correct.busy = None;
            self.state.message = Some("Could not read the sample as audio".into());
            self.invalidate();
            return;
        };
        match done {
            JobDone::Analyzed(done) => {
                let Some(d) = done else {
                    self.state.pitch_correct.busy = None;
                    self.state.message = Some("Could not read the sample as audio".into());
                    self.invalidate();
                    return;
                };
                let pc = &mut self.state.pitch_correct;
                pc.busy = None;
                pc.track = Some(d.track);
                pc.notes = d.notes;
                pc.peaks = d.peaks;
                pc.mono = d.mono;
                pc.left = d.left;
                pc.right = d.right;
                pc.rate = d.rate;
                pc.truncated = d.truncated;
                pc.fit_view();
                pc.refresh_curve();
                pc.message = Some(if pc.notes.is_empty() {
                    format!("No pitches found in {}", pc.name)
                } else if pc.truncated {
                    format!("{} notes found (first 90 seconds analysed)", pc.notes.len())
                } else {
                    format!("{} notes found — drag a block to correct it", pc.notes.len())
                });
                self.invalidate();
            }
            JobDone::Rendered(layers) => {
                self.state.pitch_correct.busy = None;
                if layers.is_empty() {
                    self.state.message = Some("The render failed".into());
                    self.invalidate();
                    return;
                }
                let labels: Vec<String> = layers.iter().map(|l| l.label.clone()).collect();
                for l in &layers {
                    self.sample_from_plugin(l.path.clone(), false);
                }
                self.state.message = Some(format!("Placed {}", labels.join(", ")));
                self.invalidate();
            }
            JobDone::Previewed(layers) => {
                self.state.pitch_correct.busy = None;
                if layers.is_empty() {
                    self.state.message = Some("The preview render failed".into());
                    self.invalidate();
                    return;
                }
                // Play the render once on the preview stream, from the start: the playhead
                // follows it in the tick, and the dialog's Stop (or closing it) ends it.
                let path = layers[0].path.clone();
                let secs = self.state.pitch_correct.secs();
                let p = crate::app::preview_project(&path);
                self.transport.preview_for(p, None);
                self.state.pitch_correct.playing = Some(PreviewPlay { started: std::time::Instant::now(), secs });
                self.state.message = Some("Playing preview...".into());
                self.invalidate();
            }
        }
    }

    /// Render the correction (or a harmony layer) on a thread; the clips land when it finishes,
    /// or — for a preview — the dialog plays it.
    fn render_now(&mut self, harmony: bool, preview: bool) {
        if self.state.pitch_correct.busy.is_some() {
            self.state.message = Some("A pitch job is already running".into());
            self.invalidate();
            return;
        }
        let Some(track) = self.state.pitch_correct.track.clone() else {
            self.state.message = Some("Nothing analysed yet".into());
            self.invalidate();
            return;
        };
        if self.state.pitch_correct.notes.is_empty() {
            self.state.message = Some("No notes to render".into());
            self.invalidate();
            return;
        }
        let (left, right, rate, notes, stem, busy, msg) = {
            let pc = &self.state.pitch_correct;
            let stem = Path::new(&pc.path)
                .file_stem()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Audio".into());
            if harmony {
                let notes = psola::harmony_notes(&pc.notes, pc.harmony);
                let sign = if pc.harmony >= 0 { "+" } else { "" };
                (
                    pc.left.clone(),
                    pc.right.clone(),
                    pc.rate,
                    notes,
                    stem,
                    Busy::Harmony,
                    format!("Rendering harmony {sign}{}...", pc.harmony),
                )
            } else if preview {
                (
                    pc.left.clone(),
                    pc.right.clone(),
                    pc.rate,
                    pc.notes.clone(),
                    stem,
                    Busy::Rendering,
                    "Rendering preview...".into(),
                )
            } else {
                (
                    pc.left.clone(),
                    pc.right.clone(),
                    pc.rate,
                    pc.notes.clone(),
                    stem,
                    Busy::Rendering,
                    "Rendering the correction...".into(),
                )
            }
        };
        let label = if preview {
            "preview".to_string()
        } else if harmony {
            let h = self.state.pitch_correct.harmony;
            format!("{}{}", if h >= 0 { "+" } else { "" }, h)
        } else {
            "corrected".to_string()
        };
        let job = start_render(left, right, rate, track, vec![(notes, label)], stem, preview);
        self.state.pitch_correct.busy = Some(busy);
        self.state.pitch_correct_job = Some(job);
        self.state.message = Some(msg);
        self.invalidate();
    }

    /// Play the correction as it is now: render it on a thread, then play the render inside
    /// the dialog (the preview button toggles this off).
    fn preview_now(&mut self) {
        self.render_now(false, true);
    }

    /// Stop the dialog's preview, if one is playing (the preview stream only: the song keeps playing).
    pub(crate) fn stop_pitch_preview(&mut self) {
        if self.state.pitch_correct.playing.is_some() {
            self.transport.stop_preview();
            self.state.pitch_correct.playing = None;
        }
    }

    /// Place the corrected notes as a MIDI pattern on the clip's channel (the audio-to-MIDI pattern).
    fn place_pitch_midi(&mut self) {
        if self.state.pitch_correct.track.is_none() {
            self.state.message = Some("Nothing analysed yet".into());
            self.invalidate();
            return;
        }
        if self.state.pitch_correct.notes.is_empty() {
            self.state.message = Some("No notes to place".into());
            self.invalidate();
            return;
        }
        let (name, ch, notes) = {
            let pc = &self.state.pitch_correct;
            let track = pc.track.as_ref().unwrap();
            let notes: Vec<crate::pitch_job::NoteOut> = pc
                .notes
                .iter()
                .map(|n| crate::pitch_job::NoteOut { start: n.start_secs(track), end: n.end_secs(track), key: n.target.round() as i32 })
                .collect();
            (pc.name.clone(), pc.ch, notes)
        };
        let done = crate::pitch_job::Done { name, ch, notes };
        self.pitch_done(Some(done));
    }

    /// The pitch corrector dialog's actions.
    pub(crate) fn pitch_act(&mut self, a: PCAct) {
        match a {
            PCAct::MakeHarmony => return self.render_now(true, false),
            PCAct::PlaceAudio => return self.render_now(false, false),
            PCAct::PlaceMidi => return self.place_pitch_midi(),
            PCAct::PlayToggle => {
                if self.state.pitch_correct.playing.is_some() {
                    self.stop_pitch_preview();
                    self.state.message = Some("Preview stopped".into());
                } else {
                    self.preview_now();
                }
            }
            PCAct::Close => {
                self.stop_pitch_preview();
                self.state.hide(crate::app::Win::Pitch);
            }
            PCAct::Note(idx) => {
                self.state.pitch_correct.selected = Some(idx);
                if let Some(nt) = self.state.pitch_correct.notes.get(idx) {
                    let target0 = nt.target;
                    self.drag = Some(crate::app::Drag::PitchNote { idx, y0: self.mouse.1, target0 });
                }
            }
            PCAct::Grid => {
                let (t0, top0) = {
                    let pc = &self.state.pitch_correct;
                    (pc.view_t, pc.top_note)
                };
                self.state.pitch_correct.selected = None;
                self.drag = Some(crate::app::Drag::PitchPan { x0: self.mouse.0, y0: self.mouse.1, t0, top0 });
            }
            PCAct::Flatten => {
                let t = self.state.pitch_correct.flatten;
                for n in self.state.pitch_correct.notes.iter_mut() {
                    n.target = t as f64;
                    n.manual = true;
                }
                self.state.pitch_correct.refresh_curve();
                self.state.pitch_correct.message = Some(format!("Flattened to {}", sci_name(t)));
            }
            PCAct::FlattenCycle => {
                let pc = &mut self.state.pitch_correct;
                let i = FLATTEN_NOTES.iter().position(|&n| n == pc.flatten).unwrap_or(1);
                pc.flatten = FLATTEN_NOTES[(i + 1) % FLATTEN_NOTES.len()];
            }
            PCAct::Transpose(d) => {
                for n in self.state.pitch_correct.notes.iter_mut() {
                    n.target = (n.target + d as f64).clamp(24.0, 108.0);
                    n.manual = true;
                }
                self.state.pitch_correct.refresh_curve();
            }
            PCAct::HarmonyCycle => {
                let pc = &mut self.state.pitch_correct;
                let i = HARMONY_INTERVALS.iter().position(|&n| n == pc.harmony).unwrap_or(3);
                pc.harmony = HARMONY_INTERVALS[(i + 1) % HARMONY_INTERVALS.len()];
            }
        }
        self.invalidate();
    }
}
