// Copyright (C) 2026 ItsAlphaNeon
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! The workspace background picture the user picks (Settings > Theme ▸ Background, v0.13.46):
//! a PNG or JPEG drawn behind the windows over the workspace colour
//! (`crate::wallpaper::paint`), dimmed by the Background dim slider so the panels stay
//! readable over a bright picture. The choice is a program setting
//! (`crate::settings_file`), never the project's; none chosen (the default) leaves the
//! theme's own picture, or the plain colour. A picture that is missing or does not decode
//! leaves the plain colour too — never a crash.
//!
//! Pictures live in a `Backgrounds` folder. On Android there are two of those the user can
//! reach — the active user folder's (`Documents/Mango Studio/Backgrounds` with the
//! All-files-access grant) and the app's own folder on the shared storage
//! (`Android/data/dev.apikun.mangostudio/files/user/Backgrounds`, `OPENSTUDIO_DATA_DIR`) —
//! and both are read (v0.13.48): the combo lists the union, a name in both resolves to the
//! active user folder's copy, and the chosen picture is found in whichever folder holds it.
//! "Choose picture..." picks a PNG/JPEG from any folder (the Load theme dialog's pattern),
//! copies it into the active folder and chooses it at once, so a picture dropped in a
//! mistyped folder or in Download still gets in. The listing is re-read from disk every
//! time the settings window opens and every time the combo opens — nothing is cached, so a
//! picture copied in while the app runs shows up without a restart.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use crate::app::App;
use crate::prefs;

/// The folder under the user folder the pictures are picked from, next to `Sounds` and
/// `Projects` (`crate::user_folders`).
pub const FOLDER: &str = "Backgrounds";
/// The button that opens the picture picker (Theme ▸ Background).
pub const CHOOSE: &str = "Choose picture...";
/// Where the chosen picture's file name is kept (`crate::prefs` free text); empty is none.
const KEY: &str = "background_picture";
/// The most pictures the menu lists.
const MAX_PICTURES: usize = 127;
/// A picture file larger than this is not taken in (the same cap `crate::wallpaper` reads
/// with, so a chosen picture is never one the painter then refuses in silence).
const MAX_BYTES: u64 = 48 * 1024 * 1024;

thread_local! {
    /// What the last "Choose picture..." did or why it could not, shown in the Background
    /// group until the next pick: a refusal the user can read where they tapped, not only
    /// in the hint bar.
    static NOTE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// The active user folder's `Backgrounds` folder (`None` when the platform has no user
/// folder): where "Choose picture..." copies to.
pub fn folder() -> Option<PathBuf> {
    os_paths::user_dir().map(|d| d.join(FOLDER))
}

/// The app's own folder on the shared storage (`OPENSTUDIO_DATA_DIR`, set by `mobile` on
/// Android to `Android/data/dev.apikun.mangostudio/files/user`; never set on desktop).
fn data_folder() -> Option<PathBuf> {
    let v = std::env::var_os("OPENSTUDIO_DATA_DIR")?;
    Some(PathBuf::from(v).join(FOLDER)).filter(|p| p.is_absolute())
}

/// Every `Backgrounds` folder read, in priority order: the active user folder's first,
/// then the app folder's — once, when both are the same folder (no All-files-access
/// grant: the active user folder IS the app folder).
pub fn folders() -> Vec<PathBuf> {
    dedupe_folders([folder(), data_folder()].into_iter().flatten().collect())
}

/// `dirs` without repeats: the same path twice, or two paths that are one folder on disk
/// (a symlink, a mount alias), keep only the first — the priority order is the caller's.
fn dedupe_folders(dirs: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        let same = out.iter().any(|kept: &PathBuf| {
            kept == &dir
                || matches!((std::fs::canonicalize(kept), std::fs::canonicalize(&dir)), (Ok(a), Ok(b)) if a == b)
        });
        if !same {
            out.push(dir);
        }
    }
    out
}

/// Makes the `Backgrounds` folders when missing, so there is somewhere to drop pictures
/// into (at every startup, when the settings window opens, and before the menu lists
/// them). Best effort: a folder that cannot be made just lists nothing, and says so in
/// the log — the user's folder had none on 2026-12-22 and nothing said why.
pub fn ensure_folder() {
    for dir in folders() {
        if let Err(e) = ensure_folder_in(&dir) {
            eprintln!("[background] the Backgrounds folder {} was not made: {e}", dir.display());
        }
    }
}

