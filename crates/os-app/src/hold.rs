// Copyright (C) 2026 ItsAlphaNeon
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! Click-and-hold & special gesture functions (General ▸ Input): with the check on, a held click that doesn't move
//! does more.
//! - Piano roll, Draw tool, on empty grid: the note placed on the press changes type every [`PERIOD`] while the button
//!   stays down, plain, slide, porta, plain again and so on, and keeps the type it has when the button comes up.
//! - Piano roll, on a note (the notes that press moves): after [`PERIOD`] a copy is picked up and follows the mouse as
//!   a moved note does; the release drops it and the original stays. The copy starts one snap step after the
//!   original, so without a move it lands there, never hidden under it.
//! - Playlist, on a clip: the same pick-up of a copy. On empty grid nothing new happens.
//!
//! A move of more than [`SLOP`] pixels first is an ordinary drag and ends the hold; short clicks work as before. The
//! app's tick drives the timer ([`App::hold_tick`]), as the hold happens without mouse events. A gesture is one undo
//! step: the snapshot its press already takes, which a clone renames to its history name ("Piano roll clone note",
//! "Playlist clone clip"; spec: ui/settings-choices.md "Undo history: the four checks").
//!
// spec: ui/settings-choices.md "Input: Click-and-hold and both mouse buttons (2026-10-16)"

use std::time::{Duration, Instant};

use os_model::Note;

use crate::app::{App, Drag};
use crate::playlist::{self as pl, PlDrag};
use crate::{piano, prefs};

/// How long a click is held before its note changes type, or its copy is picked up; then again for each change.
pub const PERIOD: Duration = Duration::from_millis(750);

/// Logical pixels the mouse may move, across or down, before a hold becomes an ordinary drag.
pub const SLOP: f32 = 4.0;

/// What a held click does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The Draw tool's new note: its type cycles.
    NewNote,
    /// Notes being moved: copies are picked up.
    Notes,
    /// Clips being moved: copies are picked up.
    Clips,
}

/// A held click that has not moved yet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hold {
    /// When the button went down.
    pub at: Instant,
    /// Where the mouse was then.
    pub from: (f32, f32),
    pub kind: Kind,
    /// Whole periods counted so far.
    pub periods: u32,
}

/// A note's type as a held click cycles it (crate::piano::NoteType).
pub use crate::piano::NoteType;

impl App {
    /// A press just started a drag of `kind`'s sort: with the check on, it is held from now.
    pub(crate) fn hold_start(&mut self, kind: Kind) {
        self.hold = prefs::check(&prefs::CLICK_AND_HOLD).then(|| Hold { at: Instant::now(), from: self.mouse, kind, periods: 0 });
    }

    /// The mouse moved to (`x`, `y`): further than [`SLOP`] from the press, the hold ends and the drag goes on as one.
    pub(crate) fn hold_moved(&mut self, x: f32, y: f32) {
        if self.hold.is_some_and(|h| (x - h.from.0).abs().max((y - h.from.1).abs()) > SLOP) {
            self.hold = None;
        }
    }

    /// The hold's timer at `now` (the tick's clock; tests pass their own).
    pub fn hold_tick(&mut self, now: Instant) {
        let Some(h) = self.hold else { return };
        let periods = (now.saturating_duration_since(h.at).as_secs_f64() / PERIOD.as_secs_f64()) as u32;
        if periods == h.periods {
            return;
        }
        match h.kind {
            Kind::NewNote => {
                let Some(Drag::NoteMove { orig, .. }) = &self.drag else {
                    self.hold = None;
                    return;
                };
                let Some(&(i, _)) = orig.first() else { return };
                if let Some(n) = piano::pattern_mut(&mut self.state).notes.get_mut(i) {
                    NoteType::after(periods).apply(n);
                }
                self.state.piano.dirty = true;
                self.hold = Some(Hold { periods, ..h });
                self.damage_piano();
            }
            Kind::Notes => {
                self.hold = None;
                self.pick_up_notes(true);
            }
            Kind::Clips => {
                self.hold = None;
                self.pick_up_clips();
            }
        }
    }

    /// The moved notes are copied: the originals go back to where they were, the copies (selected when the
    /// originals were) are dragged from here on, starting one snap step later (a step without a snap) when `step`.
    /// A Shift+drag picks them up on its first move, without the step (spec: ui/piano-roll.md §8).
    pub(crate) fn pick_up_notes(&mut self, step: bool) {
        let Some(Drag::NoteMove { x0, y0, orig }) = self.drag.clone() else { return };
        let (Some(g), Some(ch)) = (self.piano_geom(), piano::channel(&self.state)) else { return };
        let s = &mut self.state;
        crate::history::rename(s, "Piano roll clone note");
        let selected = !s.piano.selection(s.pattern, Some(ch)).is_empty();
        let p = piano::pattern_mut(s);
        for &(i, o) in &orig {
            if let Some(n) = p.notes.get_mut(i) {
                n.position = o.position;
                n.key = o.key;
            }
        }
        let first = p.notes.len();
        p.notes.extend(orig.iter().map(|&(_, o)| o));
        let copies: Vec<(usize, Note)> = orig.iter().enumerate().map(|(k, &(_, o))| (first + k, o)).collect();
        if selected {
            s.piano.select(s.pattern, ch, (first..first + copies.len()).collect());
        }
        let unit = crate::piano_snap::unit(s).unwrap_or(u32::from(s.project.ppq.max(4)) / 4);
        let x0 = if step { x0 - unit as f32 * g.ppt } else { x0 };
        s.piano.dirty = true;
        self.drag = Some(Drag::NoteMove { x0, y0, orig: copies.clone() });
        self.drag_notes(x0, y0, &copies, false);
        self.damage_piano();
    }

