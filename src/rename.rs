//! The app was called RustTube until December 2026. Its folders carried that
//! name, and this moves them to the new one the first time Unlisted starts,
//! before anything reads them: the library and settings, the YouTube session,
//! and the database file inside the library folder.
//!
//! A folder is moved only while the new one does not exist, so this runs once
//! and never mixes two libraries. It is only ever a rename: the folders sit
//! side by side, so a rename that fails means a file in the old one is held
//! open, most likely by RustTube itself, and a copy of a library in use could
//! miss what its write-ahead log still held. Startup then stops, with nothing
//! created under the new name, and the next start tries again.

use std::path::{Path, PathBuf};

/// The library folder's old and new places on this platform.
fn data_folders() -> Option<(PathBuf, PathBuf)> {
    if cfg!(target_os = "windows") {
        let base = PathBuf::from(std::env::var_os("APPDATA")?);
        Some((base.join("RustTube"), base.join("Unlisted")))
    } else {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        if cfg!(target_os = "macos") {
            let base = home.join("Library/Application Support");
            Some((base.join("RustTube"), base.join("Unlisted")))
        } else {
            let base = home.join(".local/share");
            Some((base.join("rusttube"), base.join("unlisted")))
        }
    }
}

/// The folder of the YouTube session (Windows only), old and new.
fn session_folders() -> Option<(PathBuf, PathBuf)> {
    if !cfg!(target_os = "windows") {
        return None;
    }
    let base = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    Some((base.join("RustTube"), base.join("Unlisted")))
}

/// Moves what RustTube left behind. Called first in `main`, which must not
/// open the library when this fails: an empty library under the new name would
/// stop the old one from ever moving.
pub fn move_old_folders() -> Result<(), String> {
    for (old, new) in [data_folders(), session_folders()].into_iter().flatten() {
        if move_folder(&old, &new).map_err(|err| cannot_move(&old, &err))? {
            eprintln!("[unlisted] moved {} to {}", old.display(), new.display());
        }
    }
    if let Some((_, new)) = data_folders() {
        rename_database(&new).map_err(|err| cannot_move(&new.join("rusttube.db"), &err.to_string()))?;
    }
    Ok(())
}

fn cannot_move(path: &Path, err: &str) -> String {
    format!(
        "Unlisted could not move your RustTube library from {} ({err}).\n\n\
         Close RustTube if it is still running, then start Unlisted again. \
         Nothing was changed.",
        path.display()
    )
}

/// Moves `old` to `new` when `new` does not exist yet. Whether anything moved.
fn move_folder(old: &Path, new: &Path) -> Result<bool, String> {
    if new.exists() || !old.is_dir() {
        return Ok(false);
    }
    if let Some(parent) = new.parent() {
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    std::fs::rename(old, new).map_err(|err| err.to_string())?;
    Ok(true)
}

/// `rusttube.db` and its journal files become `unlisted.db` and theirs, when
/// there is no `unlisted.db` yet.
fn rename_database(folder: &Path) -> std::io::Result<()> {
    if folder.join("unlisted.db").exists() || !folder.join("rusttube.db").exists() {
        return Ok(());
    }
    // The journals first: a database that moved without its write-ahead log
    // would lose what the log held.
    for suffix in ["-wal", "-shm", "-journal", ""] {
        let old = folder.join(format!("rusttube.db{suffix}"));
        if old.exists() {
            std::fs::rename(&old, folder.join(format!("unlisted.db{suffix}")))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("unlisted-rename-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("a temp folder");
        root
    }

    #[test]
    fn the_old_folder_moves_with_everything_in_it() {
        let root = temp("move");
        let (old, new) = (root.join("RustTube"), root.join("Unlisted"));
        std::fs::create_dir_all(old.join("skins/mine")).unwrap();
        std::fs::write(old.join("rusttube.db"), b"library").unwrap();
        std::fs::write(old.join("skins/mine/skin.json"), b"{}").unwrap();

        assert_eq!(move_folder(&old, &new), Ok(true));
        assert_eq!(std::fs::read(new.join("rusttube.db")).unwrap(), b"library");
        assert!(new.join("skins/mine/skin.json").is_file());
        assert!(!old.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_new_folder_that_exists_is_never_touched() {
        let root = temp("both");
        let (old, new) = (root.join("RustTube"), root.join("Unlisted"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(old.join("rusttube.db"), b"old").unwrap();
        std::fs::write(new.join("unlisted.db"), b"new").unwrap();

        assert_eq!(move_folder(&old, &new), Ok(false));
        assert_eq!(std::fs::read(new.join("unlisted.db")).unwrap(), b"new");
        assert!(old.join("rusttube.db").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn nothing_to_move_is_not_an_error() {
        let root = temp("none");
        assert_eq!(move_folder(&root.join("RustTube"), &root.join("Unlisted")), Ok(false));
        assert!(!root.join("Unlisted").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_database_takes_its_journals_along() {
        let root = temp("db");
        for suffix in ["", "-wal", "-shm"] {
            std::fs::write(root.join(format!("rusttube.db{suffix}")), suffix).unwrap();
        }
        rename_database(&root).unwrap();
        for suffix in ["", "-wal", "-shm"] {
            assert_eq!(std::fs::read_to_string(root.join(format!("unlisted.db{suffix}"))).unwrap(), suffix);
            assert!(!root.join(format!("rusttube.db{suffix}")).exists());
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_database_under_the_new_name_wins() {
        let root = temp("db-both");
        std::fs::write(root.join("rusttube.db"), b"old").unwrap();
        std::fs::write(root.join("unlisted.db"), b"new").unwrap();
        rename_database(&root).unwrap();
        assert_eq!(std::fs::read(root.join("unlisted.db")).unwrap(), b"new");
        assert!(root.join("rusttube.db").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
