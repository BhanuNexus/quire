// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::io::{Error, ErrorKind, Result};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::Deserialize;

pub const FOLDER: &str = ".quire/agent/conversations";
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
pub const KEEP_MS: i64 = 30 * DAY_MS;

static CHANGES: Mutex<()> = Mutex::new(());

#[derive(Deserialize)]
struct LastMessage {
    updated: i64,
}

pub const fn is_expired(updated_ms: i64, now_ms: i64) -> bool {
    now_ms.saturating_sub(updated_ms) > KEEP_MS
}

pub fn one_change_at_a_time() -> MutexGuard<'static, ()> {
    CHANGES.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn delete_expired(folder: &Path, now_ms: i64) -> Result<usize> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(about(folder, &e)),
    };
    let mut deleted = 0;
    let mut first_failure = None;
    for entry in entries {
        let file = entry.map_err(|e| about(folder, &e))?.path();
        if file.extension().is_none_or(|x| x != "json") {
            continue;
        }
        match delete_if_expired(&file, now_ms) {
            Ok(gone) => deleted += usize::from(gone),
            Err(e) => {
                first_failure.get_or_insert_with(|| about(&file, &e));
            }
        }
    }
    first_failure.map_or(Ok(deleted), Err)
}

fn delete_if_expired(file: &Path, now_ms: i64) -> Result<bool> {
    if !has_expired(file, now_ms)? {
        return Ok(false);
    }
    let _one = one_change_at_a_time();
    let still_expired = has_expired(file, now_ms)?;
    if still_expired {
        std::fs::remove_file(file)?;
    }
    Ok(still_expired)
}

fn has_expired(file: &Path, now_ms: i64) -> Result<bool> {
    match std::fs::read(file) {
        Ok(bytes) => Ok(serde_json::from_slice::<LastMessage>(&bytes).is_ok_and(|c| is_expired(c.updated, now_ms))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn about(path: &Path, e: &Error) -> Error {
    Error::new(e.kind(), format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_conversations_without_a_message_for_30_days_are_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let now = 1_793_000_000_000;
        let put = |name: &str, text: &str| std::fs::write(tmp.path().join(name), text).unwrap();
        put("old.json", &format!(r#"{{"updated":{}}}"#, now - KEEP_MS - 1));
        put("recent.json", &format!(r#"{{"updated":{}}}"#, now - KEEP_MS));
        put("unreadable.json", "{half");
        put("old.txt", &format!(r#"{{"updated":{}}}"#, now - KEEP_MS - 1));
        assert_eq!(delete_expired(tmp.path(), now).unwrap(), 1);
        let mut left: Vec<_> = std::fs::read_dir(tmp.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["old.txt", "recent.json", "unreadable.json"]);
        assert_eq!(delete_expired(&tmp.path().join("never-made"), now).unwrap(), 0);
    }

    #[test]
    fn one_conversation_that_cant_be_read_doesnt_keep_the_others() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("a.json")).unwrap();
        std::fs::write(tmp.path().join("b.json"), r#"{"updated":0}"#).unwrap();
        let e = delete_expired(tmp.path(), KEEP_MS + 1).unwrap_err();
        assert!(e.to_string().contains("a.json"), "{e}");
        assert!(!tmp.path().join("b.json").exists());
    }
}
