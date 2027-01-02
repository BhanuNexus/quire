// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::{Path, PathBuf};

use crate::storage::TRASH;
use crate::{NotePath, Result, Vault, VaultError, io_err};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrashContents {
    files: Vec<PathBuf>,
    folders_outermost_first: Vec<PathBuf>,
    bytes: u64,
}

impl TrashContents {
    pub const fn files(&self) -> usize {
        self.files.len()
    }

    pub const fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.folders_outermost_first.is_empty()
    }
}

#[derive(Debug, Default)]
pub struct EmptiedTrash {
    pub deleted: usize,
    pub kept: usize,
    pub first_failure: Option<VaultError>,
}

impl Vault {
    pub fn look_in_trash(&self) -> Result<TrashContents> {
        let Some(trash) = self.trash_folder()? else { return Ok(TrashContents::default()) };
        let mut found = TrashContents::default();
        let mut to_look_in = vec![trash];
        while let Some(folder) = to_look_in.pop() {
            let about = || io_err(folder.display().to_string());
            for entry in std::fs::read_dir(&folder).map_err(about())? {
                let entry = entry.map_err(about())?;
                let about_entry = io_err(entry.path().display().to_string());
                let itself_not_what_it_links_to = entry.metadata().map_err(about_entry)?;
                if itself_not_what_it_links_to.is_dir() {
                    found.folders_outermost_first.push(entry.path());
                    to_look_in.push(entry.path());
                } else {
                    found.bytes += itself_not_what_it_links_to.len();
                    found.files.push(entry.path());
                }
            }
        }
        Ok(found)
    }

    pub fn delete_from_trash(&self, seen: &TrashContents) -> Result<EmptiedTrash> {
        let Some(trash) = self.trash_folder()? else { return Ok(EmptiedTrash::default()) };
        let mut result = EmptiedTrash::default();
        for file in &seen.files {
            match is_still_inside(&trash, file).and_then(|()| std::fs::remove_file(file)) {
                Ok(()) => result.deleted += 1,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    result.kept += 1;
                    result.first_failure.get_or_insert_with(|| io_err(file.display().to_string())(e));
                }
            }
        }
        for folder in seen.folders_outermost_first.iter().rev() {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "a folder that got something new, or became a link, since it was listed stays"
            )]
            let _ = is_still_inside(&trash, folder).and_then(|()| std::fs::remove_dir(folder));
        }
        Ok(result)
    }

    fn trash_folder(&self) -> Result<Option<PathBuf>> {
        let Some(folder) = self.storage().absolute(&NotePath::new(TRASH)) else { return Ok(None) };
        match std::fs::symlink_metadata(&folder) {
            Ok(found) if found.is_dir() => Ok(Some(folder)),
            Ok(_) => Err(not_a_folder_of_this_vault(&folder)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_err(folder.display().to_string())(e)),
        }
    }
}

fn is_still_inside(trash: &Path, path: &Path) -> std::io::Result<()> {
    for folder in path.ancestors().skip(1).take_while(|folder| *folder != trash) {
        let is_a_real_folder_in_the_trash = folder.starts_with(trash) && std::fs::symlink_metadata(folder)?.is_dir();
        if !is_a_real_folder_in_the_trash {
            return Err(std::io::Error::other(format!("{} is no longer a folder in the trash", folder.display())));
        }
    }
    Ok(())
}

fn not_a_folder_of_this_vault(trash: &Path) -> VaultError {
    io_err(trash.display().to_string())(std::io::Error::other(
        "it is a link or a file, not a folder of this vault, so Quire leaves it alone",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault_with_trash() -> (tempfile::TempDir, Vault) {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::open_local(dir.path()).unwrap();
        for note in ["A.md", "B.md", "Kept.md"] {
            vault.write(&note.into(), "12345").unwrap();
        }
        for note in ["A.md", "B.md"] {
            vault.trash(&note.into()).unwrap();
        }
        let moved_there_by_another_app = dir.path().join(".trash/Old/Deep");
        std::fs::create_dir_all(&moved_there_by_another_app).unwrap();
        std::fs::write(moved_there_by_another_app.join("C.pdf"), "1234567890").unwrap();
        (dir, vault)
    }

    #[test]
    fn emptying_deletes_everything_in_the_trash_and_nothing_else() {
        let (dir, vault) = vault_with_trash();
        let seen = vault.look_in_trash().unwrap();
        assert_eq!((seen.files(), seen.bytes()), (3, 20));
        let done = vault.delete_from_trash(&seen).unwrap();
        assert_eq!((done.deleted, done.kept), (3, 0));
        assert!(vault.look_in_trash().unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(dir.path().join("Kept.md")).unwrap(), "12345");
    }

    #[test]
    fn a_note_trashed_after_the_person_saw_the_size_stays() {
        let (_dir, vault) = vault_with_trash();
        let seen = vault.look_in_trash().unwrap();
        vault.trash(&"Kept.md".into()).unwrap();
        vault.delete_from_trash(&seen).unwrap();
        assert_eq!(vault.look_in_trash().unwrap().files(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn what_a_link_in_the_trash_points_to_is_never_touched() {
        let (dir, vault) = vault_with_trash();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("Theirs.md"), "x").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join(".trash/Linked")).unwrap();
        vault.delete_from_trash(&vault.look_in_trash().unwrap()).unwrap();
        assert!(!dir.path().join(".trash/Linked").is_symlink() && outside.path().join("Theirs.md").exists());

        std::fs::remove_dir(dir.path().join(".trash")).unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join(".trash")).unwrap();
        assert!(vault.look_in_trash().is_err(), "a trash that is a link is left alone");
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_became_a_link_since_it_was_listed_is_not_followed() {
        let (dir, vault) = vault_with_trash();
        let seen = vault.look_in_trash().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let old = dir.path().join(".trash/Old");
        std::fs::rename(&old, outside.path().join("Old")).unwrap();
        std::fs::create_dir_all(outside.path().join("Old/Empty")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("Old"), &old).unwrap();
        let done = vault.delete_from_trash(&seen).unwrap();
        assert_eq!((done.deleted, done.kept), (2, 1));
        assert!(done.first_failure.unwrap().to_string().contains("no longer a folder in the trash"));
        assert!(outside.path().join("Old/Deep/C.pdf").exists());
    }

    #[test]
    fn a_vault_without_a_trash_has_an_empty_one() {
        let dir = tempfile::tempdir().unwrap();
        for vault in [Vault::open_local(dir.path()).unwrap(), Vault::in_memory(&[])] {
            assert!(vault.look_in_trash().unwrap().is_empty());
        }
    }
}
