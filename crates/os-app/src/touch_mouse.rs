// Copyright (C) 2026 ItsAlphaNeon
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! Android: touches are the mouse. One finger owns the pointer: it comes down as a move onto
//! the spot and a left press, moves as the finger does, and lifts as a release. A finger held
//! still is a right click — the app's menus are right-click menus, and touch has no second
//! button. A second finger starts a pinch: the two fingers' spread zooms the playlist / piano
//! roll around their midpoint, and the owner's drag ends so the pinch does not drag anything.
//! Moving both fingers together pans the view under their midpoint (v0.13.31 — the scroll bars
//! are gone, so two fingers pan and pinch). When a pinching finger lifts, the remaining finger
//! takes the pointer back with a fresh press, so one finger is the mouse again without lifting. The mouse events go back through
//! `window_event`, so the app's own logic — the double-click timing, the drags, the scroll bars —
//! is the exact desktop one. Not to be confused with the Touch controller (`touch`), the MIDI
//! pads window.

use std::time::{Duration, Instant};

use winit::event::{ElementState, MouseButton, Touch, TouchPhase, WindowEvent};

/// A finger held still this long is a right click.
const HOLD: Duration = Duration::from_millis(550);
/// A finger that moved further than this (physical px) is dragging, not holding: its lift is no right click
/// (v0.13.31 — a slow one-step note drag is ~30 physical px, and the old shared 32 px slop long-pressed it
/// and undid the move on lift). A finger's tremble is up to 20 px (the wobble tests), so the threshold sits
/// just above that. A shorter drag still long-presses, and its press's step is undone by `mouse_down_right`
/// — that is what takes back a wobble's accidental move (a 20 px wobble moves a playlist clip a whole beat
/// at a coarse zoom) and a click-and-hold clone; a deliberate drag never reaches that code at all.
const HOLD_STILL_PX: f64 = 22.0;
/// Fingers closer than this are not a pinch (physical px): their spread is noise, not a zoom.
const PINCH_MIN: f64 = 2.0;

/// One pinch step: the zoom factor since the last touch event, around the fingers' midpoint
/// (physical px, as the touch locations are).
#[derive(Clone, Copy, Debug)]
pub struct Pinch {
    /// The multiplicative zoom factor: > 1 spreads (zoom in), < 1 pinches (zoom out).
    pub factor: f32,
    /// The midpoint's x.
    pub x: f64,
    /// The midpoint's y.
    pub y: f64,
}

/// One pan step: how far the two fingers' midpoint moved since the last touch event (physical
/// px), and where the midpoint is now — the view follows the fingers (v0.13.31: the scroll bars
/// are gone, so a two-finger drag pans the piano roll / playlist as well as pinching to zoom).
#[derive(Clone, Copy, Debug)]
pub struct Pan {
    /// The midpoint's move in x since the last event.
    pub dx: f64,
    /// The midpoint's move in y since the last event.
    pub dy: f64,
    /// The midpoint's x.
    pub x: f64,
    /// The midpoint's y.
    pub y: f64,
}

/// The touch state between events (one per window; the main window is Android's only one).
#[derive(Default)]
pub struct TouchMouse {
    /// The finger that owns the pointer; other fingers' moves are ignored.
    owner: Option<u64>,
    /// Where the press sits, for the hold-vs-drag distance.
    down: Option<(f64, f64)>,
    /// When the press came down.
    at: Option<Instant>,
    /// The owner's last position (physical px).
    pos: Option<(f64, f64)>,
    /// The second finger of a pinch, if one is down.
    second: Option<u64>,
    /// The second finger's last position (physical px).
    second_pos: Option<(f64, f64)>,
    /// The fingers' distance at the last touch event (physical px).
    pinch_dist: Option<f64>,
    /// A pinch step the last event produced, for `take_pinch`.
    pinch: Option<Pinch>,
    /// The fingers' midpoint at the last touch event (physical px): a pan step is its move since then.
    last_mid: Option<(f64, f64)>,
    /// A pan step the last event produced, for `take_pan`.
    pan: Option<Pan>,
    /// The last batch synthesized a right-click for a held-still finger: the app's `mouse_down_right`
    /// reads it as "this right press is a touch long-press". Cleared on the next touch event.
    pub long_press: bool,
}

