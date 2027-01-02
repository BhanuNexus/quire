// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use quire_base::dates::{self, Date};
pub use quire_markdown::linter;
use quire_markdown::linter::{Cx, Options, Outcome};
use quire_vault::{NotePath, Vault, VaultEvent, VaultPrefs};
use serde::{Deserialize, Serialize};

use crate::bookmarks::{Bookmark, NamedBookmark};
use crate::commands::Command;
use crate::decor::{Decoration, DecorationEvent, StatusItem};
use crate::document::Document;
use crate::workspace::{NoticeLevel, UiRequest, Workspace};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct LintSection {
    format: Options,
    #[serde(flatten)]
    other: toml::Table,
}

pub const HOME_SECTIONS: &[(&str, &str)] = &[
    ("recent", "Recent notes"),
    ("pinned", "Bookmarks"),
    ("tasks", "Today"),
    ("view", "View"),
    ("inbox", "Inbox"),
    ("capture", "Quick capture"),
    ("daily", "Daily note"),
    ("random", "Random note"),
    ("stats", "Writing"),
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct HomeConfig {
    pub open_on_start: bool,
    pub sections: Vec<String>,
    pub recent: usize,
    pub pinned: Vec<String>,
    pub view: String,
    pub base_view: usize,
    pub word_goal: usize,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl Default for HomeConfig {
    fn default() -> Self {
        Self {
            open_on_start: false,
            sections: HOME_SECTIONS.iter().map(|(id, _)| (*id).to_string()).filter(|id| id != "view").collect(),
            recent: 8,
            pinned: Vec::new(),
            view: String::new(),
            base_view: 0,
            word_goal: 0,
            other: toml::Table::new(),
        }
    }
}

impl HomeConfig {
    pub fn active_sections(&self) -> Vec<&'static str> {
        let mut out: Vec<&'static str> = Vec::new();
        for s in &self.sections {
            if let Some((id, _)) = HOME_SECTIONS.iter().find(|(id, _)| id == s)
                && !out.contains(id)
            {
                out.push(id);
            }
        }
        out
    }

    pub fn shows(&self, id: &str) -> bool {
        self.sections.iter().any(|s| s == id)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SwitchPrefs {
    pub lint: Options,
    pub home: HomeConfig,
}

fn read_prefs(vault: &Vault) -> SwitchPrefs {
    let p = VaultPrefs::load(vault);
    SwitchPrefs { lint: p.section::<LintSection>("lint").format, home: p.section::<HomeConfig>("home") }
}

fn home_titles(ix: &quire_index::Index, paths: impl Iterator<Item = NotePath>) -> Vec<HomeNote> {
    paths.filter_map(|p| Some(HomeNote { title: ix.get(&p)?.title.clone(), path: p })).collect()
}

type StatsCache = RefCell<Option<(((u64, u64), Date), HomeStats)>>;
type HomeCache = RefCell<Option<(HomeKey, Rc<HomeData>)>>;

#[derive(Default)]
pub struct SwitchState {
    frames: u8,
    start_checked: bool,
    prefs: RefCell<Option<Rc<SwitchPrefs>>>,
    stats: StatsCache,
    baseline: RefCell<Option<(String, usize)>>,
    home: HomeCache,
    pub apply: Option<LintApply>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileLint {
    pub path: NotePath,
    pub before: String,
    pub after: String,
    pub rules: Vec<&'static str>,
}

#[derive(Debug, Clone, Default)]
pub struct LintPlan {
    pub files: Vec<FileLint>,
    pub checked: usize,
    pub skipped: usize,
    pub reverted: Vec<(NotePath, &'static str)>,
    pub notes: Vec<(NotePath, String)>,
    pub cancelled: bool,
}

#[derive(Debug, Clone)]
pub struct LintApply {
    pub id: String,
    pub title: String,
    pub at_ms: i64,
    pub next: usize,
    pub done: Vec<(NotePath, String, String)>,
    pub failed: usize,
}

fn modified_stamp_now(format: &str) -> String {
    let mut s = dates::format(format, &dates::local_moment(&dates::now_local())).unwrap_or_default();
    if !Options::date_format_ok(format) || s.is_empty() {
        s = dates::now_fmt("%Y-%m-%dT%H:%M");
    }
    s
}

pub fn lint_text(opts: &Options, path: &NotePath, text: &str, edited: bool) -> Outcome {
    let unchanged = || Outcome { text: text.to_string(), ..Outcome::default() };
    if skip_reason(opts, path, text).is_some() {
        return unchanged();
    }
    let stamp = if opts.date_modified { modified_stamp_now(&opts.date_format) } else { String::new() };
    linter::lint(text, opts, &Cx { stamp: &stamp, edited })
}

fn skip_reason(opts: &Options, path: &NotePath, text: &str) -> Option<&'static str> {
    if opts.exclude.iter().any(|z| quire_agent::policy::path_in_zone(z, path.as_str())) {
        return Some("in an excluded folder");
    }
    let lint = quire_markdown::frontmatter::parse(text).and_then(|fm| fm.get("lint").and_then(|v| v.as_str().map(str::to_ascii_lowercase)));
    lint.is_some_and(|v| matches!(v.as_str(), "false" | "no" | "off")).then_some("has `lint: false`")
}

pub fn plan_folder<S: std::hash::BuildHasher>(
    vault: &Vault,
    folder: &str,
    opts: &Options,
    skip: &HashSet<NotePath, S>,
    cancel: &AtomicBool,
) -> LintPlan {
    let mut plan = LintPlan::default();
    let prefix = if folder.is_empty() { String::new() } else { format!("{}/", folder.trim_end_matches('/')) };
    let mut all = vault.notes().unwrap_or_default();
    all.sort();
    for path in all {
        if cancel.load(Ordering::Relaxed) {
            plan.cancelled = true;
            break;
        }
        if !path.as_str().starts_with(&prefix) || vault.is_template(&path) {
            continue;
        }
        if skip.contains(&path) {
            plan.skipped += 1;
            continue;
        }
        let Ok(before) = vault.read(&path) else { continue };
        plan.checked += 1;
        if !is_utf8_note(vault, &path) {
            plan.skipped += 1;
            plan.notes.push((path, "The file isn't UTF-8 text; it was left alone".into()));
            continue;
        }
        if skip_reason(opts, &path, &before).is_some() {
            plan.skipped += 1;
            continue;
        }
        let out = lint_text(opts, &path, &before, false);
        plan.reverted.extend(out.reverted.iter().map(|r| (path.clone(), *r)));
        plan.notes.extend(out.notes.iter().map(|n| (path.clone(), n.clone())));
        if out.text != before {
            plan.files.push(FileLint { path, before, after: out.text, rules: out.fixes.iter().map(|f| f.rule).collect() });
        }
    }
    plan
}

const UTF8_BYTE_ORDER_MARK: &[u8] = &[0xEF, 0xBB, 0xBF];

fn is_utf8_note(vault: &Vault, path: &NotePath) -> bool {
    if vault.locked_folder(path).is_some() {
        return true;
    }
    vault.storage().read_bytes(path).is_ok_and(|b| std::str::from_utf8(b.strip_prefix(UTF8_BYTE_ORDER_MARK).unwrap_or(&b)).is_ok())
}

pub fn fixes_text(rules: &[&str]) -> String {
    let names: Vec<&str> = rules.iter().map(|id| linter::RULES.iter().find(|r| r.id == *id).map_or(*id, |r| r.title)).collect();
    format!(
        "{} ({})",
        if rules.len() == 1 { "1 fix".to_string() } else { format!("{} fixes", rules.len()) },
        names.join(", ").to_lowercase()
    )
}

const DIFF_CONTEXT_LINES: usize = 2;

pub fn unified_diff(path: &NotePath, before: &str, after: &str) -> String {
    let name = path.as_str();
    similar::TextDiff::from_lines(before, after)
        .unified_diff()
        .context_radius(DIFF_CONTEXT_LINES)
        .header(&format!("a/{name}"), &format!("b/{name}"))
        .to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffRow {
    pub tag: char,
    pub text: String,
}

pub fn diff_rows(before: &str, after: &str, max: usize) -> Vec<DiffRow> {
    use similar::ChangeTag;
    let diff = similar::TextDiff::from_lines(before, after);
    let mut rows = Vec::new();
    for (i, group) in diff.grouped_ops(DIFF_CONTEXT_LINES).iter().enumerate() {
        if i > 0 {
            rows.push(DiffRow { tag: '~', text: String::new() });
        }
        for op in group {
            for change in diff.iter_changes(op) {
                if rows.len() >= max {
                    return rows;
                }
                let tag = match change.tag() {
                    ChangeTag::Equal => ' ',
                    ChangeTag::Delete => '-',
                    ChangeTag::Insert => '+',
                };
                rows.push(DiffRow { tag, text: change.value().trim_end_matches(['\n', '\r']).to_string() });
            }
        }
    }
    rows
}

pub fn lint_options(vault: &Vault) -> Options {
    read_prefs(vault).lint
}

pub fn write_tidied(vault: &Vault, path: &NotePath, before: &str, after: &str, device: &str, now_ms: i64) -> Result<bool, String> {
    if !is_utf8_note(vault, path) {
        return Err(format!("{} isn't UTF-8 text; it was left alone", path.stem()));
    }
    let prov = quire_agent::Provenance::new(quire_agent::Actor::human(device), quire_agent::Op::Write, after, now_ms).to_json();
    vault
        .snapshot(path, before, now_ms - 1, true)
        .map_err(|e| format!("{} was left alone: its version from before couldn't be kept ({e})", path.stem()))?;
    if !vault.write_if(path, Some(before), after).map_err(|e| format!("couldn't write {}: {e}", path.stem()))? {
        return Ok(false);
    }
    crate::history_ops::keep_or_tell(vault, path, after, now_ms, Some(&prov));
    Ok(true)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeNote {
    pub path: NotePath,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeTask {
    pub path: NotePath,
    pub text: String,
    pub when: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HomeStats {
    pub notes: usize,
    pub words: usize,
    pub open_tasks: usize,
    pub words_today: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HomeData {
    pub recent: Vec<HomeNote>,
    pub pinned: Vec<NamedBookmark>,
    pub missing_pins: Vec<String>,
    pub overdue: Vec<HomeTask>,
    pub today: Vec<HomeTask>,
    pub suggestions: Vec<String>,
    pub other_waiting: usize,
    pub daily: Option<NotePath>,
    pub daily_exists: bool,
    pub stats: HomeStats,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HomeKey {
    version: (u64, u64),
    today: Date,
    prefs: usize,
    recent: Vec<NotePath>,
    inbox: (usize, usize, i64),
    active: Option<NotePath>,
}

const MAX_TASK_ROWS: usize = 200;
const MAX_RECENT: usize = 50;

const BASELINE_FILE: &str = "home-stats.json";

#[derive(Debug, Serialize, Deserialize)]
struct Baseline {
    day: String,
    words: usize,
}

impl Workspace {
    pub fn switch_prefs(&self) -> Rc<SwitchPrefs> {
        if let Some(p) = self.features.switch.prefs.borrow().as_ref() {
            return Rc::clone(p);
        }
        let p = Rc::new(self.vault.as_ref().map_or_default(read_prefs));
        *self.features.switch.prefs.borrow_mut() = Some(Rc::clone(&p));
        p
    }

    fn save_switch_prefs(&mut self, next: &SwitchPrefs) -> bool {
        let Some(vault) = self.vault.clone() else { return false };
        let mut file = VaultPrefs::load(&vault);
        let mut lint: LintSection = file.section("lint");
        lint.format = next.lint.clone();
        let saved = file.set_section("lint", &lint).and_then(|()| file.set_section("home", &next.home)).and_then(|()| file.save(&vault));
        match saved {
            Ok(()) => {
                *self.features.switch.prefs.borrow_mut() = Some(Rc::new(next.clone()));
                self.features.switch.home.borrow_mut().take();
                true
            }
            Err(e) => {
                self.notify(NoticeLevel::Error, format!("Couldn't save vault.toml: {e}"));
                false
            }
        }
    }

    pub fn set_lint_options(&mut self, lint: Options) -> bool {
        let mut p = (*self.switch_prefs()).clone();
        p.lint = lint;
        self.save_switch_prefs(&p)
    }

    pub fn set_home_config(&mut self, home: HomeConfig) -> bool {
        let mut p = (*self.switch_prefs()).clone();
        p.home = home;
        self.save_switch_prefs(&p)
    }

    fn never_tidied_because(&self, path: &NotePath) -> Option<&'static str> {
        let vault = self.vault.as_ref()?;
        if vault.is_template(path) {
            Some("a template")
        } else if vault.locked_folder(path).is_some() {
            Some("in a locked folder")
        } else {
            None
        }
    }

    pub fn lint_active_note(&mut self) {
        let opts = self.switch_prefs().lint.clone();
        let Some(doc) = self.active_doc() else { return };
        let Some(path) = doc.path.clone().filter(NotePath::is_markdown) else {
            self.notify(NoticeLevel::Info, "Only Markdown notes can be tidied");
            return;
        };
        let (text, dirty) = (doc.text(), doc.is_dirty());
        if let Some(why) = self.never_tidied_because(&path) {
            self.notify(NoticeLevel::Info, format!("“{}” isn't tidied: it is {why}", path.stem()));
            return;
        }
        if let Some(why) = skip_reason(&opts, &path, &text) {
            self.notify(NoticeLevel::Info, format!("“{}” isn't tidied: it is {why}", path.stem()));
            return;
        }
        let out = lint_text(&opts, &path, &text, dirty);
        for msg in &out.notes {
            self.notify(NoticeLevel::Info, msg.clone());
        }
        if out.text == *text {
            let msg = if out.reverted.is_empty() { "Nothing to tidy".to_string() } else { "Nothing could be tidied safely".to_string() };
            self.notify(NoticeLevel::Info, msg);
            return;
        }
        if let Some(d) = self.active_doc_mut() {
            d.replace_minimally(&out.text);
        }
        let rules: Vec<&str> = out.fixes.iter().map(|f| f.rule).collect();
        self.notify(NoticeLevel::Info, format!("Tidied: {}. Undo with Ctrl+Z", fixes_text(&rules)));
    }

    pub(crate) fn lint_before_save(&mut self, id: crate::document::DocId) {
        let Some(doc) = self.doc(id) else { return };
        if !doc.is_dirty() || !doc.path.as_ref().is_some_and(NotePath::is_markdown) {
            return;
        }
        let opts = self.switch_prefs().lint.clone();
        if !opts.on_save {
            return;
        }
        let (Some(path), text) = (doc.path.clone(), doc.text()) else { return };
        if self.never_tidied_because(&path).is_some() {
            return;
        }
        let out = lint_text(&opts, &path, &text, true);
        if out.text != *text
            && let Some(i) = self.doc_pos(id)
        {
            self.docs[i].replace_minimally(&out.text);
        }
    }

    pub fn unsaved_notes(&self) -> HashSet<NotePath> {
        self.docs.iter().filter(|d| d.is_dirty()).filter_map(|d| d.path.clone()).collect()
    }

    pub fn lint_apply_begin(&mut self, folder: &str) {
        let now = crate::history_ops::now_ms();
        let title = if folder.is_empty() { "Tidy notes".to_string() } else { format!("Tidy notes in {folder}") };
        self.features.switch.apply = Some(LintApply {
            id: quire_agent::BatchId::new(now).as_str().to_string(),
            title,
            at_ms: now,
            next: 0,
            done: Vec::new(),
            failed: 0,
        });
    }

    pub fn lint_apply_step(&mut self, files: &[FileLint], limit: usize) -> bool {
        let Some(mut st) = self.features.switch.apply.take() else { return true };
        let end = (st.next + limit).min(files.len());
        for f in &files[st.next..end] {
            let Some(current) = self.note_text(&f.path) else { continue };
            if current != f.before {
                st.failed += 1;
                continue;
            }
            match self.write_note_with_history(&f.path, &f.before, &f.after, st.at_ms) {
                Ok(snaps) => {
                    self.record_batch_entry(&st.id, &st.title, &f.path, &f.before, &f.after, snaps, st.at_ms);
                    st.done.push((f.path.clone(), f.before.clone(), f.after.clone()));
                }
                Err(msg) => {
                    st.failed += 1;
                    self.notify(NoticeLevel::Error, msg);
                }
            }
        }
        st.next = end;
        if end < files.len() {
            self.features.switch.apply = Some(st);
            return false;
        }
        self.index.flush();
        let n = st.done.len();
        let extra = if st.failed > 0 { format!(" ({} changed meanwhile or couldn't be written)", st.failed) } else { String::new() };
        self.notify(NoticeLevel::Info, format!("{}: {n} note{} changed{extra}", st.title, if n == 1 { "" } else { "s" }));
        if n > 0 {
            self.features.meta.batches.push(crate::meta_refactor::Batch { id: st.id, title: st.title, at_ms: st.at_ms, files: st.done });
        }
        true
    }

    pub fn last_lint_batch(&self) -> Option<(String, String)> {
        self.features.meta.batches.iter().rev().find(|b| b.title.starts_with("Tidy notes")).map(|b| (b.id.clone(), b.title.clone()))
    }

    pub fn undo_last_import(&mut self) {
        let Some(vault) = self.vault.clone() else { return };
        let Some(rec) = crate::import_run::list(&vault).into_iter().find(|r| r.undone_ms.is_none()) else {
            self.notify(NoticeLevel::Info, "There is no import to undo");
            return;
        };
        self.undo_import(&rec.id);
    }

    pub fn undo_import(&mut self, id: &str) -> Option<crate::import_run::UndoPlan> {
        let vault = self.vault.clone()?;
        self.save_open_notes();
        match crate::import_run::undo(&vault, id, crate::history_ops::now_ms()) {
            Ok((rec, plan)) => {
                for p in &plan.trash {
                    if let Some(i) = self.docs.iter().position(|d| d.path.as_ref() == Some(p) && !d.is_dirty()) {
                        self.docs.remove(i);
                        self.active = if self.docs.is_empty() { None } else { Some(self.active.map_or(0, |a| a.min(self.docs.len() - 1))) };
                    }
                    self.index.remove(p.clone());
                }
                self.index.flush();
                let kept = if plan.edited.is_empty() { String::new() } else { format!("; {} edited since stay", plan.edited.len()) };
                let lost = match plan.missing.as_slice() {
                    [] => String::new(),
                    [one] => format!("; {one} isn't where the import put it (renamed, moved or deleted), so the import stays open"),
                    many => format!(
                        "; {} notes or files aren't where the import put them (renamed, moved or deleted), so the import stays open",
                        many.len()
                    ),
                };
                self.notify(NoticeLevel::Info, format!("Undid {}: {} moved to .trash{kept}{lost}", rec.title(), plan.trash.len()));
                Some(plan)
            }
            Err(e) => {
                self.notify(NoticeLevel::Error, format!("Couldn't undo the import: {e}"));
                None
            }
        }
    }

    pub fn random_note(&self) -> Option<NotePath> {
        let active = self.active_doc().and_then(|d| d.path.clone());
        let vault = self.vault.as_ref()?;
        let pool: Vec<NotePath> =
            self.index.read().paths().into_iter().filter(|p| Some(p) != active.as_ref() && !vault.is_template(p)).collect();
        if pool.is_empty() {
            return None;
        }
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let seed = t.as_nanos() ^ (t.as_millis() << 17);
        pool.get(usize::try_from(seed % pool.len() as u128).unwrap_or(0)).cloned()
    }

    fn baseline_path(&self) -> Option<std::path::PathBuf> {
        if cfg!(test) {
            return None;
        }
        Some(quire_agent::approval::default_state_dir(self.vault_root()?)?.join(BASELINE_FILE))
    }

    fn home_stats(&self, today: Date) -> Option<HomeStats> {
        let key = (self.notes_version(), today);
        if let Some((k, s)) = self.features.switch.stats.borrow().as_ref()
            && *k == key
        {
            return Some(s.clone());
        }
        let (notes, words, open_tasks, plain_words) = self.try_with_notes(|n| {
            let (mut notes, mut words, mut open_tasks) = (0, 0, 0);
            for r in n.records() {
                notes += 1;
                words += r.stats.words;
                open_tasks += r.tasks.iter().filter(|t| !t.done).count();
            }
            let plain_words: usize = n.main().records().map(|r| r.stats.words).sum();
            (notes, words, open_tasks, plain_words)
        })?;
        let base = self.word_baseline(today, plain_words);
        let stats =
            HomeStats { notes, words, open_tasks, words_today: i64::try_from(plain_words).unwrap_or(0) - i64::try_from(base).unwrap_or(0) };
        *self.features.switch.stats.borrow_mut() = Some((key, stats.clone()));
        Some(stats)
    }

    fn word_baseline(&self, today: Date, words_now: usize) -> usize {
        let day = dates::ymd(today);
        if let Some((d, w)) = self.features.switch.baseline.borrow().as_ref()
            && *d == day
        {
            return *w;
        }
        let file = self.baseline_path();
        let known = file
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str::<Baseline>(&t).ok())
            .filter(|b| b.day == day);
        let base = known.map_or_else(
            || {
                if let Some(p) = &file {
                    if let Some(dir) = p.parent() {
                        #[expect(clippy::let_underscore_must_use, reason = "the write below fails too, and is explained there")]
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let json = serde_json::to_string(&Baseline { day: day.clone(), words: words_now }).unwrap_or_default();
                    #[expect(clippy::let_underscore_must_use, reason = "not saved, today's word count starts again at the next start")]
                    let _ = crate::atomic::write(p, json.as_bytes(), false);
                }
                words_now
            },
            |b| b.words,
        );
        *self.features.switch.baseline.borrow_mut() = Some((day, base));
        base
    }

    pub fn home_data(&self) -> Rc<HomeData> {
        let prefs = self.switch_prefs();
        let cfg = &prefs.home;
        let today = dates::today();
        let Some(recent) = self.recent_with_active(cfg.recent.clamp(1, MAX_RECENT)) else {
            return self.features.switch.home.borrow().as_ref().map_or_default(|(_, d)| Rc::clone(d));
        };
        let agent = &self.features.agent.inbox;
        let pending: Vec<&quire_agent::Proposal> =
            agent.pending.iter().filter(|p| !agent.snoozed(&crate::agent_state::inbox::proposal_fingerprint(p))).collect();
        let key = HomeKey {
            version: self.notes_version(),
            today,
            prefs: Rc::as_ptr(&prefs) as usize,
            recent,
            inbox: (pending.len(), agent.findings.len(), agent.loaded_at_ms),
            active: self.active_doc().and_then(|d| d.path.clone()),
        };
        if let Some((k, d)) = self.features.switch.home.borrow().as_ref()
            && *k == key
        {
            return Rc::clone(d);
        }
        let vault = self.vault.as_ref();
        let keep = || self.features.switch.home.borrow().as_ref().map_or_default(|(_, d)| Rc::clone(d));
        let mut data = HomeData::default();
        {
            let Some(ix) = self.index.try_read() else { return keep() };
            data.recent = home_titles(&ix, key.recent.iter().cloned());
            if cfg.shows("pinned") {
                let title_of = |note: &NotePath| ix.get(note).map(|record| record.title.clone());
                for entry in &cfg.pinned {
                    let bookmark = Bookmark::from_entry(entry);
                    match bookmark.name(title_of) {
                        Some(name) => data.pinned.push(NamedBookmark { bookmark, name }),
                        None => data.missing_pins.push(bookmark.location()),
                    }
                }
            }
        }
        if cfg.shows("tasks") {
            let Some(agenda) = self.try_agenda() else { return keep() };
            let row = |i: &quire_plan::agenda::AgendaItem, when: String| HomeTask {
                path: NotePath::new(&i.path),
                text: i.task.text.clone(),
                when,
            };
            data.overdue =
                agenda.overdue.iter().take(MAX_TASK_ROWS).map(|i| row(i, format!("overdue since {}", dates::ymd(i.date)))).collect();
            data.today = agenda.today.iter().take(MAX_TASK_ROWS).map(|i| row(i, "today".into())).collect();
            for b in agenda.blocks.iter().take(MAX_TASK_ROWS) {
                data.today.push(HomeTask {
                    path: NotePath::new(&b.path),
                    text: b.task.text.clone(),
                    when: format!("{}–{}", dates::fmt_time(b.start, "%H:%M"), dates::fmt_time(b.end, "%H:%M")),
                });
            }
        }
        if cfg.shows("inbox") {
            data.suggestions = pending.iter().map(|p| p.summary().title).take(5).collect();
            data.other_waiting = agent.findings.iter().filter(|f| !agent.snoozed(&f.fingerprint)).count();
        }
        if cfg.shows("daily")
            && let Some(v) = vault
        {
            let p = v.daily_path(today);
            data.daily_exists = v.exists(&p);
            data.daily = Some(p);
        }
        if cfg.shows("stats") {
            let Some(stats) = self.home_stats(today) else { return keep() };
            data.stats = stats;
        }
        let data = Rc::new(data);
        *self.features.switch.home.borrow_mut() = Some((key, Rc::clone(&data)));
        data
    }
}

pub(crate) fn tick(ws: &mut Workspace, _now: Instant) -> bool {
    if ws.features.switch.start_checked || ws.vault.is_none() {
        return false;
    }
    ws.features.switch.frames = ws.features.switch.frames.saturating_add(1);
    if ws.features.switch.frames < 3 {
        return true;
    }
    ws.features.switch.start_checked = true;
    if ws.switch_prefs().home.open_on_start {
        ws.request_ui(UiRequest::Feature(Command::OpenHome));
        return true;
    }
    false
}

pub(crate) const fn next_deadline(_ws: &Workspace) -> Option<Instant> {
    None
}

pub(crate) fn run(ws: &mut Workspace, cmd: Command) -> Option<UiRequest> {
    match cmd {
        Command::LintNote => ws.lint_active_note(),
        Command::PinToHome => {
            let path = ws.active_doc().and_then(|d| d.path.clone())?;
            ws.toggle_bookmark(&Bookmark::Note(path));
        }
        Command::UndoImport => ws.undo_last_import(),
        _ => return Some(UiRequest::Feature(cmd)),
    }
    None
}

pub(crate) fn available(ws: &Workspace, cmd: Command) -> bool {
    match cmd {
        Command::LintNote | Command::PinToHome => ws.active_doc().is_some_and(|d| d.path.is_some()),
        _ => ws.vault().is_some(),
    }
}

pub(crate) const fn decorations(_ws: &Workspace, _doc: &Document, _out: &mut Vec<Decoration>) {}

pub(crate) const fn decoration_event(_ws: &mut Workspace, _ev: &DecorationEvent) {}

pub(crate) const fn vault_event(_ws: &mut Workspace, _ev: &VaultEvent) {}

pub(crate) fn vault_opened(ws: &mut Workspace) {
    ws.features.switch = SwitchState::default();
}

pub(crate) const fn status(_ws: &Workspace, _out: &mut Vec<StatusItem>) {}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::Settings;

    pub(crate) fn ws(files: &[(&str, &str)]) -> Workspace {
        let mut ws = Workspace::new(Settings::default());
        ws.attach_vault(Vault::in_memory(files));
        ws.index().flush();
        ws
    }

    #[test]
    fn diffs_show_the_change_with_context() {
        let rows = diff_rows("a\nb\nc\nd\ne\nf\ng\nh\n", "a\nb\nC\nd\ne\nf\ng\nH\n", 100);
        let tags: String = rows.iter().map(|r| r.tag).collect();
        assert_eq!(tags, "  -+    -+", "{rows:?}");
        let u = unified_diff(&"N.md".into(), "x   \n", "x\n");
        assert!(u.contains("--- a/N.md") && u.contains("-x   ") && u.contains("+x"), "{u}");
    }

    #[test]
    fn tidying_a_note_is_one_undo_step() {
        let mut w = ws(&[("A.md", "# A\ntext   \n* a\n")]);
        w.open_note(&"A.md".into());
        w.lint_active_note();
        assert_eq!(&*w.active_doc().expect("open").text(), "# A\n\ntext\n\n- a\n");
        w.run(Command::Undo);
        assert_eq!(&*w.active_doc().expect("open").text(), "# A\ntext   \n* a\n", "one undo restores it");
    }

    #[test]
    fn templates_are_never_tidied_by_hand_or_on_save() {
        let mut w = ws(&[("Templates/T.md", "# T\ntext   \n"), ("A.md", "a\n")]);
        let t = NotePath::new("Templates/T.md");
        w.open_note(&t);
        w.lint_active_note();
        assert_eq!(&*w.active_doc().expect("open").text(), "# T\ntext   \n");
        let mut p = (*w.switch_prefs()).clone();
        p.lint.on_save = true;
        assert!(w.save_switch_prefs(&p));
        w.active_doc_mut().expect("open").replace_minimally("# T\ntext   \nmore   \n");
        let id = w.active_doc().expect("open").id;
        assert!(w.save(id));
        assert_eq!(w.vault().expect("vault").read(&t).expect("read"), "# T\ntext   \nmore   \n");
    }

    #[test]
    fn a_note_that_is_not_utf8_is_not_rewritten() {
        let w = ws(&[("A.md", "a   \n")]);
        let vault = w.vault().expect("vault").clone();
        let bad = NotePath::new("Latin.md");
        let bytes = b"na\xEFve   \n";
        vault.storage().write_bytes_atomic(&bad, bytes).expect("write");
        let plan = plan_folder(&vault, "", &Options::default(), &HashSet::new(), &AtomicBool::new(false));
        assert!(plan.files.iter().all(|f| f.path != bad), "{plan:?}");
        assert!(plan.notes.iter().any(|(p, _)| *p == bad));
        let before = vault.read(&bad).expect("read");
        assert!(write_tidied(&vault, &bad, &before, "na\u{FFFD}ve\n", "dev", 1).is_err());
        assert_eq!(vault.storage().read_bytes(&bad).expect("bytes"), bytes);
        assert!(plan.files.iter().any(|f| f.path == NotePath::new("A.md")));
    }

    #[test]
    fn nothing_is_tidied_without_the_version_from_before() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (note, history) = (dir.path().join("A.md"), dir.path().join(".quire/history"));
        std::fs::write(&note, "a   \n").expect("write");
        std::fs::create_dir_all(dir.path().join(".quire")).expect("folder");
        std::fs::write(&history, "x").expect("write");
        let vault = Vault::open_local(dir.path()).expect("vault");
        let path = NotePath::new("A.md");
        let err = write_tidied(&vault, &path, "a   \n", "a\n", "dev", 5).expect_err("refused");
        assert!(err.contains("version from before couldn't be kept"), "{err}");
        assert_eq!(std::fs::read_to_string(&note).expect("read"), "a   \n");
        crate::history_ops::keep_or_tell(&vault, &path, "a\n", 5, None);
        assert!(vault.take_history_trouble().is_some_and(|t| t.contains("couldn't be kept in its history")));
        std::fs::remove_file(&history).expect("remove");
        assert_eq!(write_tidied(&vault, &path, "a   \n", "a\n", "dev", 5), Ok(true));
        assert_eq!(std::fs::read_to_string(&note).expect("read"), "a\n");
    }

    #[test]
    fn tidying_leaves_alone_notes_that_opt_out_or_are_excluded() {
        let o = Options { exclude: vec!["Private".into()], ..Options::default() };
        let p = NotePath::new("Private/A.md");
        assert_eq!(lint_text(&o, &p, "a   \n", false).text, "a   \n");
        let q = NotePath::new("B.md");
        assert_eq!(lint_text(&o, &q, "---\nlint: false\n---\na   \n", false).text, "---\nlint: false\n---\na   \n");
        assert_eq!(lint_text(&o, &q, "a   \n", false).text, "a\n");
    }

    #[test]
    fn options_are_kept_beside_the_vault_checks_keys() {
        let mut w = ws(&[]);
        let vault = w.vault().expect("vault").clone();
        std::fs::create_dir_all(std::env::temp_dir()).expect("tmp");
        let mut file = VaultPrefs::load(&vault);
        let mut raw: LintSection = file.section("lint");
        raw.other.insert("exclude".into(), toml::Value::Array(vec![toml::Value::String("Archive".into())]));
        file.set_section("lint", &raw).expect("set");
        file.save(&vault).expect("save");
        let o = Options { list_marker: linter::ListMarker::Star, ..Options::default() };
        assert!(w.set_lint_options(o.clone()));
        let again = VaultPrefs::load(&vault);
        let lint: LintSection = again.section("lint");
        assert_eq!(lint.format.list_marker, linter::ListMarker::Star);
        assert!(lint.other.contains_key("exclude"), "the vault check's keys stay");
        assert_eq!(read_prefs(&vault).lint, o);
    }

    #[test]
    fn a_folder_tidy_is_planned_applied_and_undone() {
        let mut w = ws(&[("N/A.md", "# A\ntext   \n"), ("N/B.md", "# B\n\nclean\n"), ("Other/C.md", "c   \n")]);
        let vault = w.vault().expect("vault").clone();
        let plan = plan_folder(&vault, "N", &Options::default(), &HashSet::new(), &AtomicBool::new(false));
        assert_eq!((plan.checked, plan.files.len()), (2, 1));
        assert_eq!(plan.files[0].after, "# A\n\ntext\n");
        w.lint_apply_begin("N");
        assert!(w.lint_apply_step(&plan.files, 10));
        assert_eq!(vault.read(&"N/A.md".into()).expect("read"), "# A\n\ntext\n");
        assert_eq!(vault.read(&"Other/C.md".into()).expect("read"), "c   \n", "other folders are untouched");
        let (id, _) = w.last_lint_batch().expect("a batch");
        assert_eq!(w.meta_undo(&id).restored, 1);
        assert_eq!(vault.read(&"N/A.md".into()).expect("read"), "# A\ntext   \n");
    }

    #[test]
    fn a_note_changed_since_the_plan_is_left_alone() {
        let mut w = ws(&[("A.md", "a   \n")]);
        let vault = w.vault().expect("vault").clone();
        let plan = plan_folder(&vault, "", &Options::default(), &HashSet::new(), &AtomicBool::new(false));
        vault.write(&"A.md".into(), "a   \nnew line\n").expect("write");
        w.lint_apply_begin("");
        assert!(w.lint_apply_step(&plan.files, 10));
        assert_eq!(vault.read(&"A.md".into()).expect("read"), "a   \nnew line\n");
    }

    #[test]
    fn home_lists_what_the_app_already_knows() {
        let mut w = ws(&[("A.md", "# A\n- [ ] ship it 📅 2000-01-01\nwords here\n"), ("B.md", "# B\n")]);
        w.open_note(&"A.md".into());
        w.track_recent();
        w.open_note(&"B.md".into());
        w.track_recent();
        w.index().flush();
        let home = HomeConfig { pinned: vec!["A.md".into(), "Gone.md".into()], ..HomeConfig::default() };
        assert!(w.set_home_config(home));
        let d = w.home_data();
        assert_eq!(d.recent.iter().map(|n| n.title.as_str()).collect::<Vec<_>>(), ["B", "A"], "newest first, the open note included");
        assert_eq!(d.pinned.len(), 1);
        assert_eq!(d.missing_pins, ["Gone.md"]);
        assert_eq!(d.overdue.len(), 1);
        assert_eq!((d.stats.notes, d.stats.open_tasks), (2, 1));
        assert!(Rc::ptr_eq(&d, &w.home_data()), "cached until something changes");
        assert!(w.random_note().is_some());
    }

    #[test]
    fn sections_are_checked() {
        let cfg = HomeConfig { sections: vec!["stats".into(), "nope".into(), "stats".into(), "recent".into()], ..HomeConfig::default() };
        assert_eq!(cfg.active_sections(), ["stats", "recent"]);
    }

    #[test]
    fn undoing_an_import_trashes_only_what_it_made() {
        let mut w = ws(&[("Keep.md", "# keep\n")]);
        let vault = w.vault().expect("vault").clone();
        let plan = quire_import::ImportPlan { notes: vec![quire_import::PlannedNote::new("N.md", "# N\n")], ..Default::default() };
        let (_, rec) = crate::import_run::run(
            &vault,
            &plan,
            "Imported",
            std::path::Path::new("x"),
            "dev",
            1_000,
            Some(&AtomicBool::new(false)),
            &mut |_| {},
        )
        .expect("run");
        w.reload_index();
        let undone = w.undo_import(&rec.id).expect("undone");
        assert_eq!(undone.trash.len(), 1);
        assert!(!vault.exists(&"Imported/N.md".into()));
        assert!(vault.exists(&"Keep.md".into()));
    }

    #[test]
    fn undo_keeps_a_note_with_unsaved_typing_and_its_tab() {
        let mut w = ws(&[]);
        let vault = w.vault().expect("vault").clone();
        let plan = quire_import::ImportPlan {
            notes: vec![quire_import::PlannedNote::new("N.md", "# N\n"), quire_import::PlannedNote::new("M.md", "# M\n")],
            ..Default::default()
        };
        let (_, rec) =
            crate::import_run::run(&vault, &plan, "Imported", std::path::Path::new("x"), "dev", 1_000, None, &mut |_| {}).expect("run");
        w.reload_index();
        w.open_note(&"Imported/M.md".into()).expect("opens");
        w.open_note(&"Imported/N.md".into()).expect("opens");
        w.insert_text("typed, not saved yet ");
        assert!(w.docs.iter().any(Document::is_dirty));
        let undone = w.undo_import(&rec.id).expect("undone");
        assert_eq!((undone.trash.len(), undone.edited.len()), (1, 1), "{undone:?}");
        assert!(vault.read(&"Imported/N.md".into()).unwrap().contains("typed, not saved yet"), "the typing reached the file");
        assert!(w.docs.iter().any(|d| d.path.as_ref().is_some_and(|p| p.as_str() == "Imported/N.md")), "its tab stays");
        assert!(!w.docs.iter().any(|d| d.path.as_ref().is_some_and(|p| p.as_str() == "Imported/M.md")), "the trashed note's tab closes");
    }
}
