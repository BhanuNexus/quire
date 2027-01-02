// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::cell::RefCell;
use std::rc::Rc;

use quire_base::dates::{self, Date};
use quire_vault::NotePath;
use serde::{Deserialize, Serialize};

use crate::bookmarks::{Bookmark, NamedBookmark};
use crate::workspace::Workspace;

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

fn home_titles(ix: &quire_index::Index, paths: impl Iterator<Item = NotePath>) -> Vec<HomeNote> {
    paths.filter_map(|p| Some(HomeNote { title: ix.get(&p)?.title.clone(), path: p })).collect()
}

pub(super) type StatsCache = RefCell<Option<(((u64, u64), Date), HomeStats)>>;
pub(super) type HomeCache = RefCell<Option<(HomeKey, Rc<HomeData>)>>;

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
pub(super) struct HomeKey {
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
                    let _ = quire_base::fs::write_atomic(p, json.as_bytes(), quire_base::fs::Options::STATE);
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
