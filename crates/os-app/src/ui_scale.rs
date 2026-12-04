// Copyright (C) 2026 ItsAlphaNeon
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! The UI's scale in DPI: General ▸ Display's UI scale bar (v0.13.32).
//!
//! A program setting from 240 to 560 DPI, in 5 DPI steps. Until the user sets it, the UI follows the
//! "Main GUI scaling" choice (Auto/System/a percentage), with Auto on Android capped at 450 DPI — a phone at
//! 500 DPI behaves like 450 DPI (smooth) until the user raises the bar. The bar (`views::settings`) is a track
//! as long as the DPI range in device pixels, filled up to the current DPI; a drag moves at half the mouse's
//! speed, the wheel steps 5 DPI, and the Auto button clears the setting so it follows the system again.
//! The value is only a scale: `crate::gui_scale` turns it into device pixels per logical one.

use crate::app::{App, Drag};

/// Where the user's value is kept (`crate::prefs` free text); unset while it follows Main GUI scaling.
pub const KEY: &str = "ui_scale_dpi";
/// The lowest DPI (150 %).
pub const MIN: u16 = 240;
/// The highest DPI (350 %).
pub const MAX: u16 = 560;
/// The DPI Auto is capped at on Android (v0.13.32): 450 DPI, the smooth one on the user's phone.
pub const DEFAULT_DPI: u16 = 450;
/// One wheel notch, in DPI.
pub const STEP: u16 = 5;
/// The DPI at 100 % scale.
const BASE: f64 = 160.0;

/// `v` rounded and brought into `MIN..=MAX` (not a number: `MIN`).
fn clamp(v: f32) -> u16 {
    v.round().max(f32::from(MIN)).min(f32::from(MAX)) as u16
}

/// The scale (device pixels per logical one) of `dpi`.
pub fn scale(dpi: u16) -> f64 {
    f64::from(dpi) / BASE
}

/// `dpi` as a percentage of 100 % scale (450 DPI is 281 %).
pub fn pct(dpi: u16) -> u32 {
    u32::from(dpi) * 100 / 160
}

/// The value the user set (in range), or `None` while it follows Main GUI scaling (also when what is kept can't be read).
pub fn stored() -> Option<u16> {
    let v = crate::prefs::text(KEY)?.trim().parse::<i64>().ok()?;
    Some(v.clamp(i64::from(MIN), i64::from(MAX)) as u16)
}

/// Keeps `v` (brought into range) as the user's UI scale DPI: from now on it no longer follows Main GUI scaling.
pub fn set(v: u16) {
    crate::prefs::set_text(KEY, &v.clamp(MIN, MAX).to_string());
}

/// Clears the user's value: the UI follows Main GUI scaling again.
pub fn clear() {
    crate::prefs::set_text(KEY, "");
}

/// The DPI the UI is at on a canvas at `ui_scale` (device pixels per logical one), in range: the scale in
/// effect, rounded.
pub fn effective_dpi(ui_scale: f32) -> u16 {
    clamp(ui_scale * 160.0)
}

/// The DPI the bar shows on a canvas at `ui_scale`: the set value, else the scale in effect — the drag and the
/// wheel start here either way.
pub fn current_dpi(ui_scale: f32) -> u16 {
    stored().unwrap_or_else(|| effective_dpi(ui_scale))
}

/// The DPI after the mouse moved `dx` logical pixels from where the bar was pressed (at `n0`) on a canvas at
/// `ui_scale`: the bar's fill moves at half the mouse's speed, so N changes by half the device pixels moved.
pub fn dragged(n0: u16, dx: f32, ui_scale: f32) -> u16 {
    clamp(f32::from(n0) + dx * ui_scale / 2.0)
}

/// `n` after `notches` wheel notches (up for more), `STEP` DPI each, in range.
pub fn stepped(n: u16, notches: i32) -> u16 {
    (i64::from(n) + i64::from(notches) * i64::from(STEP)).clamp(i64::from(MIN), i64::from(MAX)) as u16
}

/// The Display page's second line: the set value ("UI scale: 450 DPI (281%) — overrides Main GUI scaling"),
/// else the Main GUI scaling choice and the scale it gives on a display at `display_scale`
/// ("UI scale: Auto — 281% (system 500 DPI)").
pub fn label(display_scale: f32) -> String {
    if let Some(dpi) = stored() {
        return format!("UI scale: {dpi} DPI ({}%) — overrides Main GUI scaling", pct(dpi));
    }
    let choice = crate::prefs::choice(&crate::prefs::MAIN_GUI_SCALING);
    let eff = crate::gui_scale(f64::from(display_scale));
    let sys = (f64::from(display_scale) * BASE).round() as i64;
    format!("UI scale: {choice} — {}% (system {sys} DPI)", (eff * 100.0).round() as i64)
}

