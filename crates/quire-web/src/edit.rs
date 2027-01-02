// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_agent::{Actor, Op, Provenance, Via};
use quire_app::vault::{ContentHash, NotePath, Vault, VaultError};

use crate::Web;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Saved {
    Written,
    Unchanged,
    Conflict { current: String, merged: Option<String> },
}

fn actor(web: &Web) -> Actor {
    let mut a = Actor::human(&web.cfg.device.id);
    a.via = Via::Web;
    a.other.insert("device_name".into(), web.cfg.device.name.clone().into());
    a
}

fn write(web: &Web, path: &NotePath, before: Option<&str>, text: &str, op: Op) -> Result<bool, String> {
    let vault = web.guard.vault();
    let now = web.now();
    if !vault.write_if(path, before, text).map_err(|e| e.to_string())? {
        return Ok(false);
    }
    if let Some(replaced) = before {
        let just_before = now - 1;
        let _ = vault.snapshot(path, replaced, just_before, true);
    }
    let prov = Provenance::new(actor(web), op, text, now);
    vault.snapshot_with(path, text, now, true, Some(&prov.to_json())).map_err(|e| e.to_string())?;
    Ok(true)
}

const ATTEMPTS: usize = 3;
const NAMES_TRIED: usize = 100;

fn read(vault: &Vault, path: &NotePath) -> Result<Option<String>, String> {
    match vault.read(path) {
        Ok(t) => Ok(Some(t)),
        Err(VaultError::NotFound(_)) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

pub(crate) fn save(web: &Web, path: &NotePath, base: &str, orig: &str, mine: &str) -> Result<Saved, String> {
    let _one_at_a_time = web.writing.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    for _ in 1..ATTEMPTS {
        if let Some(saved) = save_unless_changed_meanwhile(web, path, base, orig, mine)? {
            return Ok(saved);
        }
    }
    let current = read(web.guard.vault(), path)?.unwrap_or_default().replace("\r\n", "\n");
    Ok(Saved::Conflict { current, merged: None })
}

fn save_unless_changed_meanwhile(web: &Web, path: &NotePath, base: &str, orig: &str, mine: &str) -> Result<Option<Saved>, String> {
    let current = read(web.guard.vault(), path)?;
    let Some(current) = current else {
        let started_as_a_new_note = base.is_empty();
        if started_as_a_new_note {
            return Ok(write(web, path, None, mine, Op::Create)?.then_some(Saved::Written));
        }
        return Ok(Some(Saved::Conflict { current: String::new(), merged: None }));
    };
    let crlf = current.contains("\r\n");
    let now_lf = current.replace("\r\n", "\n");
    if now_lf == mine {
        return Ok(Some(Saved::Unchanged));
    }
    let orig_is_the_base = ContentHash::of(orig).as_str() == base;
    if orig_is_the_base && ContentHash::of(&now_lf).as_str() == base {
        let text = if crlf { mine.replace('\n', "\r\n") } else { mine.to_string() };
        return Ok(write(web, path, Some(&current), &text, Op::Write)?.then_some(Saved::Written));
    }
    let merged = orig_is_the_base
        .then(|| quire_app::text::merge::merge3(orig, &now_lf, mine))
        .filter(quire_app::text::merge::MergeResult::is_clean)
        .map(|m| m.text);
    Ok(Some(Saved::Conflict { current: now_lf, merged }))
}

pub(crate) fn save_copy(web: &Web, path: &NotePath, today: &str, text: &str) -> Result<NotePath, String> {
    let _one_at_a_time = web.writing.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let vault = web.guard.vault();
    let stem = path.stem().to_string();
    for _ in 0..NAMES_TRIED {
        let p = vault.unique_path(path.folder(), &format!("{stem} (copy from the web {today})")).map_err(|e| e.to_string())?;
        if write(web, &p, None, text, Op::Create)? {
            return Ok(p);
        }
    }
    Err("Couldn't find a free name for the copy.".into())
}

pub(crate) fn create(web: &Web, folder: &str, title: &str) -> Result<NotePath, String> {
    let _one_at_a_time = web.writing.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let vault = web.guard.vault();
    let title = title.trim();
    if title.is_empty() {
        return Err("Give the note a name.".into());
    }
    for _ in 0..NAMES_TRIED {
        let p = vault.unique_path(folder, title).map_err(|e| e.to_string())?;
        if write(web, &p, None, &format!("# {title}\n\n"), Op::Create)? {
            return Ok(p);
        }
    }
    Err("Couldn't find a free name for the note.".into())
}
