// Copyright (C) 2026 ItsAlphaNeon
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! The workspace background picture the user picks (Settings > Theme ▸ Background, v0.13.46):
//! a PNG or JPEG from the user folder's `Backgrounds` folder, drawn behind the windows over the
//! workspace colour (`crate::wallpaper::paint`), dimmed by the Background dim slider so the
//! panels stay readable over a bright picture. The choice is a program setting
//! (`crate::settings_file`), never the project's; none chosen (the default) leaves the theme's
//! own picture, or the plain colour. A picture that is missing or does not decode leaves the
//! plain colour too — never a crash.

use std::path::{Path, PathBuf};

use crate::app::App;
use crate::prefs;

/// The folder under the user folder the pictures are picked from, next to `Sounds` and
/// `Projects` (`crate::user_folders`).
pub const FOLDER: &str = "Backgrounds";
/// Where the chosen picture's file name is kept (`crate::prefs` free text); empty is none.
const KEY: &str = "background_picture";
/// The most pictures the menu lists.
const MAX_PICTURES: usize = 127;

/// The `Backgrounds` folder (`None` when the platform has no user folder).
pub fn folder() -> Option<PathBuf> {
    os_paths::user_dir().map(|d| d.join(FOLDER))
}

/// Makes the `Backgrounds` folder when missing, so there is somewhere to drop pictures into
/// (at every startup, when the settings window opens, and before the menu lists them). Best
/// effort: a folder that cannot be made just lists nothing, and says so in the log — the
/// user's folder had none on 2026-12-22 and nothing said why.
pub fn ensure_folder() {
    if let Some(dir) = folder() {
        if let Err(e) = ensure_folder_in(&dir) {
            eprintln!("[background] the Backgrounds folder was not made: {e}");
        }
    }
}

/// Makes `dir` (and its parents) when missing.
fn ensure_folder_in(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

/// Whether `name` is a picture file this reads: PNG or JPEG, by extension.
fn is_picture(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg"].iter().any(|e| lower.ends_with(e) && lower.len() > e.len())
}

/// The picture file names in `dir`, sorted by name (case-insensitively), at most
/// [`MAX_PICTURES`]. A folder that cannot be read lists nothing.
fn names_in(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_picture(n))
        .collect();
    names.sort_by_key(|n| n.to_ascii_lowercase());
    names.truncate(MAX_PICTURES);
    names
}

/// The pictures on offer: the `Backgrounds` folder's, made first so it is there to drop
/// pictures into.
pub fn pictures() -> Vec<String> {
    ensure_folder();
    folder().map_or_else(Vec::new, |d| names_in(&d))
}

/// The chosen picture's file name, or `None` for none. Only a plain file name counts: a
/// value with a path in it (edited into `settings.txt` by hand) is none, so the picture
/// always comes from the `Backgrounds` folder.
pub fn chosen() -> Option<String> {
    let name = prefs::text(KEY)?;
    let name = name.trim();
    (!name.is_empty() && !name.contains(['/', '\\']) && name != "." && name != "..").then(|| name.to_string())
}

/// Keeps `name` as the background picture (`None`: none, the theme's picture or the plain
/// colour shows). The picture read last is dropped, so a file replaced under the same name
/// is read again.
pub fn choose(name: Option<&str>) {
    prefs::set_text(KEY, name.unwrap_or(""));
    crate::wallpaper::forget();
}

/// The chosen picture's file, when one is chosen.
pub fn chosen_path() -> Option<PathBuf> {
    Some(folder()?.join(chosen()?))
}

/// How far the picture is dimmed toward the workspace colour, 0 (as it is) to 100 (the
/// plain colour): the Background dim slider.
pub fn dim() -> u16 {
    prefs::slider(&prefs::BACKGROUND_DIM)
}

/// `dim` (0..=100) as the alpha of the workspace colour laid over the picture.
pub fn dim_alpha(dim: u16) -> u8 {
    (u32::from(dim.min(100)) * 255 / 100) as u8
}

impl App {
    /// The Background picture combo was clicked: None, then the `Backgrounds` folder's
    /// pictures, under its box (`x`, `y`: the box's bottom left), the current pick marked.
    /// The folder is made first, so it is there to drop pictures into.
    pub(crate) fn background_menu(&mut self, x: f32, y: f32) {
        use crate::playlist::{Cmd, Mark, PItem, Popup};
        let now = chosen();
        let pics = pictures();
        let mut items = vec![PItem::new("None", Cmd::Background(None)).mark(Mark::Radio(now.is_none()))];
        if pics.is_empty() {
            items.push(PItem::head("No pictures in the Backgrounds folder"));
        }
        items.extend(
            pics.into_iter()
                .map(|name| PItem::new(name.clone(), Cmd::Background(Some(name.clone()))).mark(Mark::Radio(now.as_deref() == Some(&name)))),
        );
        self.state.playlist.popup = Some(Popup { x, y: y + 1.0, items, sub: None, scroll: [0; 2] });
        self.invalidate();
    }

    /// A row of the Background picture menu was picked (`Cmd::Background`): kept, and the
    /// workspace repaints with it at once. Returns the message.
    pub(crate) fn set_background(&mut self, name: Option<String>) -> Option<String> {
        choose(name.as_deref());
        self.invalidate();
        Some(match name {
            Some(name) => format!("Background picture: {name}"),
            None => "Background picture: none".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("os_background_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Only PNG and JPEG files are listed, sorted by name whatever their case; folders,
    /// other files and a missing folder list nothing.
    #[test]
    fn only_pictures_are_listed_sorted() {
        let dir = temp("list");
        for name in ["b.JPG", "a.png", "C.jpeg", "notes.txt", "song.wav", ".png"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        std::fs::create_dir_all(dir.join("sub.png")).unwrap();
        assert_eq!(names_in(&dir), ["a.png", "b.JPG", "C.jpeg"]);
        assert!(names_in(&dir.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The menu's list is capped, so a folder of thousands stays a menu.
    #[test]
    fn the_list_is_capped() {
        let dir = temp("cap");
        for i in 0..MAX_PICTURES + 5 {
            std::fs::write(dir.join(format!("p{i:03}.png")), b"x").unwrap();
        }
        assert_eq!(names_in(&dir).len(), MAX_PICTURES);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The kept choice: a plain file name, or none for empty and for anything with a path.
    #[test]
    fn the_choice_is_a_plain_file_name() {
        let kept = prefs::text(KEY);
        choose(Some("wall.jpg"));
        assert_eq!(chosen().as_deref(), Some("wall.jpg"));
        choose(None);
        assert_eq!(chosen(), None);
        for bad in ["../wall.jpg", "sub/wall.jpg", "sub\\wall.jpg", "..", "  "] {
            prefs::set_text(KEY, bad);
            assert_eq!(chosen(), None, "{bad:?} is not a plain name");
        }
        prefs::set_text(KEY, kept.as_deref().unwrap_or(""));
    }

    /// The folder is made when missing (parents too) and left alone when it is there.
    #[test]
    fn the_folder_is_made_when_missing() {
        let dir = temp("ensure");
        let nested = dir.join("Mango Studio").join(FOLDER);
        ensure_folder_in(&nested).unwrap();
        assert!(nested.is_dir());
        ensure_folder_in(&nested).unwrap();
        assert!(nested.is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The dim slider's ends and middle as overlay alpha.
    #[test]
    fn dim_becomes_alpha() {
        assert_eq!(dim_alpha(0), 0);
        assert_eq!(dim_alpha(100), 255);
        assert_eq!(dim_alpha(45), 114);
        assert_eq!(dim_alpha(200), 255, "over the top is the top");
    }
}
