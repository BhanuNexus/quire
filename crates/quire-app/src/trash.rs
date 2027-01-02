// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::{Duration, Instant};

use quire_vault::{EmptiedTrash, TrashContents};

use crate::agent_state::Bg;
use crate::workspace::{NoticeLevel, Workspace};

const LOOK_FOR_RESULT_EVERY: Duration = Duration::from_millis(100);

#[derive(Default)]
pub struct TrashState {
    deleting: Bg<Result<EmptiedTrash, String>>,
}

impl Workspace {
    pub fn look_in_trash(&self, into: &mut Bg<Result<TrashContents, String>>) {
        let Some(vault) = self.vault.clone() else { return };
        into.start(move || vault.look_in_trash().map_err(|e| e.to_string()));
    }

    pub fn empty_trash_in_background(&mut self, seen: TrashContents) {
        let Some(vault) = self.vault.clone() else { return };
        if self.features.trash.deleting.busy() {
            self.notify(NoticeLevel::Info, "Quire is still emptying the trash");
            return;
        }
        self.features.trash.deleting.start(move || vault.delete_from_trash(&seen).map_err(|e| e.to_string()));
    }

    fn tell_trash_was_emptied(&mut self, done: Result<EmptiedTrash, String>) {
        match done {
            Ok(EmptiedTrash { deleted, first_failure: None, .. }) => {
                self.notify(NoticeLevel::Info, format!("Deleted {} from the trash", files(deleted)));
            }
            Ok(EmptiedTrash { deleted, kept, first_failure: Some(e) }) => self.notify(
                NoticeLevel::Warn,
                format!("Deleted {} from the trash, but {} couldn't be deleted: {e}", files(deleted), files(kept)),
            ),
            Err(e) => self.notify(NoticeLevel::Error, format!("Couldn't empty the trash: {e}")),
        }
    }
}

pub(crate) fn tick(ws: &mut Workspace) -> bool {
    let Some(done) = ws.features.trash.deleting.poll() else { return false };
    ws.tell_trash_was_emptied(done);
    true
}

pub(crate) fn next_deadline(ws: &Workspace) -> Option<Instant> {
    ws.features.trash.deleting.busy().then(|| Instant::now() + LOOK_FOR_RESULT_EVERY)
}

pub fn files(count: usize) -> String {
    if count == 1 { "1 file".into() } else { format!("{count} files") }
}

#[cfg(test)]
mod tests {
    use quire_vault::{NotePath, Vault};

    use super::*;

    #[test]
    fn the_person_is_told_when_the_trash_is_empty_though_no_dialog_waits_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::open_local(dir.path()).unwrap();
        let note = NotePath::new("A.md");
        vault.write(&note, "a").unwrap();
        vault.trash(&note).unwrap();
        let seen = vault.look_in_trash().unwrap();
        let mut ws = Workspace::new(crate::Settings::default());
        ws.attach_vault(vault.clone());
        ws.empty_trash_in_background(seen);
        let give_up_at = Instant::now() + Duration::from_secs(20);
        while !tick(&mut ws) {
            assert!(next_deadline(&ws).is_some() && Instant::now() < give_up_at);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(vault.look_in_trash().unwrap().is_empty());
        assert!(ws.notices.iter().any(|n| n.text == "Deleted 1 file from the trash"));
    }
}