    /// The moved clips are copied (`playlist::clone_clips`); the copies are dragged from here on, starting one snap
    /// step later (a step without a snap).
    fn pick_up_clips(&mut self) {
        let Some(Drag::Pl(PlDrag::Move { x0, y0, orig, fresh: false })) = self.drag.clone() else { return };
        let Some(grid) = self.pl_grid() else { return };
        crate::history::rename(&mut self.state, "Playlist clone clip");
        let copies = pl::clone_clips(&mut self.state, &orig);
        let g = pl::PGeom::new(&self.state, grid);
        let unit = match pl::grid_snap(&self.state) {
            pl::Snap::None => g.ppq / 4,
            sn => sn.ticks(g.ppq, g.bar_w),
        };
        // `fresh`: the copies are a change even where they end up.
        let d = PlDrag::Move { x0: x0 - unit as f32 * g.ppt, y0, orig: copies, fresh: true };
        self.drag = Some(Drag::Pl(d.clone()));
        pl::drag_move(self, d, grid);
        self.invalidate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Win;
    use crate::prefs::{set_check, CLICK_AND_HOLD};
    use os_ui::{Canvas, Rect};
    use winit::keyboard::Key;

    fn at(app: &App, ms: u64) -> Instant {
        app.hold.expect("held").at + Duration::from_millis(ms)
    }

    fn press(app: &mut App, x: f32, y: f32) {
        app.mouse_move(x, y);
        app.mouse_down();
    }

    fn undo(app: &mut App) {
        app.key(&Key::Character("z".into()), true, false);
    }

    /// The piano roll in front, its first channel's notes empty.
    fn piano_app(c: &mut Canvas) -> App {
        let mut app = App::new(None);
        app.state.z = vec![Win::PianoRoll];
        app.paint(c, None);
        piano::pattern_mut(&mut app.state).notes.clear();
        app.paint(c, None);
        app
    }

    /// A key in the middle of the visible rows.
    fn mid_key(app: &App) -> i32 {
        let (lo, hi) = app.piano_geom().expect("piano roll shown").visible_keys();
        (lo + hi) / 2
    }

    fn grid_point(app: &App, step: u32, key: i32) -> (f32, f32) {
        let g = app.piano_geom().expect("piano roll shown");
        let x = g.x_of((step * g.step) as f32) + 5.0;
        (x, g.y_of(key) + g.row / 2.0)
    }

    fn notes(app: &App) -> Vec<Note> {
        piano::notes(&app.state).to_vec()
    }

    // spec: ui/settings-choices.md "Input: Click-and-hold and both mouse buttons (2026-10-16)"
    /// Held on empty grid with the Draw tool, the new note's type changes every 0.75 s: plain, slide, porta, plain,
    /// slide; the release keeps the type it has (slide, then porta on a second note). Each is one undo step.
    #[test]
    fn a_held_new_note_cycles_its_type() {
        let Ok(mut c) = Canvas::new(1920, 1080, 1.0) else { return };
        set_check(&CLICK_AND_HOLD, true);
        let mut app = piano_app(&mut c);
        let k = mid_key(&app);
        let (x, y) = grid_point(&app, 2, k);
        press(&mut app, x, y);
        assert_eq!(notes(&app).len(), 1, "placed on the press");
        let ty = |app: &App| NoteType::of(&notes(app)[0]);
        let mut seen = Vec::new();
        for ms in [500, 760, 1510, 2290, 3020, 3770] {
            let now = at(&app, ms);
            app.hold_tick(now);
            seen.push(ty(&app));
        }
        use NoteType::{Plain, Porta, Slide};
        assert_eq!(seen, [Plain, Slide, Porta, Plain, Slide, Porta]);
        // Plain at 4.5 s, slide again at 5.25 s; released then, it stays a slide note (flags bit 0x0008).
        let now = at(&app, 4520);
        app.hold_tick(now);
        assert_eq!(ty(&app), Plain);
        let now = at(&app, 5300);
        app.hold_tick(now);
        app.mouse_up();
        assert!(app.hold.is_none());
        assert_eq!(notes(&app)[0].flags & Note::SLIDE, Note::SLIDE);
        assert!(!notes(&app)[0].porta());
        // A second note held to porta keeps its own portamento switch (byte 19 value 16).
        let (x, y) = grid_point(&app, 8, k + 4);
        press(&mut app, x, y);
        let now = at(&app, 1600);
        app.hold_tick(now);
        app.mouse_up();
        let n = *notes(&app).iter().find(|n| i32::from(n.key) == k + 4).unwrap();
        assert_eq!((n.group & Note::PORTA, n.slide()), (Note::PORTA, false));
        // The piano roll draws the two marks: the notes' pictures differ from a plain note's at their right ends.
        app.paint(&mut c, None);
        let g = app.piano_geom().unwrap();
        let shot = |c: &Canvas, r: Rect| -> Vec<u32> {
            let mut px = vec![0u32; 1920 * 1080];
            c.copy_to_xrgb(&mut px);
            let (x0, x1, y0, y1) = (r.right() as usize - 10, r.right() as usize - 1, r.y as usize + 1, r.bottom() as usize - 1);
            (y0..y1).flat_map(|y| px[y * 1920 + x0..y * 1920 + x1].to_vec()).collect()
        };
        let (slide, porta) = (notes(&app)[0], n);
        let marked = (shot(&c, g.note_rect(&slide).unwrap()), shot(&c, g.note_rect(&porta).unwrap()));
        for n in piano::pattern_mut(&mut app.state).notes.iter_mut() {
            NoteType::Plain.apply(n);
        }
        app.paint(&mut c, None);
        assert_ne!(marked.0, shot(&c, g.note_rect(&slide).unwrap()), "the slide triangle");
        assert_ne!(marked.1, shot(&c, g.note_rect(&porta).unwrap()), "the porta stroke");
        // One undo step per note: the second note goes, then the first.
        undo(&mut app);
        assert_eq!(notes(&app).len(), 1);
        undo(&mut app);
        assert!(notes(&app).is_empty());
        set_check(&CLICK_AND_HOLD, false);
    }

    // spec: ui/settings-choices.md "Input: Click-and-hold and both mouse buttons (2026-10-16)"
    /// Held on a note for 0.75 s, a copy is picked up; without a move it lands one snap step after the original,
    /// which stays. A move after the pick-up takes the copy along. Undo removes the copy in one step.
    #[test]
    fn a_held_note_is_cloned() {
        let Ok(mut c) = Canvas::new(1920, 1080, 1.0) else { return };
        set_check(&CLICK_AND_HOLD, true);
        let mut app = piano_app(&mut c);
        let (x, y) = grid_point(&app, 2, mid_key(&app));
        press(&mut app, x, y);
        app.mouse_up();
        let orig = notes(&app)[0];
        app.paint(&mut c, None);
        let unit = crate::piano_snap::unit(&app.state).expect("a snap");
        // Held, with a wobble under the slop: copied at 0.75 s, not before.
        let steps = app.state.history.len();
        press(&mut app, x, y);
        app.mouse_move(x + 2.0, y - 1.0);
        let now = at(&app, 700);
        app.hold_tick(now);
        assert_eq!(notes(&app).len(), 1);
        let now = at(&app, 760);
        app.hold_tick(now);
        assert_eq!(notes(&app).len(), 2, "a copy");
        assert!(app.hold.is_none());
        app.mouse_up();
        let ns = notes(&app);
        assert_eq!(ns[0], orig, "the original stays");
        assert_eq!((ns[1].position, ns[1].key), (orig.position + unit, orig.key), "one snap step later");
        assert_eq!(Note { position: orig.position, ..ns[1] }, orig, "a copy of it");
        assert_eq!(app.state.history.len(), steps + 1, "one step");
        assert_eq!(app.state.history.entries().last().map(|e| e.1), Some("Piano roll clone note"));
        undo(&mut app);
        assert_eq!(notes(&app), vec![orig], "one undo step");
        // A move after the pick-up: a semitone up and three steps later than the copy's start.
        app.paint(&mut c, None);
        let g = app.piano_geom().unwrap();
        press(&mut app, x, y);
        let now = at(&app, 800);
        app.hold_tick(now);
        app.mouse_move(x + 3.0 * g.step as f32 * g.ppt, y - g.row);
        app.mouse_up();
        let copy = *notes(&app).iter().find(|n| n.key == orig.key + 1).expect("moved copy");
        assert_eq!(copy.position, orig.position + 4 * unit);
        assert!(notes(&app).contains(&orig));
        set_check(&CLICK_AND_HOLD, false);
    }

    // spec: ui/piano-roll.md §8
    /// Shift+drag on a note drags a copy of it: the original stays, the copy keeps its key while Shift is held, and undo
    /// takes the copy away in one step. A Shift+click without a move copies nothing. On a selected note the whole
    /// selection is copied and the copies become the selection. Shift pressed during a plain drag keeps the notes on
    /// their keys and copies nothing.
    #[test]
    fn shift_drag_clones_notes() {
        let Ok(mut c) = Canvas::new(1920, 1080, 1.0) else { return };
        let mut app = piano_app(&mut c);
        let k = mid_key(&app);
        let (x, y) = grid_point(&app, 2, k);
        press(&mut app, x, y);
        app.mouse_up();
        let a = notes(&app)[0];
        app.paint(&mut c, None);
        let g = app.piano_geom().unwrap();
        let unit = crate::piano_snap::unit(&app.state).expect("a snap");
        let step = unit as f32 * g.ppt;
        app.shift = true;
        press(&mut app, x, y);
        app.mouse_up();
        assert_eq!(notes(&app), vec![a], "a Shift+click copies nothing");
        let steps = app.state.history.len();
        press(&mut app, x, y);
        app.mouse_move(x + 4.0 * step, y + 2.0 * g.row);
        app.mouse_up();
        app.shift = false;
        assert_eq!(notes(&app), vec![a, Note { position: a.position + 4 * unit, ..a }], "a copy, on the original's key");
        assert_eq!(app.state.history.len(), steps + 1, "one step");
        assert_eq!(app.state.history.entries().last().map(|e| e.1), Some("Piano roll clone note"));
        undo(&mut app);
        assert_eq!(notes(&app), vec![a], "one undo step");
        // Two notes selected: both are copied, and the copies are the selection.
        let (x2, y2) = grid_point(&app, 6, k + 3);
        press(&mut app, x2, y2);
        app.mouse_up();
        let b = *notes(&app).iter().find(|n| *n != &a).unwrap();
        let ch = piano::channel(&app.state).unwrap();
        app.state.piano.select(app.state.pattern, ch, vec![0, 1]);
        app.paint(&mut c, None);
        app.shift = true;
        press(&mut app, x, y);
        app.mouse_move(x + 8.0 * step, y - g.row);
        app.mouse_up();
        app.shift = false;
        let ns = notes(&app);
        let moved = |n: Note| Note { position: n.position + 8 * unit, ..n };
        assert_eq!(ns.len(), 4);
        assert!([a, b, moved(a), moved(b)].iter().all(|n| ns.contains(n)), "{ns:?}");
        let sel: Vec<Note> = app.state.piano.selection(app.state.pattern, Some(ch)).iter().map(|&i| ns[i]).collect();
        assert!(sel.len() == 2 && sel.contains(&moved(a)) && sel.contains(&moved(b)), "the copies are selected");
        undo(&mut app);
        // Shift pressed during a plain drag: the note stays on its key, nothing is copied.
        app.state.piano.clear_selection();
        app.paint(&mut c, None);
        press(&mut app, x, y);
        app.shift = true;
        app.mouse_move(x + step, y + 2.0 * g.row);
        app.mouse_up();
        app.shift = false;
        let ns = notes(&app);
        assert_eq!(ns.len(), 2, "no copy");
        assert!(ns.contains(&Note { position: a.position + unit, ..a }), "moved in time only: {ns:?}");
    }

    // v0.13.28: the resize handle, as FL Studio Mobile draws it.
    /// A selected note shows a pill on its right end: pressing the pill resizes
    /// the note — and every other selected note — while the note's body still
    /// moves it. One drag is one undo step.
    #[test]
    fn note_resize_handle_resizes_the_selection() {
        let Ok(mut c) = Canvas::new(1920, 1080, 1.0) else { return };
        let mut app = piano_app(&mut c);
        let k = mid_key(&app);
        let (x, y) = grid_point(&app, 2, k);
        press(&mut app, x, y);
        app.mouse_up();
        let (x2, y2) = grid_point(&app, 6, k + 2);
        press(&mut app, x2, y2);
        app.mouse_up();
        let before = notes(&app);
        assert_eq!(before.len(), 2);
        let ch = piano::channel(&app.state).unwrap();
        app.state.piano.select(app.state.pattern, ch, vec![0, 1]);
        app.paint(&mut c, None);
        let g = app.piano_geom().unwrap();
        let unit = crate::piano_snap::unit(&app.state).expect("a snap");
        let steps = app.state.history.len();
        let pill = piano::note_resize_pill(&g, &before[0]).expect("a pill");
        press(&mut app, pill.cx(), pill.cy());
        assert!(matches!(app.drag, Some(crate::app::Drag::NoteResize { .. })), "the pill resizes");
        app.mouse_move(pill.cx() + 2.0 * unit as f32 * g.ppt, pill.cy());
        app.mouse_up();
        let after = notes(&app);
        assert_eq!(after[0].length, before[0].length + 2 * unit, "lengthened by two steps");
        assert_eq!(after[1].length, before[1].length + 2 * unit, "the whole selection follows");
        assert_eq!(after[0].position, before[0].position, "a resize does not move");
        assert_eq!(after[0].key, before[0].key);
        assert_eq!(app.state.history.len(), steps + 1, "one drag, one undo step");
        undo(&mut app);
        assert_eq!(notes(&app), before, "one undo takes it back");
    }

    // v0.13.28: the handle is only drawn for selected notes.
    /// Pressing a note's body still moves it, and the old invisible end zone
    /// still resizes a note that has no handle (unselected).
    #[test]
    fn note_body_still_moves_and_old_end_zone_still_resizes() {
        let Ok(mut c) = Canvas::new(1920, 1080, 1.0) else { return };
        let mut app = piano_app(&mut c);
        let k = mid_key(&app);
        let (x, y) = grid_point(&app, 2, k);
        press(&mut app, x, y);
        app.mouse_up();
        let a = notes(&app)[0];
        app.paint(&mut c, None);
        let g = app.piano_geom().unwrap();
        let unit = crate::piano_snap::unit(&app.state).expect("a snap");
        // The body moves the note up a row, keeping its time and length.
        let nr = g.note_rect(&a).unwrap();
        press(&mut app, nr.cx(), nr.cy());
        assert!(matches!(app.drag, Some(crate::app::Drag::NoteMove { .. })), "the body moves");
        app.mouse_move(nr.cx(), nr.cy() - g.row);
        app.mouse_up();
        let b = notes(&app)[0];
        assert_eq!((b.key, b.position, b.length), (a.key + 1, a.position, a.length));
        // The old end zone (2 px in) still resizes an unselected note.
        app.paint(&mut c, None);
        let g = app.piano_geom().unwrap();
        let nr = g.note_rect(&b).unwrap();
        press(&mut app, nr.right() - 2.0, nr.cy());
        assert!(matches!(app.drag, Some(crate::app::Drag::NoteResize { .. })), "the old end zone resizes");
        app.mouse_move(nr.right() - 2.0 + unit as f32 * g.ppt, nr.cy());
        app.mouse_up();
        let d = notes(&app)[0];
        assert_eq!((d.position, d.length), (b.position, b.length + unit));
        // 20 px in from the end is past the handle's end band (v0.13.29: 14 px in)
        // and the old end zone: that press moves the note instead.
        app.paint(&mut c, None);
        let g = app.piano_geom().unwrap();
        let nr = g.note_rect(&d).unwrap();
        press(&mut app, nr.right() - 20.0, nr.cy());
        assert!(matches!(app.drag, Some(crate::app::Drag::NoteMove { .. })), "inside the body moves");
        app.mouse_up();
    }

    // v0.13.29: the handle must be grabbable by a finger, not just by a mouse at the
    // pill's centre — "susah banget di geser" (user 2026-12-03 19:20 WIB).
    /// The handle's press zone is finger-wide: it covers the note's right end
    /// (a third in at most, 10 px past the end, full row height), so a press that
    /// lands a finger's width off the pill still resizes — it never falls through
    /// to the note body (a move) or the empty grid beside it (a new note). The
    /// third cap is v0.13.41: a wider zone swallowed a short note's body whole.
    #[test]
    fn handle_grab_zone_is_finger_wide_and_never_falls_to_paint() {
        let Ok(mut c) = Canvas::new(1920, 1080, 1.0) else { return };
        let mut app = piano_app(&mut c);
        let k = mid_key(&app);
        let (x, y) = grid_point(&app, 2, k);
        press(&mut app, x, y);
        app.mouse_up();
        let a = notes(&app)[0];
        let ch = piano::channel(&app.state).unwrap();
        app.state.piano.select(app.state.pattern, ch, vec![0]);
        app.paint(&mut c, None);
        let g = app.piano_geom().unwrap();
        let nr = g.note_rect(&a).unwrap();
        let hit = piano::note_resize_hit(&g, &a, false).expect("a hit zone");
        assert!(hit.w >= 18.0, "finger-wide: {hit:?}");
        assert!(hit.contains(nr.right() - 6.0, nr.cy()), "6 px in from the end grabs");
        assert!(hit.contains(nr.right() + 10.0, nr.cy()), "10 px past the end grabs");
        assert!(hit.contains(nr.right(), nr.y + 1.0), "top of the row grabs");
        assert!(hit.contains(nr.right(), nr.bottom() - 1.0), "bottom of the row grabs");
        let unit = crate::piano_snap::unit(&app.state).expect("a snap");
        // 6 px in from the end: inside the right third — resize, not a move.
        press(&mut app, nr.right() - 6.0, nr.cy());
        assert!(matches!(app.drag, Some(crate::app::Drag::NoteResize { .. })), "6 px in still resizes");
        app.mouse_move(nr.right() - 6.0 + unit as f32 * g.ppt, nr.cy());
        app.mouse_up();
        assert_eq!(notes(&app).len(), 1, "no note created");
        assert_eq!(notes(&app)[0].length, a.length + unit, "and it lengthened");
        // 12 px past the end, on empty grid: resize, never a new note.
        app.paint(&mut c, None);
        let g = app.piano_geom().unwrap();
        let b = notes(&app)[0];
        let nr = g.note_rect(&b).unwrap();
        press(&mut app, nr.right() + 12.0, nr.cy());
        assert!(matches!(app.drag, Some(crate::app::Drag::NoteResize { .. })), "12 px past the end still resizes");
        app.mouse_move(nr.right() + 12.0 + unit as f32 * g.ppt, nr.cy());
        app.mouse_up();
        assert_eq!(notes(&app).len(), 1, "a missed handle press never paints a note");
        assert_eq!(notes(&app)[0].length, b.length + unit, "and it lengthened");
    }

    // v0.13.31: Select is the handle-manipulation mode (user 2026-12-03 20:45 WIB) — its grab zone reaches 30 px in
    // from the note's end, capped at the note's right third (v0.13.41), so a press 20 px in still resizes, while
    // a press past the third moves the note; in Draw that same press moves the note.
    #[test]
    fn select_mode_grabs_the_note_handle_from_further_in() {
        let Ok(mut c) = Canvas::new(1920, 1080, 1.0) else { return };
        let mut app = piano_app(&mut c);
        let k = mid_key(&app);
        let (x, y) = grid_point(&app, 2, k);
        press(&mut app, x, y);
        app.mouse_up();
        let a = notes(&app)[0];
        let ch = piano::channel(&app.state).unwrap();
        app.state.piano.select(app.state.pattern, ch, vec![0]);
        app.paint(&mut c, None);
        // Lengthen the note twice, so it is wide enough for the full Select band (a one-step note is 24 px).
        // The press is 6 px in: inside the one-step note's right third (v0.13.41), so it resizes.
        let unit = crate::piano_snap::unit(&app.state).expect("a snap");
        let g = app.piano_geom().unwrap();
        let nr = g.note_rect(&a).unwrap();
        press(&mut app, nr.right() - 6.0, nr.cy());
        app.mouse_move(nr.right() - 6.0 + 2.0 * unit as f32 * g.ppt, nr.cy());
        app.mouse_up();
        let a = notes(&app)[0];
        assert!(a.length >= 3 * unit, "three steps long: {}", a.length);
        app.state.piano.tool = piano::Tool::Select;
        app.paint(&mut c, None);
        let g = app.piano_geom().unwrap();
        let nr = g.note_rect(&a).unwrap();
        let hit = piano::note_resize_hit(&g, &a, true).expect("a hit zone");
        assert!(hit.w >= 40.0, "Select is finger-wide: {hit:?}");
        assert!(hit.contains(nr.right() - 20.0, nr.cy()), "20 px in grabs in Select");
        press(&mut app, nr.right() - 20.0, nr.cy());
        assert!(matches!(app.drag, Some(crate::app::Drag::NoteResize { .. })), "20 px in resizes in Select");
        app.mouse_up();
        // Past the note's right third: the body moves, even in Select. The point is
        // computed from the note's width, not a fixed offset: the lengthened note is
        // wider than three steps, so a fixed 26 px would still sit inside its
        // 30 px Select band.
        press(&mut app, nr.right() - nr.w / 3.0 - 2.0, nr.cy());
        assert!(matches!(app.drag, Some(crate::app::Drag::NoteMove { .. })), "past the right third moves in Select");
        app.mouse_up();
        // Back in Draw, the same press is past the 14 px band: it moves the note.
        app.state.piano.tool = piano::Tool::Draw;
        app.paint(&mut c, None);
        let g = app.piano_geom().unwrap();
        let nr = g.note_rect(&a).unwrap();
        press(&mut app, nr.right() - 26.0, nr.cy());
        assert!(matches!(app.drag, Some(crate::app::Drag::NoteMove { .. })), "26 px in moves in Draw");
        app.mouse_up();
    }

    // v0.13.41: the video of 2026-12-05 — a one-step C4/A3/F3 note, selected, in
    // Select: a finger grabbing the note's centre to move it landed in the Select
    // band (30 px in, pill outset 16 px) and resized the note instead. The resize
    // zone is capped at the note's right third, so the centre is a move again.
    #[test]
    fn a_short_selected_notes_centre_moves_in_select() {
        let Ok(mut c) = Canvas::new(1920, 1080, 1.0) else { return };
        let mut app = piano_app(&mut c);
        let k = mid_key(&app);
        let (x, y) = grid_point(&app, 2, k);
        press(&mut app, x, y);
        app.mouse_up();
        let a = notes(&app)[0];
        let ch = piano::channel(&app.state).unwrap();
        app.state.piano.select(app.state.pattern, ch, vec![0]);
        app.state.piano.tool = piano::Tool::Select;
        app.paint(&mut c, None);
        let g = app.piano_geom().unwrap();
        let nr = g.note_rect(&a).unwrap();
        // The note is one step (~24 px): its centre is 12 px in — past the right
        // third, so the press moves the note up a row, keeping time and length.
        press(&mut app, nr.cx(), nr.cy());
        assert!(matches!(app.drag, Some(crate::app::Drag::NoteMove { .. })), "the centre of a short selected note moves");
        app.mouse_move(nr.cx(), nr.cy() - g.row);
        app.mouse_up();
        let b = notes(&app)[0];
        assert_eq!((b.key, b.position, b.length), (a.key + 1, a.position, a.length));
    }

    // v0.13.29: the handle bug — a finger's tap that misses the resize handle must not leave a
    // stray note on the empty grid (tap-vs-drag, as the playlist's `PlDrag::PaintPending`).
    /// A touch tap on empty grid places nothing: no note, no undo step. A mouse click still
    /// places on the press, as before.
    #[test]
    fn draw_touch_tap_on_empty_grid_places_no_note() {
        let Ok(mut c) = Canvas::new(1920, 1080, 1.0) else { return };
        let mut app = piano_app(&mut c);
        let k = mid_key(&app);
        let (x, y) = grid_point(&app, 2, k);
        let steps = app.state.history.len();
        app.touch_press = true;
        press(&mut app, x, y);
        assert!(notes(&app).is_empty(), "nothing placed on the press");
        assert!(matches!(app.drag, Some(crate::app::Drag::NoteDrawPending { .. })), "pending, not placed");
        app.mouse_up();
        app.touch_press = false;
        assert!(notes(&app).is_empty(), "a touch tap on empty grid places nothing");
        assert_eq!(app.state.history.len(), steps, "no undo step either");
        // A mouse click on the same spot still places on the press.
        press(&mut app, x, y);
        assert_eq!(notes(&app).len(), 1, "a mouse click still places on the press");
        app.mouse_up();
        assert_eq!(app.state.history.len(), steps + 1, "one step");
    }

    // v0.13.29
    /// A touch drag from empty grid places the note where the finger came down, then moves it
    /// with the drag; one drag is one undo step, and one undo takes it back.
    #[test]
    fn draw_touch_drag_from_empty_grid_places_and_moves_the_note() {
        let Ok(mut c) = Canvas::new(1920, 1080, 1.0) else { return };
        let mut app = piano_app(&mut c);
        let k = mid_key(&app);
        let (x, y) = grid_point(&app, 2, k);
        let g = app.piano_geom().unwrap();
        let unit = crate::piano_snap::unit(&app.state).expect("a snap");
        let at = crate::piano_snap::place(&app.state, &g, g.tick_at(x), false);
        let steps = app.state.history.len();
        app.touch_press = true;
        press(&mut app, x, y);
        assert!(notes(&app).is_empty(), "nothing placed on the press");
        // Inside the touch slop (32 px at scale 1.0): still nothing.
        app.mouse_move(x + 5.0, y);
        assert!(notes(&app).is_empty(), "a wobble inside the slop places nothing");
        // Past it: three steps right.
        let step_px = unit as f32 * g.ppt;
        app.mouse_move(x + 3.0 * step_px, y);
        assert_eq!(notes(&app).len(), 1, "placed once the finger drags");
        app.mouse_up();
        app.touch_press = false;
        let n = notes(&app)[0];
        assert_eq!(n.key, k as u16, "same row");
        assert_eq!(n.position, at + 3 * unit, "placed at the press, dragged three steps");
        assert_eq!(app.state.history.len(), steps + 1, "one drag, one undo step");
        undo(&mut app);
        assert!(notes(&app).is_empty(), "one undo takes it back");
    }

    // v0.13.29
    /// A handle drag resizes the selection and creates no note; a marquee over a grid of notes
    /// selects them and creates none either — the pills follow the selection, they never spawn it.
    #[test]
    fn handle_drag_and_marquee_create_no_note() {
        let Ok(mut c) = Canvas::new(1920, 1080, 1.0) else { return };
        let mut app = piano_app(&mut c);
        let k = mid_key(&app);
        let (x, y) = grid_point(&app, 2, k);
        press(&mut app, x, y);
        app.mouse_up();
        let (x2, y2) = grid_point(&app, 6, k + 2);
        press(&mut app, x2, y2);
        app.mouse_up();
        let before = notes(&app);
        assert_eq!(before.len(), 2);
        let ch = piano::channel(&app.state).unwrap();
        app.state.piano.select(app.state.pattern, ch, vec![0, 1]);
        app.paint(&mut c, None);
        let g = app.piano_geom().unwrap();
        let unit = crate::piano_snap::unit(&app.state).expect("a snap");
        let pill = piano::note_resize_pill(&g, &before[0]).expect("a pill");
        press(&mut app, pill.cx(), pill.cy());
        assert!(matches!(app.drag, Some(crate::app::Drag::NoteResize { .. })), "the pill resizes");
        app.mouse_move(pill.cx() + 2.0 * unit as f32 * g.ppt, pill.cy());
        app.mouse_up();
        assert_eq!(notes(&app).len(), 2, "a handle drag creates no note");
        assert_eq!(notes(&app)[0].length, before[0].length + 2 * unit, "and still resizes");
        // A marquee over a grid: build one (4 ticks x 3 rows) and sweep it.
        let mut app = piano_app(&mut c);
        let ch = piano::channel(&app.state).unwrap();
        for row in 0..3 {
            for step in [2, 6, 10, 14] {
                let (nx, _) = grid_point(&app, step, k + row);
                let g = app.piano_geom().unwrap();
                let tick = crate::piano_snap::place(&app.state, &g, g.tick_at(nx), false);
                piano::add_note(&mut app.state, ch, tick, k + row);
            }
        }
        assert_eq!(notes(&app).len(), 12, "the grid");
        app.state.piano.tool = piano::Tool::Select;
        app.paint(&mut c, None);
        let (x0, y0) = grid_point(&app, 1, k + 3);
        let (x1, y1) = grid_point(&app, 15, k - 1);
        press(&mut app, x0, y0);
        assert!(matches!(app.drag, Some(crate::app::Drag::Marquee { .. })), "a marquee, not a note");
        app.mouse_move(x1, y1);
        app.mouse_up();
        assert_eq!(notes(&app).len(), 12, "a marquee creates no note");
        let sel = app.state.piano.selection(app.state.pattern, Some(ch));
        assert_eq!(sel.len(), 12, "the whole grid is selected");
    }

    // spec: ui/settings-choices.md "Input: Click-and-hold and both mouse buttons (2026-10-16)"
    /// A move of more than a few pixels before 0.75 s is an ordinary drag: the hold ends, nothing is copied and the
    /// new note keeps its type.
    #[test]
    fn a_move_cancels_the_hold() {
        let Ok(mut c) = Canvas::new(1920, 1080, 1.0) else { return };
        set_check(&CLICK_AND_HOLD, true);
        let mut app = piano_app(&mut c);
        let (x, y) = grid_point(&app, 2, mid_key(&app));
        press(&mut app, x, y);
        app.mouse_up();
        app.paint(&mut c, None);
        press(&mut app, x, y);
        let t0 = app.hold.unwrap().at;
        app.mouse_move(x + SLOP + 2.0, y);
        assert!(app.hold.is_none(), "an ordinary drag");
        app.hold_tick(t0 + Duration::from_secs(2));
        app.mouse_up();
        assert_eq!(notes(&app).len(), 1, "no copy");
        // A new note dragged early keeps its plain type.
        let (x, y) = grid_point(&app, 10, mid_key(&app) + 2);
        press(&mut app, x, y);
        let t0 = app.hold.unwrap().at;
        app.mouse_move(x, y + 12.0);
        app.hold_tick(t0 + Duration::from_secs(1));
        app.mouse_up();
        assert!(notes(&app).iter().all(|n| NoteType::of(n) == NoteType::Plain));
        set_check(&CLICK_AND_HOLD, false);
    }

    // spec: ui/settings-choices.md "Input: Click-and-hold and both mouse buttons (2026-10-16)"
    /// With the check off (the default), holds do nothing: a plain note, no copy of a note or of a clip.
    #[test]
    fn nothing_happens_with_the_check_off() {
        assert!(!prefs::check(&CLICK_AND_HOLD), "off by default");
        assert_eq!(prefs::find_check("Click-and-hold & special gesture functions"), Some(&CLICK_AND_HOLD));
        let Ok(mut c) = Canvas::new(1920, 1080, 1.0) else { return };
        let mut app = piano_app(&mut c);
        let (x, y) = grid_point(&app, 2, mid_key(&app));
        press(&mut app, x, y);
        assert!(app.hold.is_none());
        app.hold_tick(Instant::now() + Duration::from_secs(2));
        app.mouse_up();
        app.paint(&mut c, None);
        press(&mut app, x, y);
        assert!(app.hold.is_none());
        app.hold_tick(Instant::now() + Duration::from_secs(2));
        app.mouse_up();
        assert_eq!(notes(&app).len(), 1);
        assert_eq!(NoteType::of(&notes(&app)[0]), NoteType::Plain);
        let (mut app, clip) = playlist_app(&mut c);
        press(&mut app, clip.0, clip.1);
        assert!(app.hold.is_none());
        app.hold_tick(Instant::now() + Duration::from_secs(2));
        app.mouse_up();
        assert_eq!(pl::clips(&app.state).len(), 1);
    }

    /// The playlist in front with one pattern clip on track 1 at bar 2, and where to press on it.
    fn playlist_app(c: &mut Canvas) -> (App, (f32, f32)) {
        let mut app = App::new(None);
        app.state.z = vec![Win::Playlist];
        app.paint(c, None);
        pl::arr_mut(&mut app.state).clips.clear();
        let bar = 4 * u32::from(app.state.project.ppq);
        pl::place(&mut app.state, 0, bar);
        app.paint(c, None);
        let g = pl::PGeom::new(&app.state, app.pl_grid().unwrap());
        let body = g.body(&pl::clips(&app.state)[0]);
        (app, (body.cx(), body.cy()))
    }

    // spec: ui/settings-choices.md "Input: Click-and-hold and both mouse buttons (2026-10-16)"
    /// Held on a playlist clip for 0.75 s, a copy is picked up and lands one snap step later; the original stays and
    /// undo removes the copy. Held on empty grid: only the usual clip placed on the press.
    #[test]
    fn a_held_clip_is_cloned() {
        let Ok(mut c) = Canvas::new(1920, 1080, 1.0) else { return };
        set_check(&CLICK_AND_HOLD, true);
        let (mut app, (x, y)) = playlist_app(&mut c);
        let orig = pl::clips(&app.state)[0];
        let g = pl::PGeom::new(&app.state, app.pl_grid().unwrap());
        let unit = pl::grid_snap(&app.state).ticks(g.ppq, g.bar_w);
        let steps = app.state.history.len();
        press(&mut app, x, y);
        let now = at(&app, 700);
        app.hold_tick(now);
        assert_eq!(pl::clips(&app.state).len(), 1);
        let now = at(&app, 760);
        app.hold_tick(now);
        app.mouse_up();
        let cs = pl::clips(&app.state).to_vec();
        assert_eq!(cs.len(), 2, "a copy");
        assert_eq!(cs[0], orig, "the original stays");
        assert_eq!((cs[1].position, cs[1].track, cs[1].source), (orig.position + unit, orig.track, orig.source), "one snap step later");
        assert_eq!(app.state.history.len(), steps + 1, "one step");
        assert_eq!(app.state.history.entries().last().map(|e| e.1), Some("Playlist clone clip"));
        undo(&mut app);
        assert_eq!(pl::clips(&app.state).to_vec(), vec![orig], "one undo step");
        // Empty grid: the usual new clip, and nothing more while held.
        app.paint(&mut c, None);
        let empty = (g.grid.x + 10.0, y + 3.0 * g.rows.clip_h(0));
        press(&mut app, empty.0, empty.1);
        assert!(app.hold.is_none());
        app.hold_tick(Instant::now() + Duration::from_millis(2500));
        app.mouse_up();
        assert_eq!(pl::clips(&app.state).len(), 2, "the placed clip only");
        set_check(&CLICK_AND_HOLD, false);
    }
}
