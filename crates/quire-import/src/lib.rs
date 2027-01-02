// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]

mod bear;
mod convert;
mod dayone;
mod evernote;
#[cfg(test)]
mod hostile;
mod html;
mod htmlfolder;
mod joplin;
mod keep;
mod logseq;
mod markdown;
mod notion;
pub mod obsidian;
mod roam;
mod tree;
pub mod web;
pub mod yaml;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use quire_vault::{NotePath, Vault};

pub use tree::{Limits, Stamp, Tree};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Logseq,
    Bear,
    Notion,
    Evernote,
    Markdown,
    Roam,
    Keep,
    Joplin,
    DayOne,
    Html,
}

impl Source {
    pub const ALL: [Self; 10] = [
        Self::Logseq,
        Self::Notion,
        Self::Bear,
        Self::Evernote,
        Self::Roam,
        Self::Keep,
        Self::Joplin,
        Self::DayOne,
        Self::Markdown,
        Self::Html,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Logseq => "Logseq",
            Self::Bear => "Bear",
            Self::Notion => "Notion",
            Self::Evernote => "Evernote",
            Self::Markdown => "Markdown folder",
            Self::Roam => "Roam Research",
            Self::Keep => "Google Keep",
            Self::Joplin => "Joplin",
            Self::DayOne => "Day One",
            Self::Html => "HTML files",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Logseq => "the graph folder",
            Self::Bear => "a .bear2bk backup or a folder of TextBundles",
            Self::Notion => "the .zip (Markdown & CSV) or its folder",
            Self::Evernote => "an .enex file (or a folder of them)",
            Self::Markdown => "a folder of .md and .txt files",
            Self::Roam => "the .json from Export all → JSON",
            Self::Keep => "the Keep folder of a Google Takeout (or its .zip)",
            Self::Joplin => "a .jex file or a RAW export folder",
            Self::DayOne => "the .zip or Journal.json from Export → JSON",
            Self::Html => "a folder of .html files (Apple Notes and OneNote exports, saved pages)",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Logseq => "logseq",
            Self::Bear => "bear",
            Self::Notion => "notion",
            Self::Evernote => "evernote",
            Self::Markdown => "markdown",
            Self::Roam => "roam",
            Self::Keep => "keep",
            Self::Joplin => "joplin",
            Self::DayOne => "dayone",
            Self::Html => "html",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.id() == id.trim().to_ascii_lowercase().replace([' ', '-', '_'], ""))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedNote {
    pub path: NotePath,
    pub content: String,
    pub times: Stamp,
}

impl PlannedNote {
    pub fn new(path: impl Into<String>, content: impl Into<String>) -> Self {
        Self { path: NotePath::new(path), content: content.into(), times: Stamp::default() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFile {
    pub path: NotePath,
    pub bytes: Vec<u8>,
    pub times: Stamp,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportPlan {
    pub source: Option<Source>,
    pub notes: Vec<PlannedNote>,
    pub files: Vec<PlannedFile>,
    pub warnings: Vec<String>,
}

impl ImportPlan {
    pub fn summary(&self) -> String {
        let label = self.source.map_or("Unknown", Source::label);
        format!("{label}: {} notes, {} attachments, {} warnings", self.notes.len(), self.files.len(), self.warnings.len())
    }

    pub fn clashes(&self, vault: &Vault, folder: &str) -> Vec<(NotePath, NotePath)> {
        let base = folder.trim_matches('/');
        let mut taken: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut out = Vec::new();
        for n in &self.notes {
            let wanted = NotePath::join(base, n.path.as_str());
            if vault.exists(&wanted) || taken.contains(&wanted.as_str().to_lowercase()) {
                let mut i = 1;
                let mut cand = NotePath::join(wanted.folder(), &format!("{} {i}.md", wanted.stem()));
                while vault.exists(&cand) || taken.contains(&cand.as_str().to_lowercase()) {
                    i += 1;
                    cand = NotePath::join(wanted.folder(), &format!("{} {i}.md", wanted.stem()));
                }
                taken.insert(cand.as_str().to_lowercase());
                out.push((wanted, cand));
            } else {
                taken.insert(wanted.as_str().to_lowercase());
            }
        }
        out
    }

    pub fn existing_files(&self, vault: &Vault, folder: &str) -> usize {
        let base = folder.trim_matches('/');
        self.files.iter().filter(|f| vault.exists(&NotePath::join(base, f.path.as_str()))).count()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub notes: usize,
    pub files: usize,
    pub renamed: Vec<(NotePath, NotePath)>,
    pub skipped_files: usize,
    pub renamed_files: Vec<(NotePath, NotePath)>,
    pub created: Vec<NotePath>,
    pub times_set: usize,
    pub refused: Vec<String>,
    pub cancelled: bool,
    pub error: Option<String>,
}

pub fn detect(tree: &Tree, original: &Path) -> Source {
    let ext = original.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    if ext == "enex" || tree.paths().any(|p| p.to_ascii_lowercase().ends_with(".enex")) {
        return Source::Evernote;
    }
    if ext == "bear2bk" || tree.paths().any(|p| p.contains(".textbundle/")) {
        return Source::Bear;
    }
    if tree.contains("logseq/config.edn")
        || (tree.paths().any(|p| p.starts_with("pages/")) && tree.paths().any(|p| p.starts_with("journals/")))
    {
        return Source::Logseq;
    }
    if dayone::detect(tree) {
        return Source::DayOne;
    }
    if keep::detect(tree) {
        return Source::Keep;
    }
    if roam::detect(tree) {
        return Source::Roam;
    }
    if joplin::detect(tree) {
        return Source::Joplin;
    }
    if tree.paths().any(notion::has_id) {
        return Source::Notion;
    }
    if htmlfolder::detect(tree) {
        return Source::Html;
    }
    Source::Markdown
}

pub fn plan(source: &Path) -> Result<ImportPlan, String> {
    plan_as(source, None, &Limits::default())
}

pub fn plan_as(source: &Path, kind: Option<Source>, limits: &Limits) -> Result<ImportPlan, String> {
    let tree = Tree::load_with(source, limits)?;
    Ok(plan_tree(&tree, source, kind))
}

fn plan_tree(tree: &Tree, source: &Path, kind: Option<Source>) -> ImportPlan {
    let kind = kind.unwrap_or_else(|| detect(tree, source));
    let mut plan = match kind {
        Source::Logseq => logseq::plan(tree),
        Source::Bear => bear::plan(tree),
        Source::Notion => notion::plan(tree),
        Source::Evernote => evernote::plan(tree),
        Source::Markdown => markdown::plan(tree),
        Source::Roam => roam::plan(tree),
        Source::Keep => keep::plan(tree),
        Source::Joplin => joplin::plan(tree),
        Source::DayOne => dayone::plan(tree),
        Source::Html => htmlfolder::plan(tree),
    };
    plan.source = Some(kind);
    plan.warnings.splice(0..0, tree.warnings().iter().take(50).cloned());
    if tree.warnings().len() > 50 {
        plan.warnings.insert(50, format!("… and {} more files were skipped", tree.warnings().len() - 50));
    }
    take_unknown_file_times_from_front_matter(&mut plan);
    plan
}

fn take_unknown_file_times_from_front_matter(plan: &mut ImportPlan) {
    for n in &mut plan.notes {
        if n.times == Stamp::default()
            && let Some(fm) = quire_markdown::frontmatter::parse(&n.content)
        {
            let get = |k: &str| fm.get(k).and_then(quire_markdown::Value::as_str).and_then(convert::parse_time);
            n.times = Stamp { created: get("created"), modified: get("updated").or_else(|| get("modified")) };
        }
    }
}

const MAX_TARGET_DEPTH: usize = 40;

fn safe_target(p: &str) -> Result<(), &'static str> {
    let l = Limits { max_depth: MAX_TARGET_DEPTH, ..Limits::default() };
    let clean = tree::clean_path(p, &l)?;
    if clean != p.replace('\\', "/").trim_start_matches("./") {
        return Err("a path that isn't plain");
    }
    if clean.split('/').any(|s| s.starts_with('.')) {
        return Err("a hidden folder or file");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
}

pub fn apply(plan: &ImportPlan, vault: &Vault, folder: &str) -> Result<ImportReport, String> {
    apply_with(plan, vault, folder, None, &mut |_| {})
}

pub fn apply_with(
    plan: &ImportPlan,
    vault: &Vault,
    folder: &str,
    cancel: Option<&AtomicBool>,
    progress: &mut dyn FnMut(Progress),
) -> Result<ImportReport, String> {
    let report = apply_observed(plan, vault, folder, cancel, progress, &mut |_| {});
    match report.error.clone() {
        Some(e) => Err(e),
        None => Ok(report),
    }
}

fn closed_locked_folder(vault: &Vault, p: &NotePath) -> Option<String> {
    let f = vault.locked_folder(p)?;
    (!f.unlocking && !vault.keys().is_unlocked(&f.path)).then_some(f.path)
}

pub fn apply_observed(
    plan: &ImportPlan,
    vault: &Vault,
    folder: &str,
    cancel: Option<&AtomicBool>,
    progress: &mut dyn FnMut(Progress),
    written: &mut dyn FnMut(&NotePath),
) -> ImportReport {
    let mut report = ImportReport::default();
    let base = folder.trim_matches('/');
    if !base.is_empty()
        && let Err(why) = safe_target(base)
    {
        report.error = Some(format!("the folder “{folder}” isn't allowed: {why}"));
        return report;
    }
    let mut checked: std::collections::HashSet<String> = std::collections::HashSet::new();
    let targets = plan.files.iter().map(|f| f.path.as_str()).chain(plan.notes.iter().map(|n| n.path.as_str()));
    for rel in targets.filter(|r| safe_target(r).is_ok()) {
        let t = NotePath::join(base, rel);
        if checked.insert(t.folder().to_string())
            && let Some(locked) = closed_locked_folder(vault, &t)
        {
            report.error = Some(format!("“{locked}” is a locked folder: unlock it to import there"));
            return report;
        }
    }
    let total = plan.files.len() + plan.notes.len();
    let mut done = 0;
    let stop = || cancel.is_some_and(|c| c.load(Ordering::Relaxed));
    let mut saved_as_by_lowercase_name: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    'files: for f in &plan.files {
        if stop() {
            report.cancelled = true;
            return report;
        }
        done += 1;
        progress(Progress { done, total });
        if let Err(why) = safe_target(f.path.as_str()) {
            report.refused.push(format!("{}: {why}", f.path));
            continue;
        }
        let wanted = NotePath::join(base, f.path.as_str());
        let mut target = wanted.clone();
        for _ in 0..MAX_NAME_TRIES {
            if vault.exists(&target) {
                let same_file_is_there = vault.read_file(&target).is_ok_and(|b| b == f.bytes);
                if same_file_is_there {
                    if target != wanted {
                        saved_as_by_lowercase_name
                            .insert(file_name(wanted.as_str()).to_lowercase(), file_name(target.as_str()).to_string());
                    }
                    report.skipped_files += 1;
                    continue 'files;
                }
                target = free_file_path(vault, &wanted);
                continue;
            }
            match created_new_file(vault, &target, &f.bytes) {
                Ok(true) => {
                    try_to_set_times(vault, &target, f.times, &mut report);
                    if target != wanted {
                        saved_as_by_lowercase_name
                            .insert(file_name(wanted.as_str()).to_lowercase(), file_name(target.as_str()).to_string());
                        report.renamed_files.push((wanted, target.clone()));
                    }
                    report.created.push(target.clone());
                    report.files += 1;
                    written(&target);
                    continue 'files;
                }
                Ok(_name_taken_meanwhile) => {}
                Err(e) => {
                    report.error = Some(e);
                    return report;
                }
            }
        }
        report.error = Some(format!("couldn't find a free name for {wanted}"));
        return report;
    }
    for n in &plan.notes {
        if stop() {
            report.cancelled = true;
            return report;
        }
        done += 1;
        progress(Progress { done, total });
        if let Err(why) = safe_target(n.path.as_str()) {
            report.refused.push(format!("{}: {why}", n.path));
            continue;
        }
        let wanted = NotePath::join(base, n.path.as_str());
        let content = if saved_as_by_lowercase_name.is_empty() {
            std::borrow::Cow::Borrowed(n.content.as_str())
        } else {
            retarget_embeds(&n.content, &saved_as_by_lowercase_name)
        };
        let mut target = wanted.clone();
        let mut created = false;
        for _ in 0..MAX_NAME_TRIES {
            if vault.exists(&target) {
                match vault.unique_path(wanted.folder(), wanted.stem()) {
                    Ok(t) => target = t,
                    Err(e) => {
                        report.error = Some(e.to_string());
                        return report;
                    }
                }
            }
            match vault.write_if(&target, None, &content) {
                Ok(true) => {
                    created = true;
                    break;
                }
                Ok(_name_taken_meanwhile) => {}
                Err(e) => {
                    report.error = Some(e.to_string());
                    return report;
                }
            }
        }
        if !created {
            report.error = Some(format!("couldn't find a free name for {wanted}"));
            return report;
        }
        try_to_set_times(vault, &target, n.times, &mut report);
        if target != wanted {
            report.renamed.push((wanted, target.clone()));
        }
        report.created.push(target.clone());
        report.notes += 1;
        written(&target);
    }
    report
}

const MAX_NAME_TRIES: usize = 1000;

fn free_file_path(vault: &Vault, p: &NotePath) -> NotePath {
    let name = file_name(p.as_str());
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    let mut n = 1;
    loop {
        let c = NotePath::join(p.folder(), &format!("{stem} {n}{ext}"));
        if !vault.exists(&c) {
            return c;
        }
        n += 1;
    }
}

fn created_new_file(vault: &Vault, p: &NotePath, bytes: &[u8]) -> Result<bool, String> {
    if vault.locked_folder(p).is_some() {
        if vault.exists(p) {
            return Ok(false);
        }
        vault.write_file(p, bytes).map_err(|e| e.to_string())?;
        return Ok(true);
    }
    vault.storage().write_bytes_if(p, &|now| now.is_none(), bytes).map_err(|e| e.to_string())
}

fn retarget_embeds<'a>(src: &'a str, map: &std::collections::HashMap<String, String>) -> std::borrow::Cow<'a, str> {
    if !src.contains("[[") {
        return std::borrow::Cow::Borrowed(src);
    }
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(i) = rest.find("[[") {
        let after = &rest[i + 2..];
        let end = after.find(['\n', ']']).filter(|&e| after[e..].starts_with("]]")).unwrap_or(0);
        if end == 0 {
            out.push_str(&rest[..i + 2]);
            rest = after;
            continue;
        }
        let inner = &after[..end];
        let cut = inner.find(['|', '#', '^']).unwrap_or(inner.len());
        out.push_str(&rest[..i + 2]);
        match map.get(&inner[..cut].trim().to_lowercase()) {
            Some(new) => {
                out.push_str(new);
                out.push_str(&inner[cut..]);
            }
            None => out.push_str(inner),
        }
        out.push_str("]]");
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

fn try_to_set_times(vault: &Vault, path: &NotePath, t: Stamp, report: &mut ImportReport) {
    let Some(secs) = t.modified.or(t.created).filter(|s| *s > 0) else { return };
    let Some(abs) = vault.storage().absolute(path) else { return };
    let Ok(file) = std::fs::File::options().write(true).open(abs) else { return };
    let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs.unsigned_abs());
    if file.set_modified(when).is_ok() {
        report.times_set += 1;
    }
}

pub(crate) fn unique_name(taken: &mut std::collections::HashSet<String>, path: &str) -> String {
    let (stem, ext) = match path.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !s.ends_with('/') && !e.contains('/') => (s.to_string(), format!(".{e}")),
        _ => (path.to_string(), String::new()),
    };
    let mut candidate = path.to_string();
    let mut n = 1;
    while !taken.insert(candidate.to_lowercase()) {
        candidate = format!("{stem} {n}{ext}");
        n += 1;
    }
    candidate
}

pub(crate) struct Link<'a> {
    pub image: bool,
    pub text: &'a str,
    pub dest: String,
}

pub(crate) fn rewrite_links(src: &str, mut map: impl FnMut(&Link<'_>) -> Option<String>) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut copied = 0;
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'[' || (i > 0 && b[i - 1] == b'\\') {
            i += 1;
            continue;
        }
        let image = i > 0 && b[i - 1] == b'!';
        let start = if image { i - 1 } else { i };
        let mut depth = 0;
        let mut j = i;
        let mut close = None;
        while j < b.len() && b[j] != b'\n' {
            match b[j] {
                b'[' => depth += 1,
                b']' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(j);
                        break;
                    }
                }
                _ => {}
            }
            j += 1;
        }
        let Some(close) = close else {
            i += 1;
            continue;
        };
        if b.get(close + 1) != Some(&b'(') {
            i = close + 1;
            continue;
        }
        let mut k = close + 2;
        let mut parens = 1;
        while k < b.len() && b[k] != b'\n' {
            match b[k] {
                b'(' => parens += 1,
                b')' => {
                    parens -= 1;
                    if parens == 0 {
                        break;
                    }
                }
                _ => {}
            }
            k += 1;
        }
        if k >= b.len() || b[k] != b')' {
            i = close + 1;
            continue;
        }
        let raw = src[close + 2..k].trim();
        let raw = if let Some(inner) = raw.strip_prefix('<') {
            inner.split('>').next().unwrap_or("")
        } else {
            raw.split(" \"").next().unwrap_or(raw)
        };
        let link = Link { image, text: &src[i + 1..close], dest: percent_decode(raw.trim()) };
        if let Some(rep) = map(&link) {
            out.push_str(&src[copied..start]);
            out.push_str(&rep);
            copied = k + 1;
        }
        i = k + 1;
    }
    out.push_str(&src[copied..]);
    out
}

