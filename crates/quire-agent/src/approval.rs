// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use quire_vault::ContentHash;
use serde::{Deserialize, Serialize};

pub const STATE_FILE: &str = "state.toml";
pub const STATE_FORMAT: u32 = 1;
pub const APPROVED_POLICY_FILE: &str = "approved-policy.toml";
pub const APPROVED_INSTRUCTIONS_FILE: &str = "approved-instructions.md";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceState {
    pub format: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved_policy: Option<ContentHash>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved_instructions: Option<ContentHash>,
    pub read_log: bool,
    pub snoozed: BTreeMap<String, i64>,
    #[serde(skip_serializing_if = "is_zero")]
    pub digest_seen: i64,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl Default for DeviceState {
    fn default() -> Self {
        Self {
            format: STATE_FORMAT,
            approved_policy: None,
            approved_instructions: None,
            read_log: true,
            snoozed: BTreeMap::new(),
            digest_seen: 0,
            other: toml::Table::new(),
        }
    }
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde's skip_serializing_if passes a reference")]
const fn is_zero(v: &i64) -> bool {
    *v == 0
}

const FNV_1A_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_1A_PRIME: u64 = 0x0100_0000_01b3;

pub fn vault_key(root: &Path) -> String {
    let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut h = FNV_1A_OFFSET_BASIS;
    for b in canonical.to_string_lossy().to_lowercase().bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_1A_PRIME);
    }
    format!("{h:016x}")
}

pub fn default_state_dir(root: &Path) -> Option<PathBuf> {
    let dirs = directories::ProjectDirs::from("dev", "Quire", "Quire")?;
    Some(dirs.config_dir().join("vaults").join(vault_key(root)))
}

#[derive(Debug, Clone)]
pub struct StateDir {
    dir: PathBuf,
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    quire_base::fs::write_atomic(path, bytes, quire_base::fs::Options::STATE)
}

impl StateDir {
    pub const fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }

    pub fn stamp(&self) -> Option<std::time::SystemTime> {
        std::fs::metadata(self.dir.join(STATE_FILE)).and_then(|m| m.modified()).ok()
    }

    pub fn load(&self) -> DeviceState {
        std::fs::read_to_string(self.dir.join(STATE_FILE)).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self, st: &DeviceState) -> Result<(), String> {
        let on_disk = self.load();
        if on_disk.format > STATE_FORMAT {
            return Err("this vault's device state was made by a newer Quire".into());
        }
        let text = toml::to_string(st).map_err(|e| e.to_string())?;
        write_atomic(&self.dir.join(STATE_FILE), text.as_bytes()).map_err(|e| e.to_string())
    }

    pub fn update(&self, f: impl FnOnce(&mut DeviceState)) -> Result<DeviceState, String> {
        let mut st = self.load();
        f(&mut st);
        self.save(&st)?;
        Ok(st)
    }

    pub fn read_copy(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.join(name)).ok()
    }

    pub fn write_copy(&self, name: &str, text: &str) -> Result<(), String> {
        write_atomic(&self.dir.join(name), text.as_bytes()).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_round_trips_and_keeps_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let sd = StateDir::new(dir.path().join("vaults/abc"));
        assert_eq!(sd.load(), DeviceState::default());
        sd.update(|s| {
            s.approved_policy = Some(ContentHash::of("p"));
            s.snoozed.insert("abcd".into(), 5);
        })
        .unwrap();
        let text = std::fs::read_to_string(sd.path().join(STATE_FILE)).unwrap();
        assert!(text.contains("approved_policy = \"sha256:"), "{text}");
        std::fs::write(sd.path().join(STATE_FILE), format!("future = 1\n{text}")).unwrap();
        sd.update(|s| s.read_log = false).unwrap();
        let back = sd.load();
        assert!(!back.read_log && back.other.contains_key("future"));
        assert_eq!(back.snoozed["abcd"], 5);
        std::fs::write(sd.path().join(STATE_FILE), "format = 2\nread_log = false\n").unwrap();
        assert!(!sd.load().read_log);
        std::fs::write(sd.path().join(STATE_FILE), "format = 2\nlog_reads = false\n").unwrap();
        assert!(sd.load().read_log, "older versions wrote their default, which nobody chose");
        assert!(sd.save(&DeviceState::default()).is_err());
        assert_eq!(vault_key(Path::new("/x/Notes")).len(), 16);
        assert_eq!(vault_key(Path::new("/x/Notes")), vault_key(Path::new("/x/notes")));
    }
}