/// Makes `dir` (and its parents) when missing.
fn ensure_folder_in(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

/// Whether `name` is a picture file this reads: PNG or JPEG, by extension. Spaces and
/// brackets in the name are fine (`Background anime pas layar Poco (1).jpg`).
fn is_picture(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg"].iter().any(|e| lower.ends_with(e) && lower.len() > e.len())
}

/// The picture file names in `dir`, sorted by name (case-insensitively). A folder that
/// cannot be read lists nothing.
fn names_in(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_picture(n))
        .collect();
    names.sort_by_key(|n| n.to_ascii_lowercase());
    names
}

/// The pictures on offer from `dirs` (priority order): the union of their names, a name
/// held by more than one folder listed once (the earlier folder's copy is the one
/// [`path_in`] resolves), sorted by name, at most [`MAX_PICTURES`]. Read fresh from disk
/// on every call — that re-read is the rescan.
fn pictures_in(dirs: &[PathBuf]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for dir in dirs {
        for name in names_in(dir) {
            if !names.iter().any(|kept| kept.eq_ignore_ascii_case(&name)) {
                names.push(name);
            }
        }
    }
    names.sort_by_key(|n| n.to_ascii_lowercase());
    names.truncate(MAX_PICTURES);
    names
}

/// The pictures on offer: both `Backgrounds` folders', made first so they are there to
/// drop pictures into. Re-read from disk on every call.
pub fn pictures() -> Vec<String> {
    ensure_folder();
    pictures_in(&folders())
}

/// Re-reads the folders (making them first) and says how many pictures are on offer:
/// called when the settings window opens and when the combo opens, so a picture copied
/// in meanwhile is listed without a restart.
pub fn refresh() -> usize {
    pictures().len()
}

/// `dir` shortened for the Background group's hint: from `Documents` when it is under
/// there, the app folder's shape when it is under `Android/data`, else its last three
/// parts — enough to check in a file manager, short enough for the row.
fn short(dir: &Path) -> String {
    let parts: Vec<String> = dir.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    if let Some(i) = parts.iter().position(|p| p == "Documents") {
        return parts[i..].join("/");
    }
    if parts.windows(2).any(|w| w[0] == "Android" && w[1] == "data") {
        return "Android/data/.../files/user/Backgrounds".into();
    }
    parts[parts.len().saturating_sub(3)..].join("/")
}

/// The Background group's hint lines: how many pictures were found, the folders read, and
/// what the last "Choose picture..." did. Short lines, one row each.
pub fn hint_lines() -> Vec<String> {
    let dirs = folders();
    let count = pictures_in(&dirs).len();
    let mut lines = vec![match count {
        0 => "No pictures found yet. Choose one, or copy PNG/JPG in:".into(),
        1 => "1 picture found in:".into(),
        n => format!("{n} pictures found in:"),
    }];
    lines.extend(dirs.iter().map(|d| short(d)));
    if let Some(note) = NOTE.with(|n| n.borrow().clone()) {
        lines.push(note);
    }
    lines
}

/// The chosen picture's file name, or `None` for none. Only a plain file name counts: a
/// value with a path in it (edited into `settings.txt` by hand) is none, so the picture
/// always comes from a `Backgrounds` folder.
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

/// `name`'s file in `dirs` (priority order): the first folder that holds it, else the
/// first folder's path for it (missing there, so the painter leaves the plain colour).
fn path_in(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    dirs.iter().map(|d| d.join(name)).find(|p| p.is_file()).or_else(|| dirs.first().map(|d| d.join(name)))
}

