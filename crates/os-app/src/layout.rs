// Copyright (C) 2026 ItsAlphaNeon
// Copyright (C) 2026 Artig3nce
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! Where the windows were when Lemon Studio last closed, put back at the next start: the main window (its restored
//! frame and whether it was maximized) and, inside it, the Playlist, Mixer and Piano roll (their floating rects and
//! whether each was maximized or collapsed to its title bar), the Channel rack (its place and size), the Plugin
//! performance monitor, the Tempo tapper and the Touch controller. App-wide, kept in `settings.txt` (`settings_file`)
//! as the app closes, never in the project. Which windows are open is not kept: a start shows its usual ones.
//!
//! Keys: `window_main` (`x,y,w,h,maximized`: outer top-left and inner size in the units the window system places
//! windows in, points on macOS and pixels elsewhere), `window_playlist`, `window_mixer`, `window_piano_roll`
//! (`x,y,w,h,maximized,collapsed`), `window_channel_rack` (`x,y,w,h`), `window_plugin_performance`,
//! `window_tempo_tapper`, `window_touch_controller` (`x,y`); positions inside the main window are logical px, switches
//! `1` / `0`. A value that cannot be read leaves that window as a first start has it. The first paint keeps every
//! window's part in the workspace, should the main window be smaller now (`win_clamp`).

use os_ui::Rect;

use crate::app::{State, Win, WinState};
use crate::settings_file::{get, write};
use crate::views;

/// The Playlist, Mixer and Piano roll (`State::wins`) and their keys.
const WINS: [(Win, &str); 3] = [(Win::Playlist, "window_playlist"), (Win::Mixer, "window_mixer"), (Win::PianoRoll, "window_piano_roll")];
const RACK: &str = "window_channel_rack";
const PERF: &str = "window_plugin_performance";
const TAPPER: &str = "window_tempo_tapper";
const TOUCH: &str = "window_touch_controller";
const MAIN: &str = "window_main";

/// How tall a strip of the main window's top must be on a screen at the start, in `MainWin` units (`on_screens`).
pub const MAIN_BAR_H: i32 = 32;

/// The main window as it was left: its restored frame (outer top-left and inner size, in the units the window system
/// places windows in: points on macOS, pixels elsewhere) and whether it was maximized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MainWin {
    pub pos: (i32, i32),
    pub size: (u32, u32),
    pub max: bool,
}

/// `key`'s value as `N` comma-separated finite numbers; `None` when it is not set or is anything else.
fn numbers<const N: usize>(key: &str) -> Option<[f32; N]> {
    let v: Vec<f32> = get(key)?.split(',').map(|n| n.trim().parse().ok().filter(|n: &f32| n.is_finite())).collect::<Option<_>>()?;
    v.try_into().ok()
}

fn keep(key: &str, v: &[f32]) {
    write(key, &v.iter().map(f32::to_string).collect::<Vec<_>>().join(","));
}

fn switch(on: bool) -> f32 {
    if on { 1.0 } else { 0.0 }
}

/// The windows inside the main window back where `save` left them; one not kept (or unreadable) stays as it is. False
/// when neither the Playlist, Mixer and Piano roll nor the Channel rack had a place kept (a first start).
pub fn restore(s: &mut State) -> bool {
    let mut kept = false;
    for (w, key) in WINS {
        let (Some(i), Some([x, y, rw, rh, max, mini])) = (w.slot(), numbers(key)) else { continue };
        if rw > 0.0 && rh > 0.0 {
            s.wins[i] = WinState { rect: Rect::new(x, y, rw, rh), maxed: max == 1.0, mini: mini == 1.0 };
            kept = true;
        }
    }
    if let Some([x, y, w, h]) = numbers(RACK) {
        kept = true;
        s.rack_pos = (x, y);
        // Not below the smallest size a resize leaves it (`views::rack::snap_size`).
        s.rack_size = (w.max(views::rack::min_w(s)), h.max(views::rack::MIN_H));
    }
    // Placed: they open there, not centred.
    for (key, pos, placed) in [(PERF, &mut s.perf.pos, &mut s.perf.placed), (TAPPER, &mut s.tapper.pos, &mut s.tapper.placed), (TOUCH, &mut s.touch.pos, &mut s.touch.placed)] {
        if let Some([x, y]) = numbers(key) {
            *pos = (x, y);
            *placed = true;
        }
    }
    kept
}

