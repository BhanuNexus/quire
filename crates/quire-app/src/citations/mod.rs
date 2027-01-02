// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

mod library;
mod merge;
mod prefs;
mod read;
mod render;
#[cfg(test)]
mod tests;
mod write;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use crossbeam_channel::Receiver;
use quire_markdown::cite::{self, Formatter as _};
use quire_vault::{NotePath, Vault, VaultError, VaultPrefs};

pub use library::{Library, Name, Reference};
pub use merge::{ImportPlan, apply_import, bib_spans, plan_import};
pub use prefs::{CitationPrefs, DEFAULT_LIBRARY, Files, STYLES};
pub use read::{other_fields, parse_any, parse_bibtex, parse_csl_json};
#[cfg(feature = "typeset")]
pub use render::for_pdf;
pub use render::{render_source, render_with, render_with_vault};
pub use write::to_bibtex;

use crate::workspace::{NoticeLevel, WRITES_TRIED_AGAINST_OTHER_PROGRAMS, Workspace};

pub fn save_prefs(ws: &mut Workspace, f: impl FnOnce(&mut CitationPrefs)) -> Result<(), String> {
    let vault = ws.vault.clone().ok_or("No vault is open")?;
    let mut prefs = VaultPrefs::load(&vault);
    if prefs.is_newer() {
        return Err("The vault's settings were written by a newer Quire; they weren't changed.".into());
    }
    let mut c: CitationPrefs = prefs.section("citations");
    f(&mut c);
    prefs.set_section("citations", &c).map_err(|e| e.to_string())?;
    prefs.save(&vault).map_err(|e| e.to_string())?;
    ws.features.citations.prefs = c;
    reload(ws);
    Ok(())
}

type Loading = Receiver<Library>;

#[derive(Default)]
pub struct CitationsState {
    pub library: Arc<Library>,
    pub prefs: CitationPrefs,
    loading: Option<Loading>,
    watched: Option<SystemTime>,
    next_watch_check: Option<Instant>,
    pub import: Option<PendingImport>,
    needs_load: bool,
}

impl std::fmt::Debug for CitationsState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CitationsState").field("refs", &self.library.refs.len()).finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
pub struct PendingImport {
    pub from: String,
    pub target: NotePath,
    pub plan: ImportPlan,
}

const WATCH_EVERY: Duration = Duration::from_secs(5);

fn read_library(vault: &Vault, prefs: &CitationPrefs) -> Library {
    let files = prefs.library_files(vault);
    let mut refs = Vec::new();
    let mut problems = Vec::new();
    for f in &files {
        match vault.read(f).map_err(|e| e.to_string()).and_then(|t| parse_bibtex(&t)) {
            Ok(rs) => refs.extend(rs.into_iter().map(|mut r| {
                r.source = Some(f.clone());
                r
            })),
            Err(e) => problems.push(format!("{f}: {e}")),
        }
    }
    Library::new(refs, files, problems)
}

pub fn reload(ws: &mut Workspace) {
    let Some(vault) = ws.vault.clone() else { return };
    let prefs = CitationPrefs::load(&vault);
    ws.features.citations.prefs = prefs.clone();
    let (tx, rx) = crossbeam_channel::bounded(1);
    std::thread::Builder::new()
        .name("quire-citations".into())
        .spawn(move || {
            crate::dropped::unheard(tx.send(read_library(&vault, &prefs)));
        })
        .expect("the system starts a thread");
    ws.features.citations.loading = Some(rx);
}

pub(crate) fn vault_opened(ws: &mut Workspace) {
    ws.features.citations = CitationsState { needs_load: true, ..CitationsState::default() };
    ws.features.citations.next_watch_check = Some(Instant::now() + WATCH_EVERY);
}

pub(crate) fn file_changed(ws: &mut Workspace, path: &NotePath) {
    let st = &ws.features.citations;
    let ours = st.library.files.contains(path)
        || st.prefs.library_files_names().iter().any(|n| n == path.as_str())
        || (st.prefs.library.list().is_empty() && path.as_str() == DEFAULT_LIBRARY);
    if ours {
        reload(ws);
    }
}

