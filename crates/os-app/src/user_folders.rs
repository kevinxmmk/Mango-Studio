// Copyright (C) 2026 apikun
// SPDX-License-Identifier: GPL-3.0-or-later
// This file is part of Lemon Studio: https://github.com/ItsAlphaNeon/Lemon-Studio

//! The user's own folders as Browser folders: `Sounds` and `Projects` under the user folder,
//! listed in the Browser at startup so the samples and the .flp files dropped there show without
//! adding them by hand (File ▸ Browser extra search folders). The list's order is the user's:
//! they go after the Mango Kit and the Mango Pack.
//!
//! Listed once per user folder: a folder the user took out of the Browser stays out — until the
//! user folder itself moves (the private folder to Documents when the All-files-access grant comes
//! on), when the new folder's own are listed instead and the old one's go. The folders are made
//! when missing, so there is somewhere to drop files into.

use std::path::{Path, PathBuf};

use crate::prefs;

/// The folders, under the user folder, and the names the Browser shows them under.
const FOLDERS: [(&str, &str); 2] = [("Sounds", "Sounds"), ("Projects", "Projects")];
/// The user folder the folders were listed for.
const KEY: &str = "user_folders_root";

fn dir(root: &Path, folder: &str) -> PathBuf {
    root.join(folder)
}

/// Lists the user folder's `Sounds` and `Projects` in the Browser (making them first): once per
/// user folder — a folder the user took out stays out, and a user folder that moved lists its own
/// instead of the old one's (the old one's dead entries go with it).
pub fn offer(s: &mut crate::app::State, root: &Path) -> Result<(), String> {
    let root_text = root.to_string_lossy().into_owned();
    if prefs::text(KEY).as_deref() == Some(root_text.as_str()) {
        return Ok(());
    }
    // The user folder moved: the old one's folders go, so the Browser does not keep dead entries.
    if let Some(old) = prefs::text(KEY) {
        for (folder, _) in FOLDERS {
            let dir = dir(Path::new(&old), folder);
            s.browser_folders.retain(|f| f != &dir);
            s.browser_names.remove(&dir);
        }
    }
    for (folder, name) in FOLDERS {
        let dir = dir(root, folder);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        if !s.browser_folders.contains(&dir) {
            s.browser_folders.push(dir.clone());
        }
        s.browser_names.insert(dir, name.into());
    }
    crate::browser::save_folders(s);
    prefs::set_text(KEY, &root_text);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("os_user_folders_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// The user's folders are listed once: `Sounds` and `Projects` under the user folder, made
    /// when missing and in the Browser under their own names; a second call does nothing, and a
    /// folder the user took out stays out — until the user folder moves, when the new folder's own
    /// are listed and the old one's go.
    #[test]
    fn the_user_folders_are_listed_once_per_user_folder() {
        let root = temp("once");
        let kept = prefs::text(KEY);
        prefs::set_text(KEY, "");
        let mut app = crate::app::App::new(None);
        offer(&mut app.state, &root).unwrap();
        for name in ["Sounds", "Projects"] {
            let dir = root.join(name);
            assert!(dir.is_dir(), "{name} made");
            assert!(app.state.browser_folders.contains(&dir), "{name} listed");
            assert_eq!(app.state.browser_names.get(&dir).map(String::as_str), Some(name));
        }
        let listed = app.state.browser_folders.len();
        offer(&mut app.state, &root).unwrap();
        assert_eq!(app.state.browser_folders.len(), listed, "listed once");
        // Taken out: stays out while the user folder is the same.
        let sounds = root.join("Sounds");
        app.state.browser_folders.retain(|f| f != &sounds);
        app.state.browser_names.remove(&sounds);
        offer(&mut app.state, &root).unwrap();
        assert!(!app.state.browser_folders.contains(&sounds), "stays out");
        // The user folder moves: the new folder's own are listed, the old one's go.
        let root2 = temp("moved");
        offer(&mut app.state, &root2).unwrap();
        assert!(app.state.browser_folders.contains(&root2.join("Sounds")));
        assert!(app.state.browser_folders.contains(&root2.join("Projects")));
        assert!(!app.state.browser_folders.contains(&root.join("Projects")), "old one goes");
        prefs::set_text(KEY, kept.as_deref().unwrap_or(""));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&root2);
    }
}
