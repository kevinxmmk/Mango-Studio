// Copyright (C) 2026 apikun
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! The BPM popup (a tap on the tempo box, v0.13.20): the tempo in large digits with the project's time
//! signature, −10/−1/+1/+10 step buttons, a TAP button that counts taps like the Tempo tapper, and a dial —
//! dragging the large digits changes the tempo. The window itself is `views/tempo_pop.rs`.
//!
//! A finger cannot drag the tempo box up: it sits at the top edge of the phone's screen, so the popup is
//! where a finger changes the tempo, and the box keeps its drag (now horizontal too) for a mouse.

use std::time::Instant;

use crate::tapper::Tapper;

/// The popup's controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TempoPopAct {
    /// A step button: −10, −1, +1 or +10 BPM.
    Step(i32),
    /// The TAP button: a tap on the beat, counted like the Tempo tapper's pad.
    Tap,
    /// The large digits: a press starts a dial drag (`Drag::TempoPop`).
    Dial,
}

/// The popup's state: where it is, and the tap count (a fresh count each time it opens).
pub struct TempoPopUi {
    /// Top-left corner (logical px).
    pub pos: (f32, f32),
    pub count: Tapper,
    /// When the last tap lit the TAP button, while its flash fades, and how lit it is.
    pub flash_at: Option<Instant>,
    pub flash: f32,
    /// The popup's clock: taps are seconds since this.
    epoch: Instant,
    /// Tests tap at times of their own.
    #[cfg(test)]
    pub test_time: Option<f64>,
}

impl Default for TempoPopUi {
    fn default() -> Self {
        TempoPopUi { pos: (0.0, 0.0), count: Tapper::default(), flash_at: None, flash: 0.0, epoch: Instant::now(), #[cfg(test)] test_time: None }
    }
}

impl TempoPopUi {
    /// Seconds on the popup's clock now.
    pub fn clock(&self) -> f64 {
        #[cfg(test)]
        if let Some(t) = self.test_time {
            return t;
        }
        self.epoch.elapsed().as_secs_f64()
    }

    /// Fades the TAP button's flash (over 250 ms, as the tapper's pad does). Returns whether it is still
    /// fading or just went out (the button needs painting).
    pub fn fade(&mut self, now: Instant) -> bool {
        let Some(at) = self.flash_at else { return false };
        let k = 1.0 - now.saturating_duration_since(at).as_secs_f32() / crate::tapper::FLASH_SECS;
        if k <= 0.0 {
            self.flash_at = None;
            self.flash = 0.0;
        } else {
            self.flash = k;
        }
        true
    }
}

/// "Time 4/4": the project's time signature, as the time display reads it.
pub fn time_text(s: &crate::app::State) -> String {
    let (n, d) = s.project.signature().unwrap_or((s.project.bar().0, 4));
    format!("Time {n}/{d}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The flash fades over 250 ms, then goes out (as the tapper's pad does).
    #[test]
    fn flash_fades() {
        let mut ui = TempoPopUi::default();
        assert!(!ui.fade(Instant::now()));
        let t0 = Instant::now();
        ui.flash_at = Some(t0);
        ui.flash = 1.0;
        assert!(ui.fade(t0 + std::time::Duration::from_millis(125)));
        assert!((ui.flash - 0.5).abs() < 0.01);
        assert!(ui.fade(t0 + std::time::Duration::from_millis(260)));
        assert_eq!((ui.flash, ui.flash_at), (0.0, None));
        assert!(!ui.fade(t0 + std::time::Duration::from_millis(300)));
    }
}
