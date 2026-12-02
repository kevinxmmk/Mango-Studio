// Copyright (C) 2026 ItsAlphaNeon
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! Project backups (settings window, File ▸ Backup). There is no automatic backup: saving over a file first copies the
//! old file to `<user folder>/Projects/Backup` as `<name> (overwritten on M-D-YYYY at HhMM).flp`, and FILE ▸ Revert to
//! last backup opens the newest such copy (or an autosave file left from before, by the time in its name). With
//! Location's "project data folder" (the default), a project with a data folder backs its overwritten copies up to
//! `<data folder>/Backup` instead (`crate::data_folder::backup_folder`).
// spec: ui/settings-choices.md "Backup files", ui/data-folder.md §3

use std::path::{Path, PathBuf};

use chrono::{Datelike, NaiveDateTime, Timelike};

/// The global backup folder: `<user folder>/Projects/Backup` (a project with a data folder may back up there instead:
/// `crate::data_folder::backup_folder`). Tests: the folder their thread set in `TEST_DIR`, else none (nothing is
/// written).
pub fn folder() -> Option<PathBuf> {
    #[cfg(test)]
    return TEST_DIR.with(|d| d.borrow().clone());
    #[cfg(not(test))]
    os_paths::user_dir().map(|d| d.join("Projects").join("Backup"))
}