/// Share of the workspace's height the mixer takes along the bottom of FL's layout (`fl_default`), tall enough for long
/// faders as in FL; never below its default floating height (`FL_MIXER_MIN_H`) nor above 60 % of the workspace.
const FL_MIXER_SHARE: f32 = 0.5;
const FL_MIXER_MIN_H: f32 = 435.0;

/// The workspace is too narrow for FL's side-by-side layout: the Channel rack at its size and the Playlist at its
/// smallest leave no room to work in (a phone held sideways, or a narrow desktop window). Below it the Playlist
/// cannot sit beside the rack, so it takes the workspace instead (`phone`).
pub fn narrow(s: &State) -> bool {
    let w = s.work_rect();
    w.w < s.rack_size.0 + 8.0 + Win::Playlist.min_size().0
}

/// The phone layout, for a narrow workspace: the Playlist maximized in the workspace (the centre), in front; the
/// Mixer and the Channel rack closed — they open from the toolbar, the VIEW menu or their keys, and float over the
/// Playlist while open. The Playlist's floating rect is the workspace too, so un-maximizing it leaves it there.
pub fn phone(s: &mut State) {
    if let Some(i) = Win::Playlist.slot() {
        s.wins[i] = WinState { rect: s.work_rect(), maxed: true, mini: false };
    }
    s.z.retain(|&w| w != Win::Mixer && w != Win::ChannelRack);
    if !s.z.contains(&Win::Playlist) {
        s.z.push(Win::Playlist);
    }
}

/// The pitch corrector's dialog size (640x400, clamped to the screen in `open_pitch`): the Mixer opens at the same
/// size, centred, when the rect it was left with does not fit the workspace there is. A desktop-sized rect restored
/// on a phone (1321x435 in an 817x368 screen) paints full-width and taller than the screen — `float_rect` only
/// clamps it to the screen, and the Mixer's 400 px minimum height forces it over the bottom edge.
pub const MIXER_SIZE: (f32, f32) = (640.0, 400.0);

/// Whether the Mixer's stored rect is bigger than the workspace: its floating paint would be clamped to the screen
/// and still overflow it. A Mixer the user placed by hand that fits is left alone, and so is one maximized or
/// collapsed on purpose (its paint is the workspace or its title bar by choice, not by an overflowing rect).
pub fn mixer_too_big(s: &State) -> bool {
    let Some(i) = Win::Mixer.slot() else { return false };
    let ws = s.wins[i];
    let w = s.work_rect();
    !ws.maxed && !ws.mini && w.w > 0.0 && w.h > 0.0 && (ws.rect.w > w.w || ws.rect.h > w.h)
}

/// The Mixer at the pitch corrector's size, centred in the workspace (`open_pitch`'s clamp, against the work rect
/// instead of the screen: `keep` confines the Mixer to the workspace, so a screen-centred rect would be pushed
/// right and its window buttons cut off while the Browser is shown). On a phone with the Browser shown that is
/// 560x275, centred, with the Playlist visible around it; without the Browser 640x275, exactly the dialog's size.
/// A maximized Mixer is left maximized: only the floating rect is repaired.
pub fn center_mixer(s: &mut State) {
    let Some(i) = Win::Mixer.slot() else { return };
    let w = s.work_rect();
    let mw = MIXER_SIZE.0.min((w.w - 48.0).max(320.0));
    let mh = MIXER_SIZE.1.min((w.h * 0.8).max(240.0));
    let ws = s.wins[i];
    s.wins[i] = WinState {
        rect: Rect::new((w.x + (w.w - mw) / 2.0).round(), (w.y + (w.h - mh) / 2.0).round(), mw, mh),
        maxed: ws.maxed,
        mini: ws.mini,
    };
}

/// The docked effect window centred in the workspace (v0.13.44): it opened wherever the last plugin window sat,
/// which on a phone could be half off-screen. Only the position is centred — the size comes from
/// `views::channel_win::rect`, which already caps the height.
pub fn center_fx(s: &mut State) {
    let r = views::channel_win::rect(s);
    let w = s.work_rect();
    s.plugin_pos = (
        (w.x + (w.w - r.w) / 2.0).round(),
        (w.y + (w.h - r.h) / 2.0).round(),
    );
}

/// The Playlist is mostly outside the workspace — a window dragged off leaves only its title bar's strip in it
/// (`win_clamp::KEEP_W` at the sides, `KEEP_TOP` above the bottom): less than half of it is inside. The saved layout
/// of a phone run can leave it there, its title bar ("Playlist - Arrangement › Pattern 1") half cut off at the
/// screen's bottom edge.
pub fn playlist_adrift(s: &State) -> bool {
    let r = s.win_rect(Win::Playlist);
    let inside = s.work_rect().intersect(&r);
    let area = r.w * r.h;
    area <= 0.0 || inside.w * inside.h < area * 0.5
}

