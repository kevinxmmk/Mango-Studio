// Copyright (C) 2026 apikun
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! The pitch corrector's editor dialog ("Pitch corrector"): the pitch grid — the waveform behind, the
//! sung pitch curve, the note blocks dragged up and down to correct them, and the result line that is
//! what the render sounds like — with the Flatten / Transpose / Harmony / Place buttons above it.

use os_dsp::pitch;
use os_dsp::psola;
use os_ui::kit::{self, lemon as lk};
use os_ui::{Color, Font, Rect};

use super::{FrameInfo, Look};
use crate::app::{Action, State, Ui, Win};
use crate::icons::{self, Icon};
use crate::pitch_correct::{self as pc, Busy, PCAct};

/// The note blocks' fill (soft orange, as NewTone's; muted, as the user's eyes prefer).
const BLOCK: u32 = 0xc07f3a;
/// The selected block's outline.
const BLOCK_SEL: u32 = 0xf0b060;
/// The sung pitch curve.
const CURVE: u32 = 0x7fb8a8;
/// The result line (the pitch after correction).
const RESULT: u32 = 0xe8a34c;

pub fn rect(s: &State) -> Rect {
    s.pitch_correct.rect()
}

pub fn bounds(s: &State) -> Rect {
    rect(s).outset(1.0)
}

/// Text vertically centred on `cy`, from `x` (left), centred on it or ending at it (`align` -1, 0, 1).
fn label(ui: &mut Ui, f: Font, x: f32, cy: f32, align: i8, col: Color, s: &str) {
    let lh = ui.c.line_height(f);
    let w = ui.c.text_width(f, s);
    let x = match align {
        0 => x - w / 2.0,
        1 => x - w,
        _ => x,
    };
    ui.c.text(f, x.round(), (cy - lh / 2.0).round(), col, s);
}

/// A toolbar button: its face and label, the action on click.
fn button(ui: &mut Ui, r: Rect, text: &str, act: PCAct, hint: &'static str, enabled: bool) {
    let hov = enabled && ui.hit(r, Action::Pitch(act), hint);
    super::button_face(ui, r, if hov { Look::Hover } else { Look::Off });
    let t = ui.t;
    label(ui, Font::new(13), r.cx(), r.cy(), 0, if enabled { if hov { t.tx(0xffffff) } else { t.text } } else { t.text_faint }, text);
}

/// A combo-like button that cycles a value on click.
fn cycle(ui: &mut Ui, r: Rect, text: &str, act: PCAct, hint: &'static str) {
    let hov = ui.hit(r, Action::Pitch(act), hint);
    kit::combo(ui.c, ui.t, r, text, Font::new(13), kit::State::new(hov, false, false));
}

/// The Play/Stop button: Play while idle, Stop while a preview plays.
fn play_button(ui: &mut Ui, r: Rect, playing: bool, enabled: bool) {
    let t = ui.t;
    let hov = enabled && ui.hit(r, Action::Pitch(PCAct::PlayToggle), if playing { "Stop the preview" } else { "Play the corrected audio" });
    super::button_face(ui, r, if hov { Look::Hover } else { Look::Off });
    let col = if enabled { if hov { t.tx(0xffffff) } else { t.text } } else { t.text_faint };
    let ir = Rect::new(r.cx() - 6.0, r.cy() - 6.0, 12.0, 12.0);
    icons::draw(ui.c, if playing { Icon::Stop } else { Icon::Play }, ir, col);
}