pub(crate) fn tick(ws: &mut Workspace, now: Instant) -> bool {
    if std::mem::take(&mut ws.features.citations.needs_load) {
        reload(ws);
    }
    let loaded = ws.features.citations.loading.as_ref().and_then(|rx| rx.try_recv().ok());
    let mut changed = loaded.is_some();
    if let Some(lib) = loaded {
        ws.features.citations.loading = None;
        for p in &lib.problems {
            ws.notify(NoticeLevel::Warn, format!("Couldn't read the bibliography {p}"));
        }
        ws.features.citations.library = Arc::new(lib);
    }
    if ws.features.citations.next_watch_check.is_some_and(|t| now >= t) {
        ws.features.citations.next_watch_check = Some(now + WATCH_EVERY);
        changed |= check_watched(ws);
    }
    changed
}

pub(crate) fn next_deadline(ws: &Workspace) -> Option<Instant> {
    if ws.features.citations.prefs.watch.trim().is_empty() { None } else { ws.features.citations.next_watch_check }
}

fn check_watched(ws: &mut Workspace) -> bool {
    let Some(path) = ws.features.citations.prefs.watch_path() else { return false };
    let Ok(modified) = std::fs::metadata(&path).and_then(|m| m.modified()) else { return false };
    let last = ws.features.citations.watched;
    ws.features.citations.watched = Some(modified);
    let is_first_look_with_library = last.is_none() && !ws.features.citations.library.is_empty();
    if last == Some(modified) || is_first_look_with_library {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(&path) else { return false };
    let incoming = match parse_any(&text) {
        Ok(r) => r,
        Err(e) => {
            ws.notify(NoticeLevel::Warn, format!("Couldn't read the watched bibliography {}: {e}", path.display()));
            return true;
        }
    };
    let target = ws.features.citations.prefs.import_target();
    match import_now(ws, &target, &incoming, &other_fields(&text)) {
        Ok(plan) if !plan.is_empty() => {
            ws.notify(NoticeLevel::Info, format!("Bibliography updated from {}: {}", path.display(), plan.summary()));
        }
        Ok(_) => {}
        Err(e) => ws.notify(NoticeLevel::Warn, e),
    }
    true
}

pub(crate) fn import_now(
    ws: &mut Workspace,
    target: &NotePath,
    incoming: &[Reference],
    extras: &HashMap<String, Vec<(String, String)>>,
) -> Result<ImportPlan, String> {
    let vault = ws.vault.clone().ok_or("No vault is open")?;
    for _ in 0..WRITES_TRIED_AGAINST_OTHER_PROGRAMS {
        let on_disk = stored_library(&vault, target)?;
        let current = on_disk.as_deref().unwrap_or_default();
        let mut plan = plan_import(current, incoming.to_vec()).map_err(|e| unreadable_library(target, &e))?;
        plan.extras.clone_from(extras);
        if plan.is_empty() {
            return Ok(plan);
        }
        let text = apply_import(current, &plan);
        if vault.write_if(target, on_disk.as_deref(), &text).map_err(|e| format!("Couldn't write {target}: {e}"))? {
            reload(ws);
            return Ok(plan);
        }
    }
    Err(format!("Nothing was imported: another program keeps changing {target}. Try again in a moment."))
}

fn stored_library(vault: &Vault, target: &NotePath) -> Result<Option<String>, String> {
    match vault.read(target) {
        Ok(text) => Ok(Some(text)),
        Err(VaultError::NotFound(_)) => Ok(None),
        Err(e) => Err(format!("Nothing was imported: couldn't read {target}: {e}")),
    }
}

fn unreadable_library(target: &NotePath, why: &str) -> String {
    format!("Nothing was imported: Quire can't read the references already in {target} ({why}). Correct that file, then import again.")
}

pub fn prepare_import(ws: &mut Workspace, path: &std::path::Path) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("Couldn't read {}: {e}", path.display()))?;
    let incoming = parse_any(&text)?;
    if incoming.is_empty() {
        return Err(format!("{} has no references", path.display()));
    }
    let vault = ws.vault.clone().ok_or("No vault is open")?;
    let target = ws.features.citations.prefs.import_target();
    let current = stored_library(&vault, &target)?.unwrap_or_default();
    let mut plan = plan_import(&current, incoming).map_err(|e| unreadable_library(&target, &e))?;
    plan.extras = other_fields(&text);
    let from = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    ws.features.citations.import = Some(PendingImport { from, target, plan });
    Ok(())
}

