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
    ui.hit(at(1.0, 1.0, pc::SIZE.0 - 30.0, 26.0), Action::WinDrag(Win::Pitch), "");
    let title = if p.name.is_empty() { "Pitch corrector".to_string() } else { format!("Pitch corrector - {}", p.name) };
    label(ui, Font::new(17), x0 + 7.0, y0 + 14.0, -1, t.text, &title);
    let close = at(pc::SIZE.0 - 19.0, 10.0, 10.0, 10.0);
    let hov = ui.hit(close.outset(4.0), Action::CloseWin(Win::Pitch), "Close");
    icons::draw(ui.c, Icon::Close, close.outset(1.0), if hov { t.tx(0xffffff) } else { t.glyph });

    // Toolbar: flatten, transpose, harmony, place.
    let has = p.track.is_some() && !p.notes.is_empty();
    let busy = p.busy.is_some();
    let by = 30.0f32;
    let mut bx = 8.0f32;
    let mut next = |w: f32| {
        let r = at(bx, by, w, 22.0);
        bx += w + 6.0;
        r
    };
    cycle(ui, next(52.0), &pc::sci_name(p.flatten), PCAct::FlattenCycle, "The note Flatten flattens to (C2–C5)");
    button(ui, next(64.0), "Datarin", PCAct::Flatten, "Flatten every note to the chosen note", has && !busy);
    button(ui, next(26.0), "-1", PCAct::Transpose(-1), "Shift every note down a semitone", has && !busy);
    button(ui, next(26.0), "+1", PCAct::Transpose(1), "Shift every note up a semitone", has && !busy);
    let sign = if p.harmony >= 0 { "+" } else { "" };
    cycle(ui, next(52.0), &format!("{sign}{}", p.harmony), PCAct::HarmonyCycle, "The harmony interval (+3/+4/+5/+7/+12/−5/−12)");
    button(ui, next(92.0), "Buat Harmoni", PCAct::MakeHarmony, "Render a harmony layer at the chosen interval", has && !busy);
    button(ui, next(118.0), "Pasang ke Track", PCAct::PlaceAudio, "Render the correction and place it as an audio clip", has && !busy);
    button(ui, next(92.0), "Pasang MIDI", PCAct::PlaceMidi, "Place the corrected notes as a MIDI pattern", has && !busy);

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
        label(ui, Font::new(13), x0 + 8.0, y0 + pc::SIZE.1 - 12.0, -1, t.text_dim, msg);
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
    // The semitone lines (a stronger line on each C) and the keys strip.
    let mut m = lo.floor() as i32;
    while (m as f64) <= hi + 1.0 {
        let y = p.y_of(m as f64 + 0.5);
        if y >= g.y && y <= g.bottom() {
            let is_c = m.rem_euclid(12) == 0;
            ui.c.line(g.x, y, g.right(), y, 1.0, t.s(if is_c { 0x3a4043 } else { 0x2a2e30 }));
            // The keys strip: white keys pale, black keys dark, C labelled.
            let ky = p.y_of(m as f64 + 1.0);
            let kh = p.y_of(m as f64) - ky;
            let black = matches!(m.rem_euclid(12), 1 | 3 | 6 | 8 | 10);
            ui.c.fill_rect(Rect::new(g.x - pc::KEYS_W, ky, pc::KEYS_W, kh), t.s(if black { 0x141617 } else { 0x3a3e40 }));
            if is_c {
                label(ui, Font::new(11), g.x - 4.0, ky + kh / 2.0, 1, t.text_dim, &pitch::note_name(m));
            }
        }
        m += 1;
    }
    // The waveform behind (the peaks, scaled to the grid's height, centred).
    if !p.peaks.is_empty() {
        let n = p.peaks.len() as f64;
        let mid = g.y + g.h / 2.0;
        let amp = g.h / 2.0 * 0.92;
        let mut x = g.x;
        while x < g.right() {
            let secs = p.secs_of(x);
            let idx = ((secs / p.secs().max(0.001)) * n).floor() as usize;
            if let Some(&(mn, mx)) = p.peaks.get(idx.min(p.peaks.len() - 1)) {
                let y0 = mid - mx * amp;
                let y1 = mid - mn * amp;
                if y1 > y0 {
                    ui.c.line(x, y0.max(g.y), x, y1.min(g.bottom()), 1.0, t.s(0x4a5257));
                }
            }
            x += 1.0;
        }
    }
    // The sung pitch curve.
    let mut pts: Vec<(f32, f32)> = Vec::new();
    for (fi, &f) in track.f0.iter().enumerate() {
        if f <= 0.0 {
            if pts.len() > 1 {
                ui.c.polyline(&pts, 1.5, t.h(CURVE));
            }
            pts.clear();
            continue;
        }
        let x = p.x_of(track.frame_secs(fi));
        if x < g.x || x > g.right() {
            continue;
        }
        pts.push((x, p.y_of(psola::midi_of(f64::from(f)))));
    }
    if pts.len() > 1 {
        ui.c.polyline(&pts, 1.5, t.h(CURVE));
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
    // The note blocks (topmost first so the hits land on the visible one).
    for (i, n) in p.notes.iter().enumerate() {
        let r = p.note_rect(n);
        if r.right() < g.x || r.x > g.right() {
            continue;
        }
        let sel = p.selected == Some(i);
        ui.c.fill_rect(r, t.h(BLOCK));
        ui.c.stroke_rrect(r, 1.0, 1.0, t.h(if sel { BLOCK_SEL } else { 0x8a5a28 }));
        let hov = ui.hit(r, Action::Pitch(PCAct::Note(i)), "Drag up or down to correct the note");
        if hov && !sel {
            ui.c.stroke_rrect(r, 1.0, 1.5, t.tx(0xffffff));
        }
        if r.w > 18.0 {
            label(ui, Font::new(11), r.cx(), r.cy(), 0, t.s(0x1a1208), &pitch::note_name(n.target.round() as i32));
        }
    }
}