/// FL's layout on the workspace there is (a first start, `State::fl_layout`): the Channel rack at its top left, the
/// Playlist floating right of it the whole height, behind the Mixer, and the Mixer floating along the bottom the whole
/// width.
pub fn fl_default(s: &mut State) {
    // Too narrow for the rack and the Playlist side by side: the Playlist takes the workspace instead.
    if narrow(s) {
        return phone(s);
    }
    let w = s.work_rect();
    s.rack_pos = (w.x + 4.0, w.y + 4.0);
    let mix_h = (w.h * FL_MIXER_SHARE).max(FL_MIXER_MIN_H).min(w.h * 0.6).max(Win::Mixer.min_size().1).round();
    s.wins[1] = WinState { rect: Rect::new(w.x, w.bottom() - mix_h, w.w, mix_h), maxed: false, mini: false };
    let px = s.rack_pos.0 + s.rack_size.0 + 8.0;
    s.wins[0] = WinState { rect: Rect::new(px, w.y, w.right() - px, w.h), maxed: false, mini: false };
}

/// Keeps where the windows inside the main window are, for the next start. The monitor, tapper and touch controller only
/// once they have a place (opened in this run or an earlier one).
pub fn save(s: &State) {
    for (w, key) in WINS {
        if let Some(i) = w.slot() {
            let ws = s.wins[i];
            keep(key, &[ws.rect.x, ws.rect.y, ws.rect.w, ws.rect.h, switch(ws.maxed), switch(ws.mini)]);
        }
    }
    keep(RACK, &[s.rack_pos.0, s.rack_pos.1, s.rack_size.0, s.rack_size.1]);
    for (key, pos, placed) in [(PERF, s.perf.pos, s.perf.placed), (TAPPER, s.tapper.pos, s.tapper.placed), (TOUCH, s.touch.pos, s.touch.placed)] {
        if placed {
            keep(key, &[pos.0, pos.1]);
        }
    }
}

/// The main window as the last run left it, `None` when not kept.
pub fn main_win() -> Option<MainWin> {
    let [x, y, w, h, max] = numbers(MAIN)?;
    (w >= 1.0 && h >= 1.0).then(|| MainWin { pos: (x.round() as i32, y.round() as i32), size: (w.round() as u32, h.round() as u32), max: max == 1.0 })
}

/// Keeps the main window's frame for the next start.
pub fn save_main(m: MainWin) {
    let (x, y, w, h) = (m.pos.0 as f32, m.pos.1 as f32, m.size.0 as f32, m.size.1 as f32);
    keep(MAIN, &[x, y, w, h, switch(m.max)]);
}