impl TouchMouse {
    /// A pinch step the last touch event produced, if any. One per event at most: the factor is
    /// the spread's change since the previous event, so the app just multiplies by it.
    pub fn take_pinch(&mut self) -> Option<Pinch> {
        self.pinch.take()
    }

    /// A pan step the last touch event produced, if any: the midpoint's move since the previous
    /// event, so the app just moves the view by it. One per event at most.
    pub fn take_pan(&mut self) -> Option<Pan> {
        self.pan.take()
    }

    /// The pinch step this move stands for, if the two fingers are spread wide enough to mean a
    /// zoom. Records the new distance either way, so a step never counts twice. Also records a
    /// pan step when the midpoint moved: a two-finger drag pans, whether or not the spread
    /// changed.
    fn pinch_step(&mut self) {
        let (Some((x0, y0)), Some((x1, y1)), Some(d0)) = (self.pos, self.second_pos, self.pinch_dist) else { return };
        let d = (x1 - x0).hypot(y1 - y0);
        let mid = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        if let Some((mx, my)) = self.last_mid {
            let (dx, dy) = (mid.0 - mx, mid.1 - my);
            if dx.hypot(dy) > 0.5 {
                self.pan = Some(Pan { dx, dy, x: mid.0, y: mid.1 });
            }
        }
        self.last_mid = Some(mid);
        if d > PINCH_MIN && d0 > PINCH_MIN {
            let factor = (d / d0) as f32;
            if factor.is_finite() && (factor - 1.0).abs() > 0.0005 {
                self.pinch = Some(Pinch { factor, x: mid.0, y: mid.1 });
            }
        }
        self.pinch_dist = Some(d);
    }

    /// The pointer back as a fresh left press at `at`: the move onto the spot, then the press.
    /// The hold timer restarts here, so a finger that held on through a pinch does not right
    /// click the moment the pinch ends.
    fn repress(device_id: winit::event::DeviceId, at: (f64, f64)) -> Vec<WindowEvent> {
        let at = winit::dpi::PhysicalPosition::new(at.0, at.1);
        vec![
            WindowEvent::CursorMoved { device_id, position: at },
            WindowEvent::MouseInput { device_id, state: ElementState::Pressed, button: MouseButton::Left },
        ]
    }