#[cfg(test)]
thread_local! {
    pub static TEST_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// FL's time stamp in backup names: `M-D-YYYY at HhMM`, 24-hour clock, no leading zeros but the minutes'.
pub fn stamp(t: NaiveDateTime) -> String {
    format!("{}-{}-{} at {}h{:02}", t.month(), t.day(), t.year(), t.hour(), t.minute())
}

/// A backup's file name: `<name> (<what> on <stamp>).flp`; `what` is "autosaved" or "overwritten".
pub fn file_name(name: &str, what: &str, t: NaiveDateTime) -> String {
    format!("{name} ({what} on {}).flp", stamp(t))
}

/// The name backups give the project: its file's, or `untitled` for a project never saved.
pub fn project_name(path: Option<&Path>) -> String {
    path.and_then(Path::file_stem).map_or_else(|| "untitled".to_string(), |n| n.to_string_lossy().into_owned())
}

/// When backup `file` of `name` was written, if it is one of kind `what` ("autosaved" or "overwritten"): (year,
/// month, day, hour, minute). "autosaved" only matches files left from before autosave was removed.
pub(crate) fn saved_at(file: &str, name: &str, what: &str) -> Option<(u32, u32, u32, u32, u32)> {
    let rest = file.strip_prefix(name)?.strip_prefix(" (")?.strip_prefix(what)?.strip_prefix(" on ")?.strip_suffix(").flp")?;
    let (date, time) = rest.split_once(" at ")?;
    let mut d = date.split('-').map(str::parse::<u32>);
    let (Some(Ok(m)), Some(Ok(day)), Some(Ok(y)), None) = (d.next(), d.next(), d.next(), d.next()) else { return None };
    let (h, min) = time.split_once('h')?;
    Some((y, m, day, h.parse().ok()?, min.parse().ok()?))
}

/// Before the project is saved over `target`: an existing file there is copied to the backup folder `dir` as
/// `<name> (overwritten on ...).flp` (a copy of that name made earlier in the same minute is kept).
pub fn keep_overwritten(target: &Path, dir: Option<PathBuf>) {
    let Some(dir) = dir.filter(|_| target.is_file()) else { return };
    let to = dir.join(file_name(&project_name(Some(target)), "overwritten", chrono::Local::now().naive_local()));
    if !to.exists() && std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::copy(target, to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Action, App};
    use crate::prefs;
    use crate::views::settings::{self, SAct};

    fn at(m: u32, d: u32, h: u32, min: u32) -> NaiveDateTime {
        chrono::NaiveDate::from_ymd_opt(2026, m, d).unwrap().and_hms_opt(h, min, 30).unwrap()
    }

    /// A fresh folder for this test's backups (this thread's `folder`).
    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("os_backup_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        TEST_DIR.with(|d| *d.borrow_mut() = Some(dir.clone()));
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).map(|r| r.flatten().filter_map(|e| e.file_name().into_string().ok()).collect()).unwrap_or_default();
        v.sort();
        v
    }

    #[test]
    fn names_follow_fl() {
        assert_eq!(file_name("gs7", "autosaved", at(10, 15, 0, 13)), "gs7 (autosaved on 10-15-2026 at 0h13).flp");
        assert_eq!(file_name("untitled", "overwritten", at(3, 4, 18, 5)), "untitled (overwritten on 3-4-2026 at 18h05).flp");
        assert_eq!(project_name(None), "untitled");
        assert_eq!(project_name(Some(Path::new("/music/My song.flp"))), "My song");
        assert_eq!(saved_at("gs7 (autosaved on 10-15-2026 at 0h13).flp", "gs7", "autosaved"), Some((2026, 10, 15, 0, 13)));
        for other in ["gs7 (overwritten on 10-15-2026 at 0h13).flp", "gs70 (autosaved on 10-15-2026 at 0h13).flp", "gs7.flp"] {
            assert_eq!(saved_at(other, "gs7", "autosaved"), None, "{other}");
        }
        assert_eq!(saved_at("gs7 (overwritten on 10-15-2026 at 0h13).flp", "gs7", "overwritten"), Some((2026, 10, 15, 0, 13)));
    }

    /// Saving over a file keeps the old one as an "overwritten on" copy; nothing is written on its own, and no
    /// autosave appears however long the project stays open and changed.
    #[test]
    fn overwritten_copies_kept_on_save() {
        let dir = scratch("files");
        let mut app = App::new(None);
        let work = dir.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let song = work.join("song.flp");
        app.save_to(song.clone());
        assert!(song.is_file());
        assert_eq!(names(&dir), ["work"], "a new file: nothing saved over");
        app.state.tempo = 99.0;
        app.save_to(song.clone());
        let over: Vec<String> = names(&dir).into_iter().filter(|n| n.starts_with("song (overwritten on ")).collect();
        assert_eq!(over.len(), 1, "{:?}", names(&dir));
        assert_ne!(std::fs::read(dir.join(&over[0])).unwrap(), std::fs::read(&song).unwrap(), "the file as it was");
        assert!(names(&dir).iter().all(|n| !n.contains("autosaved")), "no automatic backup: {:?}", names(&dir));
        // Saving again in the same minute keeps the one copy.
        app.state.tempo = 100.0;
        app.save_to(song.clone());
        let over: Vec<String> = names(&dir).into_iter().filter(|n| n.starts_with("song (overwritten on ")).collect();
        assert_eq!(over.len(), 1, "{:?}", names(&dir));
        assert_eq!(app.state.path.as_deref(), Some(song.as_path()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// File ▸ Backup: only Location is left — no Autosave choice, no Maximum box (nothing is backed up on its own).
    #[test]
    fn the_file_page() {
        let Ok(mut c) = os_ui::Canvas::new(1920, 1080, 1.0) else { return };
        let mut app = App::new(None);
        app.open_settings(settings::FILE);
        app.paint(&mut c, None);
        assert!(app.hits.iter().any(|h| matches!(&h.action, Action::Settings(SAct::Combo(l, ..)) if *l == prefs::BACKUP_LOCATION.label)), "Location");
        assert!(!app.hits.iter().any(|h| matches!(&h.action, Action::Settings(SAct::Combo(l, ..)) if *l == "Autosave")), "no Autosave choice");
        assert!(!app.hits.iter().any(|h| matches!(&h.action, Action::Settings(SAct::Number(l)) if *l == "Maximum")), "no Maximum box");
        // The Backup group shows the Location row alone.
        let backup = settings::page(settings::FILE, &app.state).into_iter().find(|g| g.title == "Backup").expect("the Backup group");
        assert_eq!(backup.rows.len(), 1);
        assert!(matches!(&backup.rows[0], settings::Row::Combo(_, _, l) if *l == "Location"));
    }
}
