// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use quire_app::vault::{ContentHash, NotePath, Vault};

pub const INLINE_LIMIT: usize = 8 * 1024;
pub const AWAITING: &str = "Vault instructions changed outside Quire on this device and await review.";

pub fn find(vault: &Vault) -> Option<(NotePath, String)> {
    let p = quire_agent::instructions::find(vault)?;
    let text = vault.read(&p).ok()?;
    Some((p, text))
}

pub use quire_agent::approval::vault_key;

pub fn state_dir(vault: &Vault) -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    let root = vault.storage().absolute(&NotePath::new(""))?;
    Some(quire_app::settings::config_dir()?.join("vaults").join(vault_key(&root)))
}

pub fn approved(state_dir: Option<&Path>, hash: &ContentHash) -> bool {
    approved_value(state_dir, "approved_instructions", hash)
}

pub fn approved_value(state_dir: Option<&Path>, key: &str, hash: &ContentHash) -> bool {
    let Some(dir) = state_dir else { return false };
    let Ok(text) = std::fs::read_to_string(dir.join("state.toml")) else { return false };
    let Ok(table) = text.parse::<toml::Table>() else { return false };
    table.get(key).and_then(toml::Value::as_str) == Some(hash.as_str())
}

pub fn for_agents(vault: &Vault, state_dir: Option<&Path>, limit: usize) -> Option<(NotePath, bool, String)> {
    let (path, text) = find(vault)?;
    let ok = approved(state_dir, &ContentHash::of(&text));
    if !ok {
        return Some((path, false, AWAITING.to_string()));
    }
    let mut cut = text.len().min(limit);
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let mut out = text[..cut].to_string();
    if cut < text.len() {
        write!(out, "\n… (cut; read the whole file as resource quire://vault/instructions or `view` {path})")
            .expect("a String takes any text");
    }
    Some((path, true, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instructions_need_approval_on_this_device() {
        let v = Vault::in_memory(&[("CLAUDE.md", "claude"), ("agents.MD", "be careful"), ("sub/AGENTS.md", "no")]);
        let (p, text) = find(&v).unwrap();
        assert_eq!((p.as_str(), text.as_str()), ("agents.MD", "be careful"));
        assert_eq!(for_agents(&v, None, 100).unwrap().2, AWAITING);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("state.toml"), format!("approved_instructions = \"{}\"\n", ContentHash::of("be careful"))).unwrap();
        assert_eq!(for_agents(&v, Some(dir.path()), 100).unwrap(), (p, true, "be careful".into()));
        assert!(for_agents(&v, Some(dir.path()), 4).unwrap().2.starts_with("be c\n… (cut"));
        assert!(find(&Vault::in_memory(&[("A.md", "x")])).is_none());
        assert_eq!(vault_key(Path::new("/no/such/Vault")), vault_key(Path::new("/no/such/vault")));
    }
}
