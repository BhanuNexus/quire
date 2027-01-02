// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const FORMAT: u32 = 1;
const MAX_REMEMBERED: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownVault {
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

#[derive(Debug, Serialize, Deserialize)]
struct RecentVaults {
    format: u32,
    recent: Vec<PathBuf>,
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct FormatOnly {
    format: u32,
}

enum Stored {
    Nothing,
    Readable(RecentVaults),
    NewerFormat,
    Damaged,
}

pub fn list_file() -> Option<PathBuf> {
    crate::settings::config_dir().map(|d| d.join("vaults.json"))
}

fn read(file: &Path) -> std::io::Result<Stored> {
    let bytes = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Stored::Nothing),
        Err(e) => return Err(e),
    };
    if serde_json::from_slice::<FormatOnly>(&bytes).is_ok_and(|stored| stored.format > FORMAT) {
        return Ok(Stored::NewerFormat);
    }
    Ok(serde_json::from_slice(&bytes).map_or(Stored::Damaged, Stored::Readable))
}

pub fn remember_as_newest(file: &Path, root: &Path) -> std::io::Result<()> {
    let mut vaults = match read(file)? {
        Stored::NewerFormat => return Ok(()),
        Stored::Readable(vaults) => vaults,
        Stored::Nothing | Stored::Damaged => RecentVaults { format: FORMAT, recent: Vec::new(), other: serde_json::Map::new() },
    };
    if vaults.recent.first().is_some_and(|newest| newest == root) {
        return Ok(());
    }
    vaults.recent.retain(|path| path != root);
    vaults.recent.insert(0, root.to_path_buf());
    vaults.recent.truncate(MAX_REMEMBERED);
    let bytes = serde_json::to_vec_pretty(&vaults)?;
    quire_base::fs::write_atomic(file, &bytes, quire_base::fs::Options::STATE)
}

pub fn still_present(file: &Path, if_none_remembered: Option<&Path>) -> Vec<KnownVault> {
    let mut paths = match read(file) {
        Ok(Stored::Readable(vaults)) => vaults.recent,
        Ok(Stored::Nothing | Stored::NewerFormat | Stored::Damaged) | Err(_) => Vec::new(),
    };
    if paths.is_empty() {
        paths.extend(if_none_remembered.map(Path::to_path_buf));
    }
    paths.iter().filter(|path| path.is_dir()).map(|path| KnownVault::new(path)).collect()
}

pub fn find_by_id_or_name<'a>(vaults: &'a [KnownVault], wanted: &str) -> Option<&'a KnownVault> {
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
        assert_eq!(still_present(&file, Some(&a)).len(), 1, "the last vault stands in");
        for p in [&a, &b, &a, &dir.path().join("Gone"), &a] {
            remember_as_newest(&file, p).unwrap();
        }
        let vaults = still_present(&file, None);
        assert_eq!(vaults.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["Work", "Home"]);
        assert_eq!(find_by_id_or_name(&vaults, "home").unwrap().path, b);
        assert_eq!(find_by_id_or_name(&vaults, &vaults[0].id).unwrap().path, a);
        assert_eq!(find_by_id_or_name(&vaults, "Gone"), None);
    }

    #[test]
    fn a_newer_file_is_left_alone_a_damaged_one_starts_over_and_unknown_keys_stay() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("vaults.json");
        let newer = r#"{"format": 2, "recent": [{"path": "/notes", "pinned": true}]}"#;
        std::fs::write(&file, newer).unwrap();
        remember_as_newest(&file, dir.path()).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), newer);
        let damaged = r#"{"format": 1, "recent": ["/no"#;
        std::fs::write(&file, damaged).unwrap();
        remember_as_newest(&file, dir.path()).unwrap();
        assert_eq!(still_present(&file, None).len(), 1);
        std::fs::write(&file, r#"{"format": 1, "recent": [], "pinned": ["x"]}"#).unwrap();
        remember_as_newest(&file, dir.path()).unwrap();
        assert!(std::fs::read_to_string(&file).unwrap().contains("pinned"));
    }
}