/// `m` on the screens there are now (`screens`: [left, top, right, bottom] in `MainWin` units): where it was while its
/// top strip (`MAIN_BAR_H`) is on them, else moved as little as it takes for that strip to be fully on the screen it
/// overlaps most (the nearest when none: a screen that is gone), and no larger than that screen
/// (`win_clamp::bar_on_screens`).
pub fn on_screens(m: MainWin, screens: &[[i32; 4]]) -> MainWin {
    let w = m.size.0.min(i32::MAX as u32) as i32;
    let bar = [m.pos.0, m.pos.1, m.pos.0.saturating_add(w), m.pos.1.saturating_add(MAIN_BAR_H)];
    let to = crate::win_clamp::bar_on_screens(bar, screens);
    if to == m.pos {
        return m;
    }
    let on = screens.iter().find(|s| (s[0]..s[2]).contains(&to.0) && (s[1]..s[3]).contains(&to.1));
    let size = on.map_or(m.size, |s| (m.size.0.min((s[2] - s[0]).max(1) as u32), m.size.1.min((s[3] - s[1]).max(1) as u32)));
    MainWin { pos: to, size, ..m }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;

    /// A first start lays the windows out as FL does: the Channel rack at the workspace's top left, the Playlist right of
    /// it down to the Mixer, the Mixer along the bottom the whole width; none maximized.
    #[test]
    fn a_first_start_lays_the_windows_out_as_fl() {
        let mut app = App::new(None);
        let s = &mut app.state;
        s.screen = (2560.0, 1440.0);
        fl_default(s);
        let w = s.work_rect();
        let (pl, mx) = (s.win_rect(Win::Playlist), s.win_rect(Win::Mixer));
        assert_eq!(s.rack_pos, (w.x + 4.0, w.y + 4.0));
        assert_eq!((mx.x, mx.w, mx.bottom()), (w.x, w.w, w.bottom()), "the mixer along the bottom");
        assert_eq!((pl.y, pl.right(), pl.bottom()), (w.y, w.right(), w.bottom()), "the playlist the whole height, to the right edge");
        let z = |win| s.z.iter().position(|&v| v == win);
        assert!(z(Win::Playlist) < z(Win::Mixer), "behind the mixer");
        assert!(pl.x >= s.rack_pos.0 + s.rack_size.0, "right of the channel rack");
        assert!(s.wins.iter().take(2).all(|ws| !ws.maxed));
        assert!((mx.h - (w.h * FL_MIXER_SHARE).round()).abs() < 1.0, "the mixer tall, as in FL: {} of {}", mx.h, w.h);
    }

    /// A narrow screen (a phone held sideways) cannot hold FL's side-by-side layout: the Playlist takes the
    /// workspace instead, in front, with the Mixer and the Channel rack closed (they open from the toolbar, the VIEW
    /// menu or their keys); a desktop screen still gets FL's layout.
    #[test]
    fn a_narrow_screen_puts_the_playlist_in_the_centre() {
        let mut app = App::new(None);
        let s = &mut app.state;
        s.screen = (873.0, 393.0);
        assert!(narrow(s), "a phone sideways is narrow: work {:?}", s.work_rect());
        fl_default(s);
        let work = s.work_rect();
        assert!(s.wins[0].maxed, "the playlist maximized");
        assert_eq!(s.win_rect(Win::Playlist), work, "the playlist is the workspace");
        assert!(s.shown(Win::Playlist) && s.in_front(Win::Playlist), "in front");
        assert!(!s.shown(Win::Mixer) && !s.shown(Win::ChannelRack), "mixer and rack closed");
        // A desktop screen still gets FL's layout.
        let mut wide = App::new(None);
        let s = &mut wide.state;
        s.screen = (2560.0, 1440.0);
        assert!(!narrow(s));
        fl_default(s);
        assert!(!s.wins[0].maxed, "the playlist floats beside the rack");
        assert!(s.shown(Win::Mixer) && s.shown(Win::ChannelRack));
    }

    /// The saved layout of a phone run can leave the Playlist adrift — only its title bar's strip inside the
    /// workspace, half cut off at the bottom edge: less than half of it is inside, and the phone layout brings it
    /// back; a Playlist that fits stays where it is.
    #[test]
    fn an_adrift_playlist_comes_back_to_the_centre() {
        let mut app = App::new(None);
        let s = &mut app.state;
        s.screen = (873.0, 393.0);
        let work = s.work_rect();
        // Dragged down until only its title bar's strip is above the workspace's bottom.
        s.wins[0].maxed = false;
        s.wins[0].rect = Rect::new(work.x, work.bottom() - 15.0, 600.0, 300.0);
        assert!(playlist_adrift(s), "only a 15 px strip inside: {:?}", s.win_rect(Win::Playlist));
        phone(s);
        assert_eq!(s.win_rect(Win::Playlist), s.work_rect(), "back in the centre");
        // A Playlist that fits stays where it is.
        s.wins[0].maxed = false;
        s.wins[0].rect = Rect::new(work.x, work.y, 600.0, 300.0);
        assert!(!playlist_adrift(s));
    }

    /// The main window grown after the first paint (maximized at the start): FL's layout follows the new workspace, until
    /// a window is moved by hand.
    #[test]
    fn the_first_start_layout_follows_the_screen_until_a_window_is_moved() {
        let (Ok(mut small), Ok(mut big)) = (os_ui::Canvas::new(1280, 720, 1.0), os_ui::Canvas::new(1920, 1080, 1.0)) else { return };
        let mut app = App::new(None);
        app.state.fl_layout = true;
        app.paint(&mut small, None);
        app.paint(&mut big, None);
        let w = app.state.work_rect();
        assert_eq!(app.state.win_rect(Win::Mixer).w, w.w, "the mixer the new width");
        app.act(crate::app::Action::WinResize(Win::Mixer, crate::app::EDGE_T));
        app.paint(&mut small, None);
        app.paint(&mut big, None);
        assert!(!app.state.fl_layout, "a window resized by hand ends it");
    }

    /// Moved, resized, maximized and collapsed windows come back as they were at the next start; the monitor, tapper and
    /// touch controller open where they were left instead of centred.
    #[test]
    fn windows_come_back_where_they_were() {
        let mut app = App::new(None);
        let s = &mut app.state;
        s.wins[0] = WinState { rect: Rect::new(400.0, 150.5, 900.0, 500.0), maxed: false, mini: false };
        s.wins[1] = WinState { rect: Rect::new(-200.0, 600.0, 1400.0, 420.0), maxed: false, mini: true };
        s.wins[2] = WinState { rect: Rect::new(300.0, 200.0, 1100.0, 700.0), maxed: true, mini: false };
        s.rack_pos = (820.0, 330.0);
        s.rack_size = (900.0, 400.0);
        s.perf.pos = (500.0, 300.0);
        s.perf.placed = true;
        s.tapper.pos = (700.0, 420.0);
        s.tapper.placed = true;
        save(&app.state);

        let mut next = App::new(None);
        let maxed: Vec<bool> = next.state.wins.iter().map(|w| w.maxed).collect();
        assert_eq!(maxed, [true, false, true], "a new App starts with the defaults (the mixer floats)");
        restore(&mut next.state);
        let (a, b) = (&app.state, &next.state);
        for i in 0..3 {
            assert_eq!((b.wins[i].rect, b.wins[i].maxed, b.wins[i].mini), (a.wins[i].rect, a.wins[i].maxed, a.wins[i].mini), "window {i}");
        }
        assert_eq!((b.rack_pos, b.rack_size), ((820.0, 330.0), (900.0, 400.0)));
        assert_eq!((b.perf.pos, b.perf.placed, b.tapper.pos, b.tapper.placed), ((500.0, 300.0), true, (700.0, 420.0), true));
        assert!(!b.touch.placed, "never opened: still centred the first time");
    }

    /// A value that cannot be read leaves its window as a first start has it; a rack kept smaller than a resize allows
    /// comes back at the smallest size.
    #[test]
    fn unreadable_values_keep_the_defaults() {
        write("window_playlist", "10,20,abc,40,0,0");
        write("window_mixer", "10,20,30");
        write("window_piano_roll", "10,20,0,400,0,0");
        write("window_tempo_tapper", "NaN,5");
        write("window_channel_rack", "100,120,10,10");
        let mut app = App::new(None);
        let before: Vec<_> = app.state.wins.iter().map(|w| (w.rect, w.maxed, w.mini)).collect();
        restore(&mut app.state);
        let after: Vec<_> = app.state.wins.iter().map(|w| (w.rect, w.maxed, w.mini)).collect();
        assert_eq!(after, before);
        assert!(!app.state.tapper.placed);
        let min_w = views::rack::min_w(&app.state);
        assert_eq!((app.state.rack_pos, app.state.rack_size), ((100.0, 120.0), (min_w, views::rack::MIN_H)));
        assert_eq!(main_win(), None);
    }

    /// The main window's frame and maximized state are kept as given.
    #[test]
    fn the_main_window_is_kept() {
        let m = MainWin { pos: (-1700, 40), size: (1600, 900), max: true };
        save_main(m);
        assert_eq!(get("window_main").as_deref(), Some("-1700,40,1600,900,1"));
        assert_eq!(main_win(), Some(m));
    }

    /// On a screen it stays; on one that is gone it moves to the nearest one there is, as small as it.
    #[test]
    fn the_main_window_stays_on_the_screens() {
        let screens = [[0, 0, 1920, 1080], [1920, 0, 3200, 800]];
        let at = |x, y, w, h| MainWin { pos: (x, y), size: (w, h), max: false };
        assert_eq!(on_screens(at(100, 50, 1200, 800), &screens), at(100, 50, 1200, 800));
        assert_eq!(on_screens(at(1500, 50, 1200, 800), &screens), at(1500, 50, 1200, 800), "across the two");
        assert_eq!(on_screens(at(100, -100, 1200, 800), &screens), at(100, 0, 1200, 800), "above the top");
        // The screen it was on (to the left) is gone: onto the nearest, its top-left at the screen's edge.
        let gone = MainWin { pos: (-2500, 100), size: (2400, 1300), max: true };
        assert_eq!(on_screens(gone, &screens), MainWin { pos: (0, 100), size: (1920, 1080), max: true });
        assert_eq!(on_screens(gone, &[]), gone, "no screens known: as it was");
    }
}
