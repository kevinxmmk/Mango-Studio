// Copyright (C) 2026 ItsAlphaNeon
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! The last session: the project as it was left, brought back on the next start — saved or
//! not.
//!
//! This is NOT autosave. Autosave was removed in v0.13.23 (a backup written every so often
//! while the project stayed open) and stays removed: there is no timer here, no Autosave
//! setting, no `(autosaved on ...)` file. What this does, once per run, is:
//!
//! - on the app going to the background (`Shell::suspended`, Android's pause), write ONE
//!   snapshot of the project as it is now — a plain `.flp` plus a two-line sidecar — to
//!   `<user folder>/Session/`;
//! - on the next start, `startup_project` opens that snapshot first, before the Startup
//!   project choice applies.
//!
//! The snapshot is a copy, not a save: it never becomes the project's file (`state.path`),
//! never becomes the last used project, never enters Recent, and never marks the project
//! saved. FILE ▸ Save stays the only way to save a `.flp`. Deleting the `Session` folder
//! just turns the restore off for one start (the startup choice applies instead).

use std::path::{Path, PathBuf};

use crate::app::App;

/// The snapshot: the project as a plain `.flp`, openable by `App::open` like any project.
const FILE: &str = "Last session.flp";
/// The snapshot's sidecar: line 1 the project's own `.flp` path (empty: never saved), line 2
/// `unsaved` or `saved` (whether the project had unsaved changes when the snapshot was taken).
const META: &str = "Last session.meta";
/// A snapshot being written: a fresh temp name each time, renamed into place (see `write`).
const TEMP_PREFIX: &str = ".session-";
const TEMP_SUFFIX: &str = ".tmp";

/// The session folder: `<user folder>/Session`. Tests: the folder their thread set in
/// `TEST_DIR`, else none (nothing is written or read).
pub fn dir() -> Option<PathBuf> {
    #[cfg(test)]
    return TEST_DIR.with(|d| d.borrow().clone());
    #[cfg(not(test))]
    os_paths::user_dir().map(|d| d.join("Session"))
}