pub fn confirm_import(ws: &mut Workspace) -> Result<String, String> {
    let p = ws.features.citations.import.take().ok_or("Nothing to import")?;
    let mut incoming = p.plan.added.clone();
    incoming.extend(p.plan.updated.iter().cloned());
    let mut done = import_now(ws, &p.target, &incoming, &p.plan.extras)?;
    done.unchanged += p.plan.unchanged;
    if ws.features.citations.prefs.library.list().is_empty() && p.target.as_str() != DEFAULT_LIBRARY {
        let t = p.target.as_str().to_string();
        save_prefs(ws, |c| c.library = Files::One(t))?;
    }
    Ok(format!("Imported into {}: {}", p.target, done.summary()))
}

pub fn vault_library(vault: &Vault) -> Library {
    read_library(vault, &CitationPrefs::load(vault))
}

pub fn at_caret(ws: &Workspace) -> Option<(cite::Citation, Option<Reference>)> {
    let doc = ws.active_doc()?;
    let byte = doc.buffer().char_to_byte(doc.selection().head);
    let text = doc.text();
    let start = text[..byte].rfind('\n').map_or(0, |i| i + 1);
    let end = text[byte..].find('\n').map_or(text.len(), |i| byte + i);
    let c = cite::at(&text[start..end], byte - start)?;
    let key = c.items.first().map(|i| i.key.clone())?;
    let r = ws.features.citations.library.get(&key).cloned();
    Some((c, r))
}

pub fn hover_text(ws: &Workspace, line: &str, byte: usize) -> Option<String> {
    let c = cite::at(line, byte)?;
    let lib = &ws.features.citations.library;
    let refs: Vec<String> =
        c.items.iter().filter(|i| lib.get(&i.key).is_some()).map(|i| lib.reference(&i.key).replace(['*', '\\'], "")).collect();
    (!refs.is_empty()).then(|| refs.join("\n"))
}

pub fn follow_at_caret(ws: &mut Workspace) -> bool {
    let Some((_, Some(r))) = at_caret(ws) else { return false };
    open_reference(ws, &r);
    true
}

pub fn open_reference(ws: &mut Workspace, r: &Reference) {
    if let Some(name) = r.pdf_name()
        && let Some(p) = ws.vault.as_ref().and_then(|v| v.resolve_file(&name))
    {
        ws.request_ui(crate::workspace::UiRequest::OpenFile(p));
        return;
    }
    let Some(src) = r.source.clone() else { return };
    if ws.open_note(&src).is_some()
        && let Some(doc) = ws.active_doc_mut()
    {
        let text = doc.text();
        if let Some((_, range)) = bib_spans(&text).into_iter().find(|(k, _)| *k == r.key) {
            let c = doc.byte_to_char(range.start);
            doc.set_selection(quire_text::Selection::cursor(c));
            ws.request_ui(crate::workspace::UiRequest::RevealCaret);
        }
    }
}

const MAX_QUERY_CHARS: usize = 60;
const MAX_SUGGESTIONS: usize = 8;
const SUGGESTION_TITLE_CHARS: usize = 70;

pub fn suggestions(ws: &Workspace, before: &str) -> Option<(usize, String, Vec<crate::suggest::SuggestItem>)> {
    let lib = &ws.features.citations.library;
    if lib.is_empty() {
        return None;
    }
    let open = before.rfind('[')?;
    let inside = &before[open + 1..];
    if inside.contains(']') || inside.contains("[[") {
        return None;
    }
    let at = inside.rfind('@')?;
    let query = &inside[at + 1..];
    if query.contains(|c: char| c.is_whitespace() || c == ',' || c == ';') || query.chars().count() > MAX_QUERY_CHARS {
        return None;
    }
    let col = before[..=open + 1 + at].chars().count();
    let items = lib
        .search(query, MAX_SUGGESTIONS)
        .into_iter()
        .map(|r| crate::suggest::SuggestItem {
            label: format!("{} {}", r.short_authors(), if r.year.is_empty() { "n.d." } else { &r.year }),
            detail: r.title.chars().take(SUGGESTION_TITLE_CHARS).collect(),
            insert: r.key.clone(),
        })
        .collect::<Vec<_>>();
    (!items.is_empty()).then(|| (col, query.to_string(), items))
}