    /// The mouse events a touch stands for, in order.
    pub fn event(&mut self, t: Touch) -> Vec<WindowEvent> {
        self.long_press = false;
        self.pinch = None;
        self.pan = None;
        let at = winit::dpi::PhysicalPosition::new(t.location.x, t.location.y);
        let move_to = WindowEvent::CursorMoved { device_id: t.device_id, position: at };
        let here = (t.location.x, t.location.y);
        match t.phase {
            // The first finger down: move onto the spot, then press.
            TouchPhase::Started if self.owner.is_none() => {
                self.owner = Some(t.id);
                self.down = Some(here);
                self.pos = Some(here);
                self.at = Some(Instant::now());
                vec![move_to, WindowEvent::MouseInput { device_id: t.device_id, state: ElementState::Pressed, button: MouseButton::Left }]
            }
            // A second finger down: the pinch starts, and the owner's drag ends — a left release
            // — so the pinch moves the zoom and nothing else. The midpoint is the pan's start.
            TouchPhase::Started if self.second.is_none() => {
                self.second = Some(t.id);
                self.second_pos = Some(here);
                if let Some((x0, y0)) = self.pos {
                    self.pinch_dist = Some((here.0 - x0).hypot(here.1 - y0));
                    self.last_mid = Some(((here.0 + x0) / 2.0, (here.1 + y0) / 2.0));
                }
                self.down = None;
                self.at = None;
                vec![WindowEvent::MouseInput { device_id: t.device_id, state: ElementState::Released, button: MouseButton::Left }]
            }
            TouchPhase::Moved if self.second == Some(t.id) => {
                self.second_pos = Some(here);
                self.pinch_step();
                Vec::new()
            }
            TouchPhase::Moved if self.owner == Some(t.id) && self.second.is_some() => {
                // The owner's move during a pinch is a pinch step, not a drag: no mouse event.
                self.pos = Some(here);
                self.pinch_step();
                Vec::new()
            }
            TouchPhase::Moved if self.owner == Some(t.id) => {
                self.pos = Some(here);
                if let Some((x0, y0)) = self.down {
                    let dx = x0 - t.location.x;
                    let dy = y0 - t.location.y;
                    // A finger that travelled this far is a drag, not a hold: past the stillness threshold
                    // the lift is no right click (`HOLD_STILL_PX`, physical px — v0.13.31, not the shared
                    // touch slop, which is wider).
                    if dx * dx + dy * dy > HOLD_STILL_PX * HOLD_STILL_PX {
                        self.down = None;
                        self.at = None;
                    }
                }
                vec![move_to]
            }
            // The second finger lifts: the pinch ends and the owner takes the pointer back with a
            // fresh press, so one finger is the mouse again without lifting.
            TouchPhase::Ended | TouchPhase::Cancelled if self.second == Some(t.id) => {
                self.second = None;
                self.second_pos = None;
                self.pinch_dist = None;
                self.last_mid = None;
                let Some(pos) = self.pos else { return Vec::new() };
                self.down = Some(pos);
                self.at = Some(Instant::now());
                Self::repress(t.device_id, pos)
            }
            // The owner lifts during a pinch: the pinch ends and the second finger owns the
            // pointer, with a fresh press at its spot.
            TouchPhase::Ended | TouchPhase::Cancelled if self.owner == Some(t.id) && self.second.is_some() => {
                let id = self.second.take().expect("second finger");
                let pos = self.second_pos.take().expect("second finger's spot");
                self.pinch_dist = None;
                self.last_mid = None;
                self.owner = Some(id);
                self.pos = Some(pos);
                self.down = Some(pos);
                self.at = Some(Instant::now());
                Self::repress(t.device_id, pos)
            }
            // Up: a release; a held-still finger also right clicks, as a full click (the menus
            // open on the press and stay open: popups close on the next press, not the release).
            TouchPhase::Ended if self.owner == Some(t.id) => {
                self.owner = None;
                self.pos = None;
                let long = self.at.is_some_and(|a| a.elapsed() >= HOLD);
                self.down = None;
                self.at = None;
                let mut v = vec![WindowEvent::MouseInput { device_id: t.device_id, state: ElementState::Released, button: MouseButton::Left }];
                if long {
                    self.long_press = true;
                    let press_right = WindowEvent::MouseInput { device_id: t.device_id, state: ElementState::Pressed, button: MouseButton::Right };
                    let release_right = WindowEvent::MouseInput { device_id: t.device_id, state: ElementState::Released, button: MouseButton::Right };
                    v.extend([press_right, release_right]);
                }
                v
            }
            // A cancelled finger leaves the same way, without the right click.
            TouchPhase::Cancelled if self.owner == Some(t.id) => {
                self.owner = None;
                self.pos = None;
                self.down = None;
                self.at = None;
                vec![WindowEvent::MouseInput { device_id: t.device_id, state: ElementState::Released, button: MouseButton::Left }]
            }
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::dpi::PhysicalPosition;

    fn touch(id: u64, phase: TouchPhase, x: f64, y: f64) -> Touch {
        Touch { device_id: winit::event::DeviceId::dummy(), phase, location: PhysicalPosition::new(x, y), force: None, id }
    }

    fn is_press(e: &WindowEvent) -> bool {
        matches!(e, WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. })
    }

    fn is_release(e: &WindowEvent) -> bool {
        matches!(e, WindowEvent::MouseInput { state: ElementState::Released, button: MouseButton::Left, .. })
    }

    fn is_move(e: &WindowEvent) -> bool {
        matches!(e, WindowEvent::CursorMoved { .. })
    }

    /// One finger is still the mouse: press, move, release, and no pinch anywhere.
    #[test]
    fn one_finger_is_still_the_mouse() {
        let mut t = TouchMouse::default();
        let ev = t.event(touch(1, TouchPhase::Started, 100.0, 100.0));
        assert_eq!(ev.len(), 2, "move onto the spot, then press");
        assert!(is_move(&ev[0]) && is_press(&ev[1]));
        assert!(t.take_pinch().is_none());
        let ev = t.event(touch(1, TouchPhase::Moved, 120.0, 100.0));
        assert_eq!(ev.len(), 1, "the move follows the finger");
        assert!(is_move(&ev[0]));
        assert!(t.take_pinch().is_none(), "one finger never pinches");
        let ev = t.event(touch(1, TouchPhase::Ended, 120.0, 100.0));
        assert_eq!(ev.len(), 1, "a quick lift is just a release");
        assert!(is_release(&ev[0]));
        assert!(!t.long_press);
    }

    /// A second finger starts the pinch (the owner's drag ends), spreading zooms in, closing
    /// zooms out, and no mouse move leaks out while pinching.
    #[test]
    fn a_second_finger_pinches_around_the_midpoint() {
        let mut t = TouchMouse::default();
        t.event(touch(1, TouchPhase::Started, 100.0, 100.0));
        let ev = t.event(touch(2, TouchPhase::Started, 200.0, 100.0));
        assert_eq!(ev.len(), 1, "the pinch cancels the owner's press");
        assert!(is_release(&ev[0]));
        assert!(t.take_pinch().is_none(), "going down is not a zoom step");
        // Spread 100 -> 120 px: zoom in around (160, 100).
        let ev = t.event(touch(2, TouchPhase::Moved, 220.0, 100.0));
        assert!(ev.is_empty(), "a pinch moves the zoom, not the mouse");
        let p = t.take_pinch().expect("a spreading pinch");
        assert!((p.factor - 1.2).abs() < 0.001, "120 / 100");
        assert!((p.x - 160.0).abs() < 0.001 && (p.y - 100.0).abs() < 0.001, "the midpoint");
        // Close 120 -> 60 px: zoom out around (190, 100).
        let ev = t.event(touch(1, TouchPhase::Moved, 160.0, 100.0));
        assert!(ev.is_empty(), "the owner's move is a pinch step too");
        let p = t.take_pinch().expect("a closing pinch");
        assert!((p.factor - 0.5).abs() < 0.001, "60 / 120");
        assert!((p.x - 190.0).abs() < 0.001, "the midpoint follows the fingers");
        assert!(t.take_pinch().is_none(), "one step per event");
    }

    /// Two fingers moving together pan the view: each finger's move shifts the midpoint, and the
    /// pan steps add up to the fingers' move (v0.13.31). The spread changes transiently while one
    /// finger moves first, so pinch steps appear too — but they cancel out (0.8 then 1.25), and
    /// the view ends unzoomed.
    #[test]
    fn two_fingers_moving_together_pan() {
        let mut t = TouchMouse::default();
        t.event(touch(1, TouchPhase::Started, 100.0, 100.0));
        t.event(touch(2, TouchPhase::Started, 200.0, 100.0));
        assert!(t.take_pan().is_none(), "going down is not a pan step");
        // Finger 1 +20 px: the midpoint moves +10, the spread 100 -> 80.
        let ev = t.event(touch(1, TouchPhase::Moved, 120.0, 100.0));
        assert!(ev.is_empty(), "a pan moves the view, not the mouse");
        let p = t.take_pan().expect("a pan step");
        assert!((p.dx - 10.0).abs() < 0.001 && p.dy.abs() < 0.001, "the midpoint's move");
        assert!((p.x - 160.0).abs() < 0.001 && (p.y - 100.0).abs() < 0.001, "the midpoint");
        let pinch1 = t.take_pinch().expect("the spread changed");
        assert!((pinch1.factor - 0.8).abs() < 0.001, "80 / 100");
        // Finger 2 +20 px: the midpoint moves +10 more, the spread back to 100.
        t.event(touch(2, TouchPhase::Moved, 220.0, 100.0));
        let p = t.take_pan().expect("a second pan step");
        assert!((p.dx - 10.0).abs() < 0.001, "the midpoint's move");
        assert!((p.x - 170.0).abs() < 0.001, "the midpoint follows the fingers");
        let pinch2 = t.take_pinch().expect("the spread changed back");
        assert!((pinch2.factor - 1.25).abs() < 0.001, "100 / 80");
        assert!((pinch1.factor * pinch2.factor - 1.0).abs() < 0.001, "no net zoom from a pure pan");
    }

    /// Lifting the second finger hands the pointer back to the first, with a fresh press: one
    /// finger is the mouse again without lifting.
    #[test]
    fn lifting_the_second_finger_hands_the_pointer_back() {
        let mut t = TouchMouse::default();
        t.event(touch(1, TouchPhase::Started, 100.0, 100.0));
        t.event(touch(2, TouchPhase::Started, 200.0, 100.0));
        t.event(touch(2, TouchPhase::Moved, 220.0, 100.0));
        let ev = t.event(touch(2, TouchPhase::Ended, 220.0, 100.0));
        assert_eq!(ev.len(), 2, "move onto the owner's spot, then press");
        assert!(is_move(&ev[0]) && is_press(&ev[1]));
        assert!(t.take_pinch().is_none());
        let ev = t.event(touch(1, TouchPhase::Moved, 110.0, 100.0));
        assert_eq!(ev.len(), 1, "one finger moves the mouse again");
        assert!(is_move(&ev[0]));
    }

    /// Lifting the owner during a pinch hands the pointer to the second finger.
    #[test]
    fn lifting_the_owner_hands_the_pointer_to_the_second_finger() {
        let mut t = TouchMouse::default();
        t.event(touch(1, TouchPhase::Started, 100.0, 100.0));
        t.event(touch(2, TouchPhase::Started, 200.0, 100.0));
        let ev = t.event(touch(1, TouchPhase::Ended, 100.0, 100.0));
        assert_eq!(ev.len(), 2, "move onto the second finger's spot, then press");
        assert!(is_move(&ev[0]) && is_press(&ev[1]));
        let ev = t.event(touch(2, TouchPhase::Moved, 210.0, 100.0));
        assert_eq!(ev.len(), 1, "the second finger is the mouse now");
        assert!(is_move(&ev[0]));
        assert!(t.take_pinch().is_none(), "one finger left, no pinch");
    }

    /// A third finger is ignored while a pinch is on.
    #[test]
    fn a_third_finger_is_ignored() {
        let mut t = TouchMouse::default();
        t.event(touch(1, TouchPhase::Started, 100.0, 100.0));
        t.event(touch(2, TouchPhase::Started, 200.0, 100.0));
        let ev = t.event(touch(3, TouchPhase::Started, 300.0, 100.0));
        assert!(ev.is_empty());
        let ev = t.event(touch(3, TouchPhase::Moved, 310.0, 100.0));
        assert!(ev.is_empty());
        assert!(t.take_pinch().is_none());
    }

    /// A finger that wobbles up to 20 px during a 600 ms hold still long-presses: the stillness threshold
    /// is 22 px (v0.13.31), so a finger's tremble does not cancel the hold — and the menu it opens is how
    /// a touch user reaches Copy / Delete.
    #[test]
    fn a_wobble_inside_the_slop_still_long_presses() {
        let mut t = TouchMouse::default();
        t.event(touch(1, TouchPhase::Started, 100.0, 100.0));
        t.event(touch(1, TouchPhase::Moved, 120.0, 100.0));
        std::thread::sleep(Duration::from_millis(600));
        let ev = t.event(touch(1, TouchPhase::Ended, 120.0, 100.0));
        assert_eq!(ev.len(), 3, "release, then a right click");
        assert!(t.long_press);
    }

    /// A finger that drags a little (past the 22 px stillness threshold, under the 32 px slop) and holds
    /// is a drag, not a hold: no right click on lift (v0.13.31 — a slow one-step note drag is ~30 physical
    /// px, and the old 32 px slop long-pressed it and undid the move on lift).
    #[test]
    fn a_small_drag_then_a_hold_is_not_a_long_press() {
        let mut t = TouchMouse::default();
        t.event(touch(1, TouchPhase::Started, 100.0, 100.0));
        t.event(touch(1, TouchPhase::Moved, 125.0, 100.0));
        std::thread::sleep(Duration::from_millis(600));
        let ev = t.event(touch(1, TouchPhase::Ended, 125.0, 100.0));
        assert_eq!(ev.len(), 1, "just a release");
        assert!(!t.long_press);
    }

    /// A finger that drifts past the 32 px slop is a drag: no long-press on lift, however
    /// long it was down.
    #[test]
    fn a_drift_past_the_slop_is_not_a_long_press() {
        let mut t = TouchMouse::default();
        t.event(touch(1, TouchPhase::Started, 100.0, 100.0));
        t.event(touch(1, TouchPhase::Moved, 140.0, 100.0));
        std::thread::sleep(Duration::from_millis(600));
        let ev = t.event(touch(1, TouchPhase::Ended, 140.0, 100.0));
        assert_eq!(ev.len(), 1, "just a release");
        assert!(!t.long_press);
    }
}
