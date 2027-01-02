// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::PathBuf;
use std::time::Duration;

use quire_base::fs::sweep_leftovers;

use crate::storage::is_hidden;
use crate::{NotePath, Result, Vault, io_err};

const APP_FOLDER: &str = ".quire";
const LEFT_BY_A_CRASH_AFTER: Duration = Duration::from_hours(24);

#[derive(Debug)]
pub struct LeftoverSweep {
    folders_left: Vec<PathBuf>,
}

impl LeftoverSweep {
    pub fn of(vault: &Vault) -> Option<Self> {
        let app_folder = vault.storage().absolute(&NotePath::new(APP_FOLDER))?;
        let root = app_folder.parent()?.to_path_buf();
        Some(Self { folders_left: vec![app_folder, root] })
    }

    pub fn sweep_next_folder(&mut self) -> Option<Result<usize>> {
        let folder = self.folders_left.pop()?;
        Some(self.sweep(&folder))
    }

    fn sweep(&mut self, folder: &std::path::Path) -> Result<usize> {
        let about = || io_err(folder.display().to_string());
        let entries = match std::fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(about()(e)),
        };
        for entry in entries {
            let entry = entry.map_err(about())?;
            let is_folder_and_no_link = entry.file_type().is_ok_and(|t| t.is_dir());
            if is_folder_and_no_link && !is_hidden(&entry.file_name().to_string_lossy()) {
                self.folders_left.push(entry.path());
            }
        }
        Ok(sweep_leftovers(folder, LEFT_BY_A_CRASH_AFTER))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::SystemTime;

    use super::*;

    const LEFTOVER: &str = ".Note.md.0123456789abcdef.tmp";

    fn put(root: &Path, file: &str, age: Duration) -> PathBuf {
        let abs = root.join(file);
        std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
        std::fs::write(&abs, "half a note").unwrap();
        std::fs::File::options().write(true).open(&abs).unwrap().set_modified(SystemTime::now() - age).unwrap();
        abs
    }

    fn sweep_all(vault: &Vault) -> usize {
        let mut sweep = LeftoverSweep::of(vault).unwrap();
        std::iter::from_fn(|| sweep.sweep_next_folder()).map(|swept| swept.unwrap()).sum()
    }

    #[test]
    fn old_halves_of_writes_are_swept_from_every_folder_quire_writes_in() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = Vault::open_local(tmp.path()).unwrap();
        let two_days = Duration::from_hours(48);
        let swept = ["", "Work/Deep/", ".quire/history/0011223344556677/"].map(|f| put(tmp.path(), &format!("{f}{LEFTOVER}"), two_days));
        let kept = [
            put(tmp.path(), &format!("Work/Now{LEFTOVER}"), two_days),
            put(tmp.path(), &format!("Recent/{LEFTOVER}"), Duration::from_hours(23)),
            put(tmp.path(), &format!(".git/{LEFTOVER}"), two_days),
            put(tmp.path(), ".tmpAb12Cd", two_days),
            put(tmp.path(), ".tmpbackup", two_days),
            put(tmp.path(), ".draft.md.tmp", two_days),
            put(tmp.path(), "Work/Note.md", two_days),
        ];
        assert_eq!(sweep_all(&vault), swept.len());
        assert!(swept.iter().all(|f| !f.exists()));
        for f in kept {
            assert!(f.exists(), "{}", f.display());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_folder_is_not_swept() {
        let (tmp, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let vault = Vault::open_local(tmp.path()).unwrap();
        let theirs = put(outside.path(), LEFTOVER, Duration::from_hours(48));
        std::os::unix::fs::symlink(outside.path(), tmp.path().join("Linked")).unwrap();
        assert_eq!(sweep_all(&vault), 0);
        assert!(theirs.exists());
    }

    #[test]
    fn a_file_opened_on_its_own_has_no_folders_to_sweep() {
        let tmp = tempfile::tempdir().unwrap();
        let note = put(tmp.path(), "Note.md", Duration::ZERO);
        let (vault, _) = Vault::open_single_file(&note).unwrap();
        assert!(LeftoverSweep::of(&vault).is_none());
        assert!(LeftoverSweep::of(&Vault::in_memory(&[])).is_none());
    }
}