pub fn paint(ui: &mut Ui, s: &State, _f: &FrameInfo) {
    let t = ui.t;
    let p = &s.pitch_correct;
    let win = p.rect();
    let (x0, y0) = (win.x, win.y);
    let at = |x: f32, y: f32, w: f32, h: f32| Rect::new(x0 + x, y0 + y, w, h);
    let lemon = super::lemon(ui);
    let (bg, line, panel) = (t.s(0x2f3335), t.s(0x16191a), t.s(0x272b2d));
    if lemon {
        lk::outlined(ui.c, win, lk::r_panel(t), line, bg);
    } else {
        ui.c.fill_rect(win, line);
        ui.c.fill_rect(win.inset(1.0), bg);
    }
    ui.hit(win, Action::Swallow, "");
    ui.hit(at(1.0, 1.0, win.w - 30.0, 26.0), Action::WinDrag(Win::Pitch), "");
    let title = if p.name.is_empty() { "Pitch corrector".to_string() } else { format!("Pitch corrector - {}", p.name) };
    label(ui, Font::new(17), x0 + 7.0, y0 + 14.0, -1, t.text, &title);
    let close = at(win.w - 19.0, 10.0, 10.0, 10.0);
    let hov = ui.hit(close.outset(4.0), Action::CloseWin(Win::Pitch), "Close");
    icons::draw(ui.c, Icon::Close, close.outset(1.0), if hov { t.tx(0xffffff) } else { t.glyph });

    // Toolbar: flatten, transpose, harmony, place. It wraps to a second row on a narrow
    // dialog (portrait phone), so every button stays inside the dialog.
    let has = p.track.is_some() && !p.notes.is_empty();
    let busy = p.busy.is_some();
    let rows = p.tool_rows();
    let mut i = 0;
    for (ri, row) in rows.iter().enumerate() {
        let by = 30.0 + ri as f32 * 26.0;
        for &(bx, w) in row {
            let r = at(bx, by, w, 22.0);
            match i {
                0 => cycle(ui, r, &pc::sci_name(p.flatten), PCAct::FlattenCycle, "The note Flatten flattens to (C2–C5)"),
                1 => button(ui, r, "Datarin", PCAct::Flatten, "Flatten every note to the chosen note", has && !busy),
                2 => button(ui, r, "-1", PCAct::Transpose(-1), "Shift every note down a semitone", has && !busy),
                3 => button(ui, r, "+1", PCAct::Transpose(1), "Shift every note up a semitone", has && !busy),
                4 => {
                    let sign = if p.harmony >= 0 { "+" } else { "" };
                    cycle(ui, r, &format!("{sign}{}", p.harmony), PCAct::HarmonyCycle, "The harmony interval (+3/+4/+5/+7/+12/−5/−12)");
                }
                5 => button(ui, r, "Buat Harmoni", PCAct::MakeHarmony, "Render a harmony layer at the chosen interval", has && !busy),
                6 => button(ui, r, "Pasang ke Track", PCAct::PlaceAudio, "Render the correction and place it as an audio clip", has && !busy),
                7 => button(ui, r, "Pasang MIDI", PCAct::PlaceMidi, "Place the corrected notes as a MIDI pattern", has && !busy),
                8 => play_button(ui, r, p.playing.is_some(), has && !busy),
                _ => unreachable!(),
            }
            i += 1;
        }
    }

    // The grid.
    let g = p.grid_rect();
    ui.c.fill_rect(g, panel);
    ui.c.stroke_rrect(g, 2.0, 1.0, line);
    // The empty grid is a hit (deselect); the note blocks' hits come after it and win.
    ui.hit(g, Action::Pitch(PCAct::Grid), "");
    let keys = p.keys_rect();
    ui.c.fill_rect(keys, t.s(0x1e2122));
    if p.track.is_none() {
        let msg = if p.busy == Some(Busy::Analyzing) { "Menganalisis pitch..." } else { "No sample analysed yet" };
        label(ui, Font::new(15), g.cx(), g.cy(), 0, t.text_dim, msg);
    } else {
        draw_grid(ui, s, g);
    }

    // Status line.
    let msg = p.message.as_deref().unwrap_or("");
    if !msg.is_empty() {
        label(ui, Font::new(13), x0 + 8.0, y0 + win.h - 12.0, -1, t.text_dim, msg);
    }
}

