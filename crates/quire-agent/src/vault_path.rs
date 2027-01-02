// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_vault::{NotePath, Vault};
use unicode_normalization::UnicodeNormalization;

use crate::change::WriteError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub path: NotePath,
    pub real: NotePath,
}

pub fn canonical_path(p: &NotePath) -> Result<NotePath, WriteError> {
    let s: String = p.as_str().nfc().collect();
    match quire_base::path::Rule::NoteFile.check(&s) {
        Ok(()) => Ok(NotePath::new(s)),
        Err(why) => Err(WriteError::InvalidPath { reason: format!("{s}: {why}") }),
    }
}

pub fn resolve_in(vault: &Vault, path: &NotePath) -> Result<Resolved, WriteError> {
    match vault.storage().absolute(&NotePath::new("")) {
        Some(root) => resolve_at(&root, path),
        None => canonical_path(path).map(|path| Resolved { real: path.clone(), path }),
    }
}

pub fn resolve_at(root: &std::path::Path, path: &NotePath) -> Result<Resolved, WriteError> {
    let path = canonical_path(path)?;
    let abs = root.join(path.as_str());
    let outside = |why: &str| WriteError::InvalidPath { reason: format!("{path}: {why}") };
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut probe = abs.as_path();
    let mut not_there_yet: Vec<String> = Vec::new();
    let deepest_existing = loop {
        match probe.canonicalize() {
            Ok(c) => break c,
            Err(_) if probe.symlink_metadata().is_ok() => return Err(outside("is a link that leads nowhere")),
            Err(_) => {
                let name = probe.file_name().and_then(|n| n.to_str()).ok_or_else(|| outside("leads outside the vault"))?;
                not_there_yet.push(name.to_string());
                probe = probe.parent().ok_or_else(|| outside("leads outside the vault"))?;
            }
        }
    };
    #[expect(clippy::map_err_ignore, reason = "not under the root is the only way it fails")]
    let rel = deepest_existing.strip_prefix(&root).map_err(|_| outside("leads outside the vault"))?;
    let mut segs: Vec<String> = Vec::new();
    for c in rel.components() {
        segs.push(c.as_os_str().to_str().ok_or_else(|| outside("leads to a file name Quire can't read"))?.to_string());
    }
    segs.extend(not_there_yet.into_iter().rev());
    #[expect(
        clippy::map_err_ignore,
        reason = "the error names the path given: that one passed the check, so only a link can lead into a hidden folder"
    )]
    let real = canonical_path(&NotePath::new(segs.join("/"))).map_err(|_| outside("leads into a hidden folder"))?;
    Ok(Resolved { path, real })
}

pub fn vault_file(vault: &Vault, path: &NotePath) -> Result<Resolved, WriteError> {
    not_hidden(resolve_in(vault, path)?)
}

pub fn vault_file_at(root: &std::path::Path, path: &NotePath) -> Result<Resolved, WriteError> {
    not_hidden(resolve_at(root, path)?)
}

fn not_hidden(r: Resolved) -> Result<Resolved, WriteError> {
    let hidden = |p: &NotePath| p.as_str().split('/').any(|s| s.starts_with('.') || s == "node_modules");
    if hidden(&r.path) || hidden(&r.real) {
        return Err(WriteError::InvalidPath { reason: format!("{}: is inside a hidden folder", r.path) });
    }
    Ok(r)
}
