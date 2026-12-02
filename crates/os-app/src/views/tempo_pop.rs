// Copyright (C) 2026 apikun
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! The BPM popup (a tap on the tempo box, v0.13.20): the tempo in large digits, the time signature, the
//! −10/−1/+1/+10 step buttons, the TAP button and the dial — dragging the large digits changes the tempo.
//! The popup is small on purpose: it must fit a phone screen (~873x393 logical) with room to spare.

use os_ui::kit::lemon as lk;
use os_ui::{Color, Font, Rect};

use super::{FrameInfo, Look};
use crate::app::{Action, State, Ui, Win};
use crate::icons::{self, Icon};
use crate::tempo_pop::{self, TempoPopAct};

/// The popup's size (logical px): wide enough for five buttons, short enough for a phone.
pub const SIZE: (f32, f32) = (320.0, 210.0);

/// The large digits: the dial's area (press and drag changes the tempo).
const DIAL: Rect = Rect::new(20.0, 34.0, 280.0, 68.0);
/// The step / TAP buttons: five of them, 52 px wide, 8 px apart, 42 px tall.
const BTN_Y: f32 = 130.0;
const BTN_H: f32 = 42.0;
const BTN_W: f32 = 52.0;
const BTN_GAP: f32 = 8.0;

pub fn rect(s: &State) -> Rect {
    Rect::new(s.tempo_pop.pos.0, s.tempo_pop.pos.1, SIZE.0, SIZE.1)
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

/// A step / TAP button: its face and label, the action on press.
fn button(ui: &mut Ui, r: Rect, text: &str, act: TempoPopAct, hint: &'static str, lit: f32) {
    let hov = ui.hit(r, Action::TempoPop(act), hint);
    super::button_face(ui, r, if hov { Look::Hover } else { Look::Off });
    if lit > 0.0 {
        // A tap's flash (as the tapper's pad lights): the brand colour over the button, fading out.
        let t = ui.t;
        let col = t.brand_lit(os_theme::design::lemon::MAIN).with_alpha((lit * 90.0).round() as u8);
        ui.c.fill_rrect(r.inset(1.0), 4.0, col);
    }
    let t = ui.t;
    label(ui, Font::new(15), r.cx(), r.cy(), 0, if hov { t.tx(0xffffff) } else { t.text }, text);
}

pub fn paint(ui: &mut Ui, s: &State, _f: &FrameInfo) {
    let t = ui.t;
    let win = rect(s);
    let (x0, y0) = (win.x, win.y);
    let at = |x: f32, y: f32, w: f32, h: f32| Rect::new(x0 + x, y0 + y, w, h);
    let lemon = super::lemon(ui);
    let (bg, line) = (t.s(0x2f3335), t.s(0x16191a));
    if lemon {
        lk::outlined(ui.c, win, lk::r_panel(t), line, bg);
    } else {
        ui.c.fill_rect(win, line);
        ui.c.fill_rect(win.inset(1.0), bg);
    }
    ui.hit(win, Action::Swallow, "");
    // Title: the bar moves the window; neither has a hint.
    ui.hit(at(1.0, 1.0, SIZE.0 - 2.0, 28.0), Action::WinDrag(Win::Tempo), "");
    label(ui, Font::new(17), x0 + 12.0, y0 + 14.0, -1, t.text, "Tempo");
    let close = at(SIZE.0 - 24.0, 8.0, 10.0, 10.0);
    let hov = ui.hit(close.outset(3.0), Action::CloseWin(Win::Tempo), "Close");
    icons::draw(ui.c, Icon::Close, close.outset(1.0), if hov { t.tx(0xffffff) } else { t.glyph });

    // The large digits: the tempo, whole and fraction, sharing a baseline — and the dial: a drag on them
    // changes the tempo (a finger has no room to drag the toolbar's tempo box up).
    let dial = at(DIAL.x, DIAL.y, DIAL.w, DIAL.h);
    ui.hit(dial, Action::TempoPop(TempoPopAct::Dial), "Tempo (drag: change the tempo)");
    let whole = format!("{}", s.tempo.trunc() as i64);
    let frac = format!(".{:03}", ((s.tempo.fract()) * 1000.0).round() as i64 % 1000);
    let wf = ui.c.fit_font(Font::light(48, 0), &whole, 190.0);
    let ff = Font::light(20, 0);
    let ww = ui.c.text_width(wf, &whole);
    let fw = ui.c.text_width(ff, &frac);
    let nx = dial.cx() - (ww + fw) / 2.0;
    let digits = if lemon { t.text } else { t.glyph };
    ui.c.text(wf, nx.round(), (dial.y + 2.0).round(), digits, &whole);
    ui.c.text(ff, (nx + ww).round(), (dial.y + 24.0).round(), t.glyph_dim.shade(0.3), &frac);

    // The time signature, as the time display reads it.
    label(ui, Font::new(13), win.cx(), y0 + 114.0, 0, t.text_dim, &tempo_pop::time_text(s));

    // −10/−1 on the left, +1/+10 on the right, TAP in the middle.
    let steps: [(i32, &str); 4] = [(-10, "−10"), (-1, "−1"), (1, "+1"), (10, "+10")];
    let mut x = 14.0;
    for (i, (step, text)) in steps.into_iter().enumerate() {
        if i == 2 {
            // The TAP button sits between −1 and +1.
            button(ui, at(x, BTN_Y, BTN_W, BTN_H), "TAP", TempoPopAct::Tap, "Tap to the beat to set the tempo", s.tempo_pop.flash);
            x += BTN_W + BTN_GAP;
        }
        button(ui, at(x, BTN_Y, BTN_W, BTN_H), text, TempoPopAct::Step(step), "Change the tempo", 0.0);
        x += BTN_W + BTN_GAP;
    }

    label(ui, Font::new(12), win.cx(), y0 + 194.0, 0, t.text_faint, "Tap to the beat, or drag the number");
}