#[cfg(test)]
thread_local! {
    pub static TEST_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Write the session snapshot of the project as it is now: the sidecar first, then the `.flp`
/// (see the DESIGN.md note on the order). Best-effort throughout: a snapshot that cannot be
/// written (no user folder, the disk full, a project loading or an export rendering) is
/// skipped silently — the snapshot from before stays, and the app never trips over it.
pub(crate) fn write(app: &mut App) {
    let Some(dir) = dir() else { return };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    clean_temps(&dir);
    // The sidecar first: if the run dies between the two writes, what is left is the previous
    // snapshot with the current path and dirty flag — the path is the dangerous part (Save
    // writes to it) and it is the current one; the `.flp` being one snapshot old only loses
    // the last edits. The other order (new `.flp`, old sidecar) could restore new content
    // with a stale path, and Save would then overwrite the wrong file.
    write_sidecar(&dir, app.state.path.as_deref(), app.unsaved());
    // A copy, not a save (`save_copy_with`): the live project keeps its file, name, unsaved
    // changes and message, and the last used project and Recent are put back. The target is a
    // fresh temp name, so `write_project`'s "overwritten on" backup never fires for it (it
    // only backs up a target that already is a file); the rename then swaps it in.
    let tmp = dir.join(format!("{TEMP_PREFIX}{}{TEMP_SUFFIX}", std::process::id()));
    match app.save_copy_with(tmp.clone(), &mut |_| {}) {
        Some(Ok(())) => {
            let target = dir.join(FILE);
            if std::fs::rename(&tmp, &target).is_err() {
                let _ = std::fs::copy(&tmp, &target);
                let _ = std::fs::remove_file(&tmp);
            }
        }
        _ => {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

/// Bring the last session back: the snapshot's project, with its own file (or untitled) and
/// its dirty flag. False when there is no snapshot, or it does not open — the caller then
/// falls back to the Startup project choice. A snapshot that does not open is removed (it is
/// a cache, not user data): the next start does not retry it forever.
pub(crate) fn restore(app: &mut App) -> bool {
    let Some(dir) = dir() else { return false };
    let file = dir.join(FILE);
    if !file.is_file() {
        return false;
    }
    let (path, dirty) = read_sidecar(&dir);
    // The snapshot is not the last used project, nor a recent one (as a template opened as a
    // new project is not either).
    let (last, recent) = (crate::templates::last_kept(), crate::recent::list());
    if !app.open(file.clone()) {
        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_file(dir.join(META));
        return false;
    }
    crate::templates::restore_last(last);
    crate::recent::restore(&recent);
    app.state.path = path;
    if dirty {
        app.mark_restored_unsaved();
    }
    app.state.message = Some("Session restored".to_string());
    true
}

/// The sidecar: the project's own path (empty: never saved) and whether it had unsaved changes.
fn write_sidecar(dir: &Path, path: Option<&Path>, dirty: bool) {
    let path = path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let text = format!("{}\n{}\n", path, if dirty { "unsaved" } else { "saved" });
    let _ = std::fs::write(dir.join(META), text);
}

/// The sidecar, read back. Anything unreadable or malformed falls back to the safe default:
/// no path (untitled — Save asks where) and unsaved (replacing or closing it still asks).
fn read_sidecar(dir: &Path) -> (Option<PathBuf>, bool) {
    let Ok(text) = std::fs::read_to_string(dir.join(META)) else {
        return (None, true);
    };
    let mut lines = text.lines();
    let path = lines.next().unwrap_or("").trim();
    let path = (!path.is_empty()).then(|| PathBuf::from(path));
    let dirty = lines.next().map_or(true, |l| l.trim() != "saved");
    (path, dirty)
}

/// Temp files of runs killed mid-write: stale, small, and in the way of nothing — removed.
fn clean_temps(dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(TEMP_PREFIX) && name.ends_with(TEMP_SUFFIX) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;
    use crate::backup;
    use crate::prefs;
    use crate::templates;

    /// A fresh folder for this test's session files (this thread's `dir`), with the templates
    /// folder empty (no template interferes with the Startup project fallback) and the backup
    /// folder watched (a snapshot must never litter it).
    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("os_session_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TEST_DIR.with(|d| *d.borrow_mut() = Some(dir.join("Session")));
        templates::TEST_DIR.with(|d| *d.borrow_mut() = Some(dir.join("Templates")));
        backup::TEST_DIR.with(|d| *d.borrow_mut() = Some(dir.join("Backup")));
        dir
    }

    /// The Startup project choice this test uses, kept for the call and put back after.
    fn with_choice(choice: usize) -> usize {
        let kept = prefs::index(&prefs::STARTUP_PROJECT);
        prefs::set_choice(&prefs::STARTUP_PROJECT, choice);
        kept
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).map(|r| r.flatten().filter_map(|e| e.file_name().into_string().ok()).collect()).unwrap_or_default();
        v.sort();
        v
    }

    /// A project with something to lose: a tempo and a channel name no template has.
    fn worked() -> App {
        let mut app = App::new(None);
        app.state.tempo = 140.0;
        app.state.project.channels[0].name = Some("Session work".to_string());
        app
    }

    /// A cold start restores an unsaved project whole: its tempo and channel, untitled, and
    /// still unsaved (replacing or closing it still asks first).
    #[test]
    fn cold_start_restores_an_unsaved_project() {
        let dir = scratch("unsaved");
        let kept = with_choice(1);
        let mut app = worked();
        assert!(app.unsaved());
        write(&mut app);
        assert_eq!(names(&dir.join("Session")), ["Last session.flp", "Last session.meta"]);
        let mut next = App::new(None);
        assert!(restore(&mut next));
        assert_eq!(next.state.tempo, 140.0);
        assert_eq!(next.state.project.channels[0].name.as_deref(), Some("Session work"));
        assert_eq!(next.state.path, None, "untitled: Save asks where");
        assert_eq!(next.title(), "[untitled]");
        assert!(next.unsaved(), "restored dirty, so it still asks before being replaced");
        assert_eq!(next.state.message.as_deref(), Some("Session restored"));
        prefs::set_choice(&prefs::STARTUP_PROJECT, kept);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A cold start restores a saved project with its edits, its file, and its dirty flag —
    /// while the file on disk still holds the saved version (the snapshot never touches it).
    #[test]
    fn cold_start_restores_a_saved_project_without_touching_its_file() {
        let dir = scratch("saved");
        let kept = with_choice(1);
        let mut app = worked();
        let song = dir.join("Song.flp");
        app.save_to(song.clone());
        assert!(!app.unsaved(), "saved");
        assert_eq!(templates::last_project(), Some(std::path::absolute(&song).unwrap()));
        app.state.tempo = 111.0;
        assert!(app.unsaved());
        write(&mut app);
        // The file on disk still holds the saved version.
        let mut probe = App::new(None);
        assert!(probe.open(song.clone()));
        assert_eq!(probe.state.tempo, 140.0, "the file on disk is the saved version");
        let mut next = App::new(None);
        assert!(restore(&mut next));
        assert_eq!(next.state.tempo, 111.0, "the edits come back");
        assert_eq!(next.state.path.as_deref(), Some(song.as_path()));
        assert!(next.unsaved(), "the edits are still unsaved");
        assert_eq!(templates::last_project(), Some(std::path::absolute(&song).unwrap()), "the session file is not the last used project");
        prefs::set_choice(&prefs::STARTUP_PROJECT, kept);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A project snapshotted with no edits restores as saved (no surprise discard prompt).
    #[test]
    fn a_saved_project_restores_as_saved() {
        let dir = scratch("clean");
        let kept = with_choice(1);
        let mut app = worked();
        let song = dir.join("Song.flp");
        app.save_to(song.clone());
        write(&mut app);
        let mut next = App::new(None);
        assert!(restore(&mut next));
        assert_eq!((next.state.tempo, next.state.path.as_deref()), (140.0, Some(song.as_path())));
        assert!(!next.unsaved());
        prefs::set_choice(&prefs::STARTUP_PROJECT, kept);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Writing a session changes nothing live: not the last used project, not Recent, not the
    /// path, not the message, not the dirty flag — and the Backup folder stays empty (no
    /// "(overwritten on...)" copy of the old snapshot).
    #[test]
    fn writing_a_session_changes_nothing_live() {
        let dir = scratch("live");
        let kept = with_choice(1);
        let mut app = worked();
        let song = dir.join("Song.flp");
        app.save_to(song.clone());
        app.state.tempo = 111.0;
        let (last, recent, path, unsaved) = (templates::last_project(), crate::recent::list(), app.state.path.clone(), app.unsaved());
        let message = app.state.message.clone();
        write(&mut app);
        assert_eq!(templates::last_project(), last);
        assert_eq!(crate::recent::list(), recent);
        assert_eq!(app.state.path, path);
        assert_eq!(app.state.message, message);
        assert_eq!(app.unsaved(), unsaved);
        assert_eq!(names(&dir.join("Backup")), Vec::<String>::new(), "no overwritten backup of the snapshot");
        assert!(dir.join("Session").join("Last session.flp").is_file());
        prefs::set_choice(&prefs::STARTUP_PROJECT, kept);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A corrupt snapshot falls back to the Startup project choice (the Default template here)
    /// without a panic — and the broken files are gone, so the next start does not retry them.
    #[test]
    fn a_corrupt_session_falls_back_to_the_template() {
        let dir = scratch("corrupt");
        let kept = with_choice(1);
        let session = dir.join("Session");
        std::fs::create_dir_all(&session).unwrap();
        std::fs::write(session.join(FILE), b"not a project").unwrap();
        std::fs::write(session.join(META), "/nowhere/Song.flp\nunsaved\n").unwrap();
        let mut app = App::new(None);
        assert!(!restore(&mut app));
        assert!(!session.join(FILE).exists() && !session.join(META).exists(), "the broken snapshot is removed");
        app.startup_project();
        assert_eq!((app.state.tempo, app.state.project.channels.len()), (130.0, 5), "no template file: App::new's project, untouched");
        prefs::set_choice(&prefs::STARTUP_PROJECT, kept);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// No snapshot: the Startup project choice applies exactly as before (Default template
    /// here, and Empty project leaves `App::new`'s project untouched).
    #[test]
    fn no_session_uses_the_startup_choice() {
        let dir = scratch("none");
        let kept = with_choice(1);
        let mut app = App::new(None);
        assert!(!restore(&mut app));
        app.startup_project();
        assert_eq!((app.state.tempo, app.state.project.channels.len()), (130.0, 5), "no template file: App::new's project, untouched");
        prefs::set_choice(&prefs::STARTUP_PROJECT, 0);
        let mut app = App::new(None);
        app.startup_project();
        assert_eq!((app.state.tempo, app.state.project.channels.len(), app.state.file.is_none()), (130.0, 5, true), "App::new's project, untouched");
        prefs::set_choice(&prefs::STARTUP_PROJECT, kept);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Restoring does not make the session file the last used project, and a missing sidecar
    /// restores the project untitled and unsaved (the safe default) rather than guessing a path.
    #[test]
    fn restoring_keeps_the_last_used_project() {
        let dir = scratch("last");
        let kept = with_choice(1);
        let mut app = worked();
        let song = dir.join("Song.flp");
        app.save_to(song.clone());
        write(&mut app);
        // The sidecar is lost: the project still comes back, untitled and unsaved.
        std::fs::remove_file(dir.join("Session").join(META)).unwrap();
        let mut next = App::new(None);
        assert!(restore(&mut next));
        assert_eq!(next.state.tempo, 140.0);
        assert_eq!(next.state.path, None);
        assert!(next.unsaved());
        assert_eq!(templates::last_project(), Some(std::path::absolute(&song).unwrap()));
        prefs::set_choice(&prefs::STARTUP_PROJECT, kept);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