#[cfg(test)]
pub(crate) fn rewrite_images(src: &str, mut map: impl FnMut(&str) -> Option<String>) -> String {
    rewrite_links(src, |l| if l.image { map(&l.dest).map(|n| format!("![[{n}]]")) } else { None })
}

pub(crate) fn attachment(taken: &mut std::collections::HashSet<String>, name: &str) -> String {
    let name = name.rsplit('/').next().unwrap_or(name);
    let clean: String = name.chars().map(|c| if matches!(c, '[' | ']' | '#' | '^' | '|' | '\\' | ':') { '-' } else { c }).collect();
    let clean = if clean.trim().is_empty() { "file".to_string() } else { clean };
    unique_name(taken, &format!("attachments/{clean}"))
}

pub(crate) fn file_name(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

pub(crate) use quire_base::enc::percent_decode_lossy as percent_decode;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_never_overwrites() {
        let vault = Vault::in_memory(&[("Imported/A.md", "existing")]);
        let plan = ImportPlan {
            source: Some(Source::Markdown),
            notes: vec![PlannedNote::new("A.md", "new")],
            files: vec![PlannedFile { path: NotePath::new("attachments/x.png"), bytes: vec![1], times: Stamp::default() }],
            warnings: vec![],
        };
        let r = apply(&plan, &vault, "Imported").unwrap();
        assert_eq!(r.notes, 1);
        assert_eq!(r.renamed[0].1.as_str(), "Imported/A 1.md");
        assert_eq!(vault.read(&NotePath::new("Imported/A.md")).unwrap(), "existing");
        assert!(vault.exists(&NotePath::new("Imported/attachments/x.png")));
    }

    fn plan_with(notes: &[(&str, &str)], files: &[(&str, &[u8])]) -> ImportPlan {
        ImportPlan {
            source: Some(Source::Markdown),
            notes: notes.iter().map(|(p, c)| PlannedNote::new(*p, *c)).collect(),
            files: files.iter().map(|(p, b)| PlannedFile { path: NotePath::new(*p), bytes: b.to_vec(), times: Stamp::default() }).collect(),
            warnings: vec![],
        }
    }

    #[test]
    fn a_clashing_attachment_gets_a_new_name_and_the_links_follow() {
        let vault = Vault::in_memory(&[("Imported/attachments/pic.png", "mine")]);
        let plan = plan_with(
            &[("A.md", "see ![[pic.png]] and [[PIC.png|alt]] and ![[other.png]] and [[pic.png.md]]\n")],
            &[("attachments/pic.png", b"theirs"), ("attachments/other.png", b"o")],
        );
        let r = apply(&plan, &vault, "Imported").unwrap();
        assert_eq!(vault.read(&NotePath::new("Imported/attachments/pic.png")).unwrap(), "mine", "never overwritten");
        assert_eq!(vault.read(&NotePath::new("Imported/attachments/pic 1.png")).unwrap(), "theirs");
        assert_eq!(r.renamed_files.len(), 1);
        let note = vault.read(&NotePath::new("Imported/A.md")).unwrap();
        assert_eq!(note, "see ![[pic 1.png]] and [[pic 1.png|alt]] and ![[other.png]] and [[pic.png.md]]\n");
        let vault = Vault::in_memory(&[("Imported/attachments/pic.png", "theirs")]);
        let r = apply(&plan_with(&[("A.md", "![[pic.png]]")], &[("attachments/pic.png", b"theirs")]), &vault, "Imported").unwrap();
        assert_eq!((r.skipped_files, r.files, r.renamed_files.len()), (1, 0, 0), "the same file is not copied again");
        assert_eq!(vault.read(&NotePath::new("Imported/A.md")).unwrap(), "![[pic.png]]");
    }

    #[test]
    fn notes_are_created_never_overwritten() {
        let vault = Vault::in_memory(&[]);
        assert!(vault.write_if(&NotePath::new("N.md"), None, "first").unwrap());
        assert!(!vault.write_if(&NotePath::new("N.md"), None, "second").unwrap());
        let r = apply(&plan_with(&[("N.md", "imported")], &[]), &vault, "").unwrap();
        assert_eq!(vault.read(&NotePath::new("N.md")).unwrap(), "first");
        assert_eq!(r.renamed[0].1.as_str(), "N 1.md");
    }

    #[test]
    fn a_locked_folder_is_refused_while_locked_and_sealed_while_open() {
        use quire_vault::lock::{Kdf, lock_folder};
        let vault = Vault::in_memory(&[("Journal/Old.md", "old")]);
        lock_folder(&vault, "Journal", Some("a passphrase for the test"), Kdf::TEST, 1).unwrap();
        let plan = plan_with(&[("New.md", "MARKER-secret ![[p.png]]")], &[("attachments/p.png", b"MARKER-pic")]);
        let r = apply(&plan, &vault, "Journal").unwrap();
        assert_eq!((r.notes, r.files), (1, 1));
        assert_eq!(vault.read(&NotePath::new("Journal/New.md")).unwrap(), "MARKER-secret ![[p.png]]");
        let on_disk: Vec<NotePath> = vault.storage().list().unwrap();
        assert!(on_disk.iter().any(|p| p.as_str() == "Journal/New.md.qenc"), "{on_disk:?}");
        assert!(on_disk.iter().any(|p| p.as_str() == "Journal/attachments/p.png.qenc"), "{on_disk:?}");
        assert!(!on_disk.iter().any(|p| p.as_str() == "Journal/New.md" || p.as_str() == "Journal/attachments/p.png"), "{on_disk:?}");
        for p in &on_disk {
            let b = vault.storage().read_bytes(p).unwrap();
            assert!(!b.windows(6).any(|w| w == b"MARKER"), "{p} holds plain text");
        }
        assert!(vault.lock_folder_now("Journal"));
        let before = vault.storage().list().unwrap().len();
        let err = apply(&plan, &vault, "Journal").unwrap_err();
        assert!(err.contains("locked"), "{err}");
        assert_eq!(vault.storage().list().unwrap().len(), before);
        let reaches_a_locked_folder_from_the_root = plan_with(&[("Journal/Sneaky.md", "x"), ("Fine.md", "y")], &[]);
        assert!(apply(&reaches_a_locked_folder_from_the_root, &vault, "").is_err());
        assert!(!vault.exists(&NotePath::new("Fine.md")), "refused before the first write");
    }

    #[test]
    fn a_failure_keeps_what_was_written_in_the_report() {
        let vault = Vault::in_memory(&[]);
        let mut seen = Vec::new();
        let plan = plan_with(&[("A.md", "a"), ("B.md", "b")], &[]);
        let report = apply_observed(&plan, &vault, ".quire", None, &mut |_| {}, &mut |p| seen.push(p.clone()));
        assert!(report.error.is_some() && report.created.is_empty() && seen.is_empty());
        let report = apply_observed(&plan, &vault, "X", None, &mut |_| {}, &mut |p| seen.push(p.clone()));
        assert!(report.error.is_none());
        assert_eq!(seen.len(), 2);
    }

    #[test]
    fn helpers() {
        let mut taken = std::collections::HashSet::new();
        assert_eq!(unique_name(&mut taken, "image.png"), "image.png");
        assert_eq!(unique_name(&mut taken, "Image.png"), "Image 1.png");
        let s =
            rewrite_images("a ![x](assets/a%20b.png) b ![y](http://x/y.png) ![z]", |d| (d == "assets/a b.png").then(|| "a b.png".into()));
        assert_eq!(s, "a ![[a b.png]] b ![y](http://x/y.png) ![z]");
    }
}