/// The grid's contents: the semitone lines and keys, the waveform, the pitch curve, the note blocks
/// and the result line.
fn draw_grid(ui: &mut Ui, s: &State, g: Rect) {
    let t = ui.t;
    let p = &s.pitch_correct;
    let Some(track) = &p.track else {
        return;
    };
    let lo = p.midi_of_y(g.bottom());
    let hi = p.midi_of_y(g.y);
    // The semitone lines (a stronger line on each C).
    let mut m = lo.floor() as i32;
    while (m as f64) <= hi + 1.0 {
        let y = p.y_of(m as f64 + 0.5);
        if y >= g.y && y <= g.bottom() {
            let is_c = m.rem_euclid(12) == 0;
            ui.c.line(g.x, y, g.right(), y, 1.0, t.s(if is_c { 0x3a4043 } else { 0x2a2e30 }));
        }
        m += 1;
    }
    // The keys strip: a piano, as the piano roll draws one — a pale white-key background,
    // black keys narrower than the strip on their own rows, a separator between white keys,
    // and the C labels on their rows. The old strip drew every key full-width, so it read as
    // plain grey blocks, half a row off the note blocks.
    let keys = p.keys_rect();
    ui.c.fill_rect(keys, t.s(0x9aa0a6));
    let mut m = lo.floor() as i32;
    while (m as f64) <= hi + 1.0 {
        let black = matches!(m.rem_euclid(12), 1 | 3 | 6 | 8 | 10);
        if black {
            let r = p.black_key_rect(m);
            if r.bottom() >= g.y && r.y <= g.bottom() {
                ui.c.fill_rect(r, t.s(0x141617));
            }
        } else {
            let r = p.key_row_rect(m);
            if r.bottom() >= g.y && r.y <= g.bottom() {
                ui.c.fill_rect(Rect::new(r.x, r.bottom() - 1.0, r.w, 1.0), t.s(0x7e8289));
            }
        }
        if m.rem_euclid(12) == 0 {
            let r = p.key_row_rect(m);
            if r.bottom() >= g.y && r.y <= g.bottom() {
                label(ui, Font::new(11), g.x - 4.0, r.cy(), 1, t.s(0x1e2122), &pitch::note_name(m));
            }
        }
        m += 1;
    }
    ui.c.fill_rect(Rect::new(g.x - 1.0, g.y, 1.0, g.h), t.s(0x131718));
    // The waveform behind (the peaks, scaled to the grid's height, centred).
    waveform(ui, p, g, g.x, g.right(), t.s(0x4a5257));
    // The sung pitch curve across the whole grid.
    curve(ui, p, track, 0, track.f0.len(), t.h(CURVE));
    // The note blocks, NewTone-style: a soft orange box with the sung pitch curve and the
    // waveform inside it (the v0.13.14 grid drew the curve over the whole grid and the opaque
    // blocks over it, so the curve vanished inside the blocks; on a real acapella the blocks
    // themselves were missing too). The blocks are drawn before the result line, and their
    // hits are registered here so a drag lands on the visible block.
    for (i, n) in p.notes.iter().enumerate() {
        let r = p.note_rect(n);
        if r.right() < g.x || r.x > g.right() {
            continue;
        }
        let sel = p.selected == Some(i);
        ui.c.fill_rect(r, t.h(BLOCK));
        ui.c.stroke_rrect(r, 1.0, 1.0, t.h(if sel { BLOCK_SEL } else { 0x8a5a28 }));
        // The curve and the waveform inside the block, clipped to it.
        ui.c.push_clip(r);
        waveform(ui, p, g, r.x.max(g.x), r.right().min(g.right()), t.s(0xd8dde2));
        curve(ui, p, track, n.s, n.e, t.s(0x3a2408));
        ui.c.pop_clip();
        let hov = ui.hit(r, Action::Pitch(PCAct::Note(i)), "Drag up or down to correct the note");
        if hov && !sel {
            ui.c.stroke_rrect(r, 1.0, 1.5, t.tx(0xffffff));
        }
        if r.w > 18.0 {
            label(ui, Font::new(11), r.cx(), r.cy(), 0, t.s(0x1a1208), &pitch::note_name(n.target.round() as i32));
        }
    }
    // The result line (the pitch after correction).
    if !p.curve.is_empty() {
        let mut pts: Vec<(f32, f32)> = Vec::new();
        for (fi, &sh) in p.curve.iter().enumerate() {
            let f = track.f0[fi];
            if f <= 0.0 {
                if pts.len() > 1 {
                    ui.c.polyline(&pts, 1.5, t.h(RESULT));
                }
                pts.clear();
                continue;
            }
            let x = p.x_of(track.frame_secs(fi));
            if x < g.x || x > g.right() {
                continue;
            }
            pts.push((x, p.y_of(psola::midi_of(f64::from(f)) + f64::from(sh))));
        }
        if pts.len() > 1 {
            ui.c.polyline(&pts, 1.5, t.h(RESULT));
        }
    }
    // The preview playhead: an orange line at the playing position, on top of the grid.
    if let Some(pos) = p.preview_pos() {
        let x = p.x_of(pos);
        if x >= g.x && x <= g.right() {
            ui.c.fill_rect(Rect::new(x - 1.0, g.y, 2.0, g.h), t.h(0xfb9531));
        }
    }
}

/// The waveform's peak columns for `x0..x1` (1 px columns, scaled to the grid's height).
fn waveform(ui: &mut Ui, p: &pc::PitchCorrectUi, g: Rect, x0: f32, x1: f32, col: Color) {
    if p.peaks.is_empty() {
        return;
    }
    let n = p.peaks.len() as f64;
    let mid = g.y + g.h / 2.0;
    let amp = g.h / 2.0 * 0.92;
    let mut x = x0;
    while x < x1 {
        let secs = p.secs_of(x);
        let idx = ((secs / p.secs().max(0.001)) * n).floor() as usize;
        if let Some(&(mn, mx)) = p.peaks.get(idx.min(p.peaks.len() - 1)) {
            let y0 = mid - mx * amp;
            let y1 = mid - mn * amp;
            if y1 > y0 {
                ui.c.line(x, y0.max(g.y), x, y1.min(g.bottom()), 1.0, col);
            }
        }
        x += 1.0;
    }
}

/// The sung pitch curve for frames `s..e`, breaking at unvoiced frames and at the grid's edges.
fn curve(ui: &mut Ui, p: &pc::PitchCorrectUi, track: &psola::PitchTrack, s: usize, e: usize, col: Color) {
    let g = p.grid_rect();
    let mut pts: Vec<(f32, f32)> = Vec::new();
    let mut flush = |pts: &mut Vec<(f32, f32)>| {
        if pts.len() > 1 {
            ui.c.polyline(pts, 1.5, col);
        }
        pts.clear();
    };
    for fi in s..e.min(track.f0.len()) {
        let f = track.f0[fi];
        if f <= 0.0 {
            flush(&mut pts);
            continue;
        }
        let x = p.x_of(track.frame_secs(fi));
        if x < g.x || x > g.right() {
            flush(&mut pts);
            continue;
        }
        pts.push((x, p.y_of(psola::midi_of(f64::from(f)))));
    }
    flush(&mut pts);
}