/// The chosen picture's file, when one is chosen: found in whichever `Backgrounds`
/// folder holds it.
pub fn chosen_path() -> Option<PathBuf> {
    path_in(&folders(), &chosen()?)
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

/// Takes the picture at `src` in: checked (PNG/JPEG, at most 48 MB, decodes within the
/// painter's 6144 px side cap), copied into `dest_dir` and returned by the name it is
/// kept under. A name already taken by another file is kept apart as `name (2).jpg`,
/// `name (3).jpg`, … — the file that was there is never overwritten; the very file
/// already in `dest_dir` is itself, no copy. On refusal nothing is copied and the
/// reason is the error, worded for the hint.
fn import_into(src: &Path, dest_dir: &Path) -> Result<String, String> {
    let name = src.file_name().and_then(|n| n.to_str()).filter(|n| is_picture(n)).ok_or("Not a PNG or JPG picture")?;
    let size = std::fs::metadata(src).map_err(|e| format!("Could not read the picture: {e}"))?.len();
    if size > MAX_BYTES {
        return Err(format!("Picture too large ({} MB, max 48 MB)", size / (1024 * 1024)));
    }
    if !crate::wallpaper::readable_user_picture(src) {
        return Err("Picture too large (max 6144 px a side) or unreadable".into());
    }
    ensure_folder_in(dest_dir).map_err(|e| format!("Could not make the Backgrounds folder: {e}"))?;
    let dest = dest_dir.join(name);
    let same_file = matches!(
        (std::fs::canonicalize(src), std::fs::canonicalize(&dest)),
        (Ok(a), Ok(b)) if a == b
    );
    if same_file {
        return Ok(name.to_string());
    }
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let mut kept = name.to_string();
    let mut n = 2;
    while dest_dir.join(&kept).exists() {
        kept = if ext.is_empty() { format!("{stem} ({n})") } else { format!("{stem} ({n}).{ext}") };
        n += 1;
    }
    std::fs::copy(src, dest_dir.join(&kept)).map_err(|e| format!("Could not copy the picture in: {e}"))?;
    Ok(kept)
}

impl App {
    /// The Background picture combo was clicked: None, then both `Backgrounds` folders'
    /// pictures (re-read now), under its box (`x`, `y`: the box's bottom left), the
    /// current pick marked.
    pub(crate) fn background_menu(&mut self, x: f32, y: f32) {
        use crate::playlist::{Cmd, Mark, PItem, Popup};
        let now = chosen();
        let pics = pictures();
        let mut items = vec![PItem::new("None", Cmd::Background(None)).mark(Mark::Radio(now.is_none()))];
        if pics.is_empty() {
            items.push(PItem::head("No pictures found - use Choose picture..."));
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

    /// "Choose picture..." (Theme ▸ Background): the file dialog (the Load theme pattern),
    /// PNG/JPEG only, starting in the user folder so its subfolders — a mistyped
    /// `Bacgrounds` included — are one tap away; any folder can be browsed to.
    pub(crate) fn background_dialog(&mut self) {
        let start = os_paths::user_dir().or_else(folder);
        let dlg = crate::filedlg::FileDlg::new(
            crate::filedlg::Mode::Open,
            "Choose background picture",
            "background",
            crate::dialog::Then::BackgroundPicture,
        )
        .filter("Picture", &["png", "jpg", "jpeg"])
        .start(start.as_deref());
        self.file_dialog(dlg);
    }

    /// The picture picker answered (`Then::BackgroundPicture`): the file is copied into
    /// the active `Backgrounds` folder and chosen at once; a refusal says why in the
    /// message and in the Background group's hint, and changes nothing.
    pub(crate) fn background_chosen(&mut self, src: PathBuf) {
        let outcome = folder().ok_or_else(|| "No Backgrounds folder on this device".to_string()).and_then(|dir| import_into(&src, &dir));
        let message = match outcome {
            Ok(name) => {
                choose(Some(&name));
                format!("Background picture: {name}")
            }
            Err(why) => format!("Background picture not set: {why}"),
        };
        NOTE.with(|n| *n.borrow_mut() = Some(message.clone()));
        self.state.message = Some(message);
        self.invalidate();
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
    /// other files and a missing folder list nothing. Names with spaces and brackets
    /// (the user's `Background anime pas layar Poco (1).jpg`) list like any other.
    #[test]
    fn only_pictures_are_listed_sorted() {
        let dir = temp("list");
        for name in ["b.JPG", "a.png", "C.jpeg", "Background anime pas layar Poco (1).jpg", "notes.txt", "song.wav", ".png"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        std::fs::create_dir_all(dir.join("sub.png")).unwrap();
        assert_eq!(names_in(&dir), ["a.png", "b.JPG", "Background anime pas layar Poco (1).jpg", "C.jpeg"]);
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
        assert_eq!(pictures_in(std::slice::from_ref(&dir)).len(), MAX_PICTURES);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Both folders list together (v0.13.48): the union, a name in both once, and the
    /// chosen name resolving to the first folder that holds it — so a picture copied
    /// into either `Backgrounds` folder (Documents or Android/data) is found.
    #[test]
    fn both_folders_list_together_and_resolve() {
        let docs = temp("docs");
        let data = temp("data");
        std::fs::write(docs.join("anime.jpg"), b"docs").unwrap();
        std::fs::write(data.join("anime.jpg"), b"data").unwrap();
        std::fs::write(data.join("Background anime pas layar Poco (1).jpg"), b"data").unwrap();
        std::fs::write(data.join("357a9468-5364-4140-b674-918a1ce3d80d.jpeg"), b"data").unwrap();
        let dirs = vec![docs.clone(), data.clone()];
        assert_eq!(
            pictures_in(&dirs),
            ["357a9468-5364-4140-b674-918a1ce3d80d.jpeg", "anime.jpg", "Background anime pas layar Poco (1).jpg"],
            "the union, the shared name once"
        );
        assert_eq!(path_in(&dirs, "anime.jpg"), Some(docs.join("anime.jpg")), "the active folder wins a shared name");
        assert_eq!(
            path_in(&dirs, "Background anime pas layar Poco (1).jpg"),
            Some(data.join("Background anime pas layar Poco (1).jpg")),
            "a picture only in the second folder resolves there"
        );
        assert_eq!(path_in(&dirs, "missing.png"), Some(docs.join("missing.png")), "missing: the first folder's path");
        // The same folder twice (no grant: active == app folder) is read once.
        assert_eq!(dedupe_folders(vec![docs.clone(), docs.clone()]).len(), 1);
        let _ = std::fs::remove_dir_all(&docs);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// A picture copied in after the last listing shows on the next one — the rescan the
    /// combo and the settings window do, with no restart and no cache to go stale.
    #[test]
    fn a_picture_copied_in_shows_on_the_next_listing() {
        let dir = temp("rescan");
        assert!(pictures_in(std::slice::from_ref(&dir)).is_empty());
        std::fs::write(dir.join("anime.jpg"), b"x").unwrap();
        assert_eq!(pictures_in(std::slice::from_ref(&dir)), ["anime.jpg"]);
        std::fs::remove_file(dir.join("anime.jpg")).unwrap();
        assert!(pictures_in(std::slice::from_ref(&dir)).is_empty(), "and a removed one goes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// "Choose picture..." takes a picture in from any folder: copied under its own name
    /// (spaces and brackets kept), a taken name kept apart as `name (2).jpg` without
    /// overwriting, the file already in the folder itself, and refusals — not a picture,
    /// unreadable, past the size cap — copying nothing.
    #[test]
    fn a_chosen_picture_is_copied_in() {
        let from = temp("from");
        let dest = temp("dest").join(FOLDER);
        // A real 1x1 PNG (the painter must be able to read what is taken in).
        let png = {
            let mut pm = tiny_skia::Pixmap::new(1, 1).unwrap();
            pm.fill(tiny_skia::Color::from_rgba8(0x20, 0x40, 0x60, 0xff));
            pm.encode_png().unwrap()
        };
        let src = from.join("Background anime pas layar Poco (1).jpg");
        std::fs::write(&src, &png).unwrap();
        assert_eq!(import_into(&src, &dest).unwrap(), "Background anime pas layar Poco (1).jpg");
        assert_eq!(std::fs::read(dest.join("Background anime pas layar Poco (1).jpg")).unwrap(), png);
        // Choosing the same file again keeps it apart, never overwriting the first copy.
        assert_eq!(import_into(&src, &dest).unwrap(), "Background anime pas layar Poco (1) (2).jpg");
        // Choosing the copy already in the folder is itself: no second copy.
        let inside = dest.join("Background anime pas layar Poco (1).jpg");
        assert_eq!(import_into(&inside, &dest).unwrap(), "Background anime pas layar Poco (1).jpg");
        assert_eq!(names_in(&dest).len(), 2);
        // Refusals copy nothing.
        let text = from.join("notes.txt");
        std::fs::write(&text, b"hello").unwrap();
        assert!(import_into(&text, &dest).is_err(), "not a picture");
        let broken = from.join("broken.jpg");
        std::fs::write(&broken, b"not a jpeg at all").unwrap();
        assert!(import_into(&broken, &dest).unwrap_err().contains("unreadable"));
        let huge = from.join("huge.jpg");
        let f = std::fs::File::create(&huge).unwrap();
        f.set_len(MAX_BYTES + 1).unwrap();
        drop(f);
        assert!(import_into(&huge, &dest).unwrap_err().contains("too large"));
        assert_eq!(names_in(&dest).len(), 2, "nothing refused was copied");
        let _ = std::fs::remove_dir_all(&from);
        let _ = std::fs::remove_dir_all(dest.parent().unwrap());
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

    /// The hint names the folders the way a file manager shows them.
    #[test]
    fn the_hint_shortens_the_folders() {
        assert_eq!(
            short(Path::new("/storage/emulated/0/Documents/Mango Studio/Backgrounds")),
            "Documents/Mango Studio/Backgrounds"
        );
        assert_eq!(
            short(Path::new("/storage/emulated/0/Android/data/dev.apikun.mangostudio/files/user/Backgrounds")),
            "Android/data/.../files/user/Backgrounds"
        );
        assert_eq!(short(Path::new("/home/user/.config/Mango Studio/Backgrounds")), ".config/Mango Studio/Backgrounds");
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