/// The settings window's side of the bar.
impl App {
    /// The bar was pressed (`SAct::UiScale`): a drag from here moves its fill (`Drag::UiScale`); the press alone changes
    /// nothing.
    pub(crate) fn ui_scale_press(&mut self) {
        self.drag = Some(Drag::UiScale { x0: self.mouse.0, n0: current_dpi(self.px_scale()) });
        self.invalidate();
    }

    /// Shows and keeps `n` as the UI scale DPI, if it is not what the bar shows already (so a drag back to where it
    /// began leaves the setting following Main GUI scaling as it was).
    pub(crate) fn ui_scale_set(&mut self, n: u16) {
        if n != current_dpi(self.px_scale()) {
            set(n);
            self.invalidate();
        }
    }

    /// Wheel notches over the bar: `STEP` DPI each, up for more.
    pub(crate) fn ui_scale_wheel(&mut self, notches: i32) {
        self.ui_scale_set(stepped(current_dpi(self.px_scale()), notches));
    }

    /// Back to following Main GUI scaling (`SAct::Button(UI_SCALE_AUTO)`).
    pub(crate) fn ui_scale_clear(&mut self) {
        clear();
        self.invalidate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Action;
    use crate::views::settings::{self, Row, SAct};
    use os_ui::{Canvas, Rect};

    /// The DPI maths: 450 DPI is 281 %, 500 is 312 %; the value is kept in 240..=560 and cleared back to following.
    #[test]
    fn the_ui_scale_dpi_maths() {
        assert_eq!((scale(450), scale(500), scale(240), scale(560)), (2.8125, 3.125, 1.5, 3.5));
        assert_eq!((pct(450), pct(500), pct(240), pct(560)), (281, 312, 150, 350));
        assert_eq!(stored(), None, "unset: follows Main GUI scaling");
        set(450);
        assert_eq!(stored(), Some(450));
        set(20);
        assert_eq!(stored(), Some(240));
        set(9000);
        assert_eq!(stored(), Some(560));
        crate::prefs::set_text(KEY, "lots");
        assert_eq!(stored(), None, "unreadable: follows");
        crate::prefs::set_text(KEY, "1000");
        assert_eq!(stored(), Some(560), "kept out of range: its end");
        crate::prefs::set_text(KEY, "");
        assert_eq!(stored(), None);
        clear();
        assert_eq!(stored(), None);
        assert_eq!((effective_dpi(1.0), effective_dpi(2.8125), effective_dpi(3.125)), (240, 450, 500), "in range");
        assert_eq!((current_dpi(1.0), current_dpi(2.0)), (240, 320), "unset: the scale in effect");
        set(450);
        assert_eq!(current_dpi(1.0), 450, "set: kept, whatever the canvas");
        crate::prefs::set_text(KEY, "");
    }

    /// A drag moves the fill at half the mouse's speed, in device pixels; it stops at 240 and 560. The wheel steps
    /// 5 DPI a notch, in range.
    #[test]
    fn the_ui_scale_drag_and_wheel_maths() {
        assert_eq!((dragged(450, 20.0, 1.0), dragged(450, -20.0, 1.0), dragged(450, 0.0, 1.0)), (460, 440, 450));
        assert_eq!(dragged(450, 20.0, 2.0), 470, "at 200 %, 20 logical px are 40 device px");
        assert_eq!(dragged(450, 3.0, 1.0), 452, "half pixels round");
        assert_eq!((dragged(450, -1000.0, 1.0), dragged(450, 1000.0, 1.0)), (240, 560));
        assert_eq!((stepped(450, 1), stepped(450, -1), stepped(450, 3)), (455, 445, 465));
        assert_eq!((stepped(560, 1), stepped(240, -1)), (560, 240));
    }

    fn bar(app: &App) -> Rect {
        app.hits.iter().rev().find(|h| h.action == Action::Settings(SAct::UiScale)).map(|h| h.rect).expect("the bar works")
    }

    fn auto_button(app: &App) -> Rect {
        app.hits
            .iter()
            .rev()
            .find(|h| h.action == Action::Settings(SAct::Button(settings::UI_SCALE_AUTO)))
            .map(|h| h.rect)
            .expect("the Auto button works")
    }

    /// The second line as the page has it.
    fn shown(app: &App) -> Option<String> {
        let rows = settings::page(settings::GENERAL, &app.state).into_iter().flat_map(|g| g.rows);
        rows.into_iter().find_map(|r| match r {
            Row::Text(v, true) if v.starts_with("UI scale: ") => Some(v),
            _ => None,
        })
    }

    fn pixel(c: &Canvas, x: f32, y: f32) -> u32 {
        let mut v = vec![0u32; 1920 * 1080];
        c.copy_to_xrgb(&mut v);
        v[y as usize * 1920 + x as usize] & 0xff_ffff
    }

    /// On the General page the bar is live: its line shows the DPI and the scale; a press changes nothing, a drag
    /// sets the DPI at half the mouse's speed and keeps it, the wheel steps it 5 DPI; the filled part is
    /// (DPI − 240 + 1) px long and grey, orange while dragged; the Auto button clears the setting.
    #[test]
    fn the_ui_scale_bar_on_the_settings_page() {
        let Ok(mut c) = Canvas::new(1920, 1080, 1.0) else { return };
        let mut app = App::new(None);
        app.state.display_scale = 1.0;
        crate::prefs::set_choice(&crate::prefs::MAIN_GUI_SCALING, 0);
        set(450);
        app.open_settings(settings::GENERAL);
        app.paint(&mut c, None);
        assert_eq!(
            shown(&app).as_deref(),
            Some("UI scale: 450 DPI (281%) — overrides Main GUI scaling")
        );
        let r = bar(&app);
        // The track is (560 − 240) = 320 device px long, plus a little room.
        assert_eq!(r.w, 328.0, "320 px and a little room");
        assert_eq!(r.h, 28.0, "the whole row, for a finger");
        let x0 = r.x + 4.0;
        let cy = r.y + 14.0;
        assert_eq!(pixel(&c, x0 + 100.0, cy - 3.0), 0xb9bfc3, "filled, grey at rest");
        assert_ne!(pixel(&c, x0 + 215.0, cy - 3.0), 0xb9bfc3, "450 DPI fills 211 px");
        // A press alone keeps the DPI; dragging sets it, the mouse off the bar too.
        app.mouse_move(x0 + 200.0, cy);
        app.mouse_down();
        assert_eq!(stored(), Some(450));
        app.mouse_move(x0 + 220.0, cy + 40.0);
        assert_eq!(stored(), Some(460));
        app.paint(&mut c, None);
        assert_eq!(pixel(&c, x0 + 100.0, cy - 3.0), 0xffbc40, "orange while dragged");
        assert_eq!(
            shown(&app).as_deref(),
            Some("UI scale: 460 DPI (287%) — overrides Main GUI scaling")
        );
        app.mouse_move(x0 - 600.0, cy);
        assert_eq!(stored(), Some(240));
        app.mouse_move(x0 + 1600.0, cy);
        assert_eq!(stored(), Some(560));
        app.mouse_move(x0 + 300.0, cy);
        app.mouse_up();
        assert_eq!(stored(), Some(500));
        app.mouse_move(x0 + 1000.0, cy + 200.0);
        assert_eq!(stored(), Some(500), "released: the mouse no longer moves it");
        app.paint(&mut c, None);
        app.paint(&mut c, None);
        assert_eq!(pixel(&c, x0 + 200.0, cy - 3.0), 0xb9bfc3, "grey again");
        assert_ne!(pixel(&c, x0 + 265.0, cy - 3.0), 0xb9bfc3, "500 DPI fills 261 px");
        // The wheel over the bar steps 5 DPI, and the page doesn't scroll.
        let scroll = app.state.settings.scroll;
        app.mouse_move(x0 + 50.0, cy);
        app.wheel(0.0, 1.0, false, false);
        assert_eq!(stored(), Some(505));
        app.wheel(0.0, -3.0, false, false);
        app.wheel(0.0, -1.0, false, false);
        assert_eq!(stored(), Some(495), "5 DPI a notch");
        assert_eq!(app.state.settings.scroll, scroll);
        // The Auto button clears the setting: the line follows Main GUI scaling again.
        let b = auto_button(&app);
        app.mouse_move(b.cx(), b.cy());
        app.mouse_down();
        app.mouse_up();
        assert_eq!(stored(), None);
        assert_eq!(shown(&app).as_deref(), Some("UI scale: Auto — 100% (system 160 DPI)"));
        crate::prefs::set_text(KEY, "");
    }

    /// At 200 % the bar is as long in device pixels: 320 / 2 logical px, and a drag moves the DPI by the device pixels.
    #[test]
    fn the_ui_scale_bar_at_200_percent() {
        let Ok(mut c) = Canvas::new(3840, 2160, 2.0) else { return };
        let mut app = App::new(None);
        app.state.display_scale = 2.0;
        crate::prefs::set_choice(&crate::prefs::MAIN_GUI_SCALING, 0);
        crate::prefs::set_text(KEY, "");
        app.open_settings(settings::GENERAL);
        app.paint(&mut c, None);
        assert_eq!(shown(&app).as_deref(), Some("UI scale: Auto — 200% (system 320 DPI)"));
        let r = bar(&app);
        assert_eq!(r.w, 168.0);
        app.mouse_move(r.cx(), r.cy());
        app.mouse_down();
        app.mouse_move(r.cx() + 10.0, r.cy());
        app.mouse_up();
        assert_eq!(stored(), Some(330));
        crate::prefs::set_text(KEY, "");
    }
}
