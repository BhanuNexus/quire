// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::Mutex;
use std::time::SystemTime;

use quire_agent::AgentStore;
use quire_app::vault::{NotePath, Vault};
use unicode_normalization::UnicodeNormalization;

pub const VAULT_TOML: &str = ".quire/shared/vault.toml";

pub fn normalize_hidden(list: &[String]) -> Vec<String> {
    let mut out: Vec<String> = list
        .iter()
        .filter_map(|f| {
            let t: String = f.trim().trim_start_matches("./").trim_matches('/').nfc().collect::<String>().to_lowercase();
            quire_base::path::Rule::HideEntry.accepts(&t).then(|| format!("{t}/"))
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

pub fn hidden_in_vault(vault: &Vault) -> Vec<String> {
    let Ok(text) = vault.storage().read(&NotePath::new(VAULT_TOML)) else { return Vec::new() };
    let Ok(t) = text.parse::<toml::Table>() else { return Vec::new() };
    let list: Vec<String> = t
        .get("web")
        .and_then(|w| w.get("hide"))
        .and_then(toml::Value::as_array)
        .map_or_default(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect());
    normalize_hidden(&list)
}

const LOCKED_FOLDERS_REREAD_AFTER: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    Invalid,
    Hidden,
    Outside,
}

pub struct Guard {
    vault: Vault,
    store: AgentStore,
    flags: Vec<String>,
    cached: Mutex<(Option<SystemTime>, Vec<String>)>,
    locked: Mutex<Option<(std::time::Instant, Vec<String>)>>,
}

impl Guard {
    pub fn new(vault: Vault, store: AgentStore, hide: &[String]) -> Self {
        Self { vault, store, flags: normalize_hidden(hide), cached: Mutex::new((None, Vec::new())), locked: Mutex::new(None) }
    }

    pub fn hidden(&self) -> Vec<String> {
        let stamp = self.vault.storage().modified(&NotePath::new(VAULT_TOML)).ok();
        let mut c = self.cached.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if c.0 != stamp || stamp.is_none() {
            *c = (stamp, hidden_in_vault(&self.vault));
        }
        let mut all = self.flags.clone();
        all.extend(c.1.iter().cloned());
        drop(c);
        let mut l = self.locked.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if l.as_ref().is_none_or(|(at, _)| at.elapsed() > LOCKED_FOLDERS_REREAD_AFTER) {
            let folders: Vec<String> = self.vault.locked_folders().into_iter().map(|f| f.folder.path).collect();
            *l = Some((std::time::Instant::now(), normalize_hidden(&folders)));
        }
        all.extend(l.as_ref().map_or_default(|(_, v)| v.clone()));
        all
    }

    fn web_hidden(hidden: &[String], p: &str) -> bool {
        let lower: String = p.nfc().collect::<String>().to_lowercase();
        hidden.iter().any(|h| lower.starts_with(h.as_str()) || format!("{lower}/") == *h)
    }

    pub fn listed(hidden: &[String], p: &NotePath) -> bool {
        quire_agent::canonical_path(p)
            .is_ok_and(|c| !hidden_segment(c.as_str()) && !Self::web_hidden(hidden, c.as_str()) && !locked_name(c.as_str()))
    }

    pub fn check(&self, raw: &str) -> Result<NotePath, Refused> {
        let p = quire_agent::canonical_path(&NotePath::new(raw)).map_err(|_| Refused::Invalid)?;
        let hidden = self.hidden();
        if hidden_segment(p.as_str()) || Self::web_hidden(&hidden, p.as_str()) || locked_name(p.as_str()) {
            return Err(Refused::Hidden);
        }
        let r = self.store.resolve(&p).map_err(|_| Refused::Outside)?;
        if hidden_segment(r.real.as_str())
            || Self::web_hidden(&hidden, r.real.as_str())
            || locked_name(r.real.as_str())
            || self.vault.locked_folder(&r.real).is_some()
        {
            return Err(Refused::Outside);
        }
        Ok(r.path)
    }

    pub fn check_folder(&self, raw: &str) -> Result<String, Refused> {
        let t = raw.trim_matches('/');
        if t.is_empty() {
            return Ok(String::new());
        }
        let file_inside = self.check(&format!("{t}/x"))?;
        Ok(file_inside.as_str().trim_end_matches("/x").to_string())
    }

    pub fn vault(&self) -> &Vault {
        &self.vault
    }
}

fn locked_name(p: &str) -> bool {
    quire_app::vault::lock::is_encrypted_name(p) || quire_app::vault::lock::is_key_file(p)
}

pub fn hidden_segment(p: &str) -> bool {
    p.split('/').any(|s| s.starts_with('.') || s == "node_modules")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_folders_normalize() {
        let v = normalize_hidden(&["Journal".into(), "./Private/Health/".into(), "../x".into(), String::new(), "journal/".into()]);
        assert_eq!(v, ["journal/", "private/health/"]);
        assert!(Guard::web_hidden(&v, "JOURNAL/2026.md"));
        assert!(Guard::web_hidden(&v, "Journal"));
        assert!(!Guard::web_hidden(&v, "Journalism/a.md"));
        assert!(hidden_segment(".quire/x") && hidden_segment("a/.git/b") && !hidden_segment("a/b.md"));
    }
}
