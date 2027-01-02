// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! The vaults this device has opened: `<config>/vaults.json`, newest first.
//!
//! What a `quire://` link or a browser clip may name. A folder that was never
//! opened as a vault here can't be reached through either.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const FORMAT: u32 = 1;
const MAX: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownVault {
    /// From the path: tells two vaults of the same name apart.
    pub id: String,
    pub name: String,
    pub path: PathBuf,
}

impl KnownVault {
    pub fn new(path: &Path) -> Self {
        let text = path.to_string_lossy();
        let name = path.file_name().map_or_else(|| text.clone().into_owned(), |n| n.to_string_lossy().into_owned());
        let mut id = quire_base::enc::sha256_hex(text.as_bytes());
        id.truncate(12);
        Self { id, name, path: path.to_path_buf() }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    format: u32,
    #[serde(default)]
    recent: Vec<PathBuf>,
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
}

/// The list's file in the config folder.
pub fn file() -> Option<PathBuf> {
    crate::settings::config_dir().map(|d| d.join("vaults.json"))
}

fn read(file: &Path) -> std::io::Result<File> {
    match std::fs::read(file) {
        Ok(b) => Ok(serde_json::from_slice(&b).unwrap_or_default()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(File::default()),
        Err(e) => Err(e),
    }
}

/// Put `root` first in the list. A file of a newer format is left alone.
pub fn remember(file: &Path, root: &Path) -> std::io::Result<()> {
    let mut list = read(file)?;
    if list.format > FORMAT || list.recent.first().is_some_and(|p| p == root) {
        return Ok(());
    }
    list.format = FORMAT;
    list.recent.retain(|p| p != root);
    list.recent.insert(0, root.to_path_buf());
    list.recent.truncate(MAX);
    let bytes = serde_json::to_vec_pretty(&list).map_err(std::io::Error::other)?;
    quire_base::fs::write_atomic(file, &bytes, quire_base::fs::Options::STATE)
}

/// The vaults that are still there, newest first. `last` (the settings'
/// last vault) stands in when the list is empty, as after an update.
pub fn list(file: &Path, last: Option<&Path>) -> Vec<KnownVault> {
    let mut paths = read(file).map_or_default(|f| f.recent);
    if let Some(last) = last.filter(|_| paths.is_empty()) {
        paths.push(last.to_path_buf());
    }
    paths.iter().filter(|p| p.is_dir()).map(|p| KnownVault::new(p)).collect()
}

/// The vault called `wanted` (an id or a name), the newest of that name.
pub fn find<'a>(vaults: &'a [KnownVault], wanted: &str) -> Option<&'a KnownVault> {
    vaults.iter().find(|v| v.id == wanted).or_else(|| vaults.iter().find(|v| v.name.eq_ignore_ascii_case(wanted)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_first_without_repeats_or_missing_folders() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("vaults.json");
        let [a, b] = ["Work", "Home"].map(|n| dir.path().join(n));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        assert_eq!(list(&file, Some(&a)).len(), 1, "the last vault stands in");
        for p in [&a, &b, &a, &dir.path().join("Gone"), &a] {
            remember(&file, p).unwrap();
        }
        let vaults = list(&file, None);
        assert_eq!(vaults.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["Work", "Home"]);
        assert_eq!(find(&vaults, "home").unwrap().path, b);
        assert_eq!(find(&vaults, &vaults[0].id).unwrap().path, a);
        assert_eq!(find(&vaults, "Gone"), None);
    }

    #[test]
    fn a_newer_file_is_left_alone_and_unknown_keys_stay() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("vaults.json");
        let newer = r#"{"format": 2, "recent": []}"#;
        std::fs::write(&file, newer).unwrap();
        remember(&file, dir.path()).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), newer);
        std::fs::write(&file, r#"{"format": 1, "recent": [], "pinned": ["x"]}"#).unwrap();
        remember(&file, dir.path()).unwrap();
        assert!(std::fs::read_to_string(&file).unwrap().contains("pinned"));
    }
}
