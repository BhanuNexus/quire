// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_vault::{ContentHash, NotePath, Vault};
use serde::{Deserialize, Serialize};

use crate::actor::{Actor, Op, Other};
use crate::ids::{ProposalId, RunId};
use crate::origin::OriginRecord;

pub const LEDGER_DIR: &str = ".quire/agent/ledger";
pub const LEDGER_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub v: u32,
    pub at: i64,
    pub actor: Actor,
    pub op: Op,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<NotePath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<NotePath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<ContentHash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<ContentHash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snap_before: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snap_after: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<ProposalId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(flatten)]
    pub origin: OriginRecord,
    #[serde(flatten)]
    pub other: Other,
}

impl LedgerEntry {
    pub fn new(actor: Actor, op: Op, at: i64) -> Self {
        Self {
            v: LEDGER_VERSION,
            at,
            actor,
            op,
            path: None,
            to: None,
            before: None,
            after: None,
            snap_before: None,
            snap_after: None,
            proposal: None,
            run: None,
            bytes: None,
            batch: None,
            from: None,
            origin: OriginRecord::default(),
            other: Other::new(),
        }
    }

    #[must_use]
    pub fn path(mut self, p: &NotePath) -> Self {
        self.path = Some(p.clone());
        self
    }
}

#[derive(Debug, Clone, Default)]
pub struct LedgerQuery {
    pub since: Option<i64>,
    pub actor: Option<String>,
    pub run: Option<RunId>,
}

const READS_DIR: &str = ".quire/agent/reads";

#[derive(Clone)]
pub struct Ledger {
    vault: Vault,
    device: String,
}

pub(crate) type LogStamp = Vec<(NotePath, Option<std::time::SystemTime>)>;

fn parse_line(line: &str) -> Option<LedgerEntry> {
    serde_json::from_str::<LedgerEntry>(line).ok().filter(|e| e.v <= LEDGER_VERSION)
}

fn month_of(at_ms: i64) -> String {
    quire_base::dates::fmt_utc_ms(at_ms, "%Y-%m").unwrap_or_else(|| "1970-01".into())
}

pub(crate) fn month_file_name(month: &str, part: usize) -> String {
    if part == 1 { format!("{month}.jsonl") } else { format!("{month}.{part}.jsonl") }
}

pub(crate) fn month_and_part(file_name: &str) -> Option<(&str, usize)> {
    let stem = file_name.strip_suffix(".jsonl")?;
    let numbered = stem.split_once('.').and_then(|(month, part)| Some((month, part.parse().ok()?)));
    Some(numbered.unwrap_or((stem, 1)))
}

impl Ledger {
    pub fn new(vault: Vault, device: &str) -> Self {
        Self { vault, device: device.to_string() }
    }

    fn folder(&self) -> String {
        format!("{LEDGER_DIR}/{}", self.device)
    }

    fn reads_folder(&self) -> String {
        format!("{READS_DIR}/{}", self.device)
    }

    pub fn append(&self, entry: &LedgerEntry) -> Result<(), String> {
        let line = serde_json::to_string(entry).map_err(|e| e.to_string())?;
        let folder = if entry.op == Op::Read { self.reads_folder() } else { self.folder() };
        let file = NotePath::new(format!("{folder}/{}.jsonl", month_of(entry.at)));
        self.vault.storage().append_line(&file, &line).map_err(|e| e.to_string())
    }

    pub fn prune_reads(&self, before: i64, now_ms: i64) -> usize {
        self.drop_reads(&self.folder(), before, &month_of(now_ms)) + self.drop_reads(&self.reads_folder(), before, &month_of(now_ms))
    }

    pub(crate) fn erase_reads(&self, now_ms: i64) -> usize {
        let storage = self.vault.storage();
        let mut erased = self.drop_reads(&self.folder(), i64::MAX, &month_of(now_ms));
        for file in storage.list_under(&self.reads_folder()).unwrap_or_default() {
            let lines = storage.read(&file).map_or(0, |text| text.lines().count());
            if storage.remove(&file).is_ok() {
                erased += lines;
            }
        }
        erased
    }

    fn drop_reads(&self, folder: &str, before: i64, first_month_kept: &str) -> usize {
        let mut dropped = 0;
        for f in self.vault.storage().list_under(folder).unwrap_or_default() {
            if f.file_name().strip_suffix(".jsonl").is_none_or(|m| m >= first_month_kept) {
                continue;
            }
            let Ok(text) = self.vault.storage().read(&f) else { continue };
            let old_read = |l: &str| {
                serde_json::from_str::<serde_json::Value>(l).is_ok_and(|v| {
                    v.get("op").and_then(|o| o.as_str()) == Some("read")
                        && v.get("at").and_then(serde_json::Value::as_i64).is_some_and(|t| t < before)
                })
            };
            let kept: Vec<&str> = text.lines().filter(|l| !old_read(l)).collect();
            let n = text.lines().count() - kept.len();
            if n == 0 {
                continue;
            }
            let mut out = kept.join("\n");
            if !out.is_empty() {
                out.push('\n');
            }
            if self.vault.storage().write_atomic(&f, &out).is_ok() {
                dropped += n;
            }
        }
        dropped
    }

    pub(crate) fn read_from(&self, file: &NotePath, from: usize) -> Option<(Vec<LedgerEntry>, usize)> {
        let text = self.vault.storage().read(file).ok()?;
        let starts_on_a_line = from == 0 || text.as_bytes().get(from - 1) == Some(&b'\n');
        let end = text.rfind('\n').map_or(0, |i| i + 1);
        let rest = text.get(from..end).filter(|_| starts_on_a_line)?;
        Some((rest.lines().filter_map(parse_line).collect(), end))
    }

    pub(crate) fn stamp(&self) -> LogStamp {
        let mut files = self.vault.storage().list_under(&self.folder()).unwrap_or_default();
        files.sort();
        files.into_iter().map(|f| (f.clone(), self.vault.storage().modified(&f).ok())).collect()
    }

    pub fn read(&self, q: &LedgerQuery) -> Vec<LedgerEntry> {
        let mut all = Self::read_folder(&self.vault, &self.folder(), q);
        all.extend(self.read_reads(q));
        all.sort_by_key(|e| e.at);
        all
    }

    pub(crate) fn read_reads(&self, q: &LedgerQuery) -> Vec<LedgerEntry> {
        Self::read_folder(&self.vault, &self.reads_folder(), q)
    }

    pub(crate) fn read_folder(vault: &Vault, folder: &str, q: &LedgerQuery) -> Vec<LedgerEntry> {
        let since_month = q.since.map(month_of);
        let mut files = vault.storage().list_under(folder).unwrap_or_default();
        files.retain(|f| month_and_part(f.file_name()).is_some_and(|(m, _)| since_month.as_deref().is_none_or(|s| m >= s)));
        files.sort_by(|a, b| month_and_part(a.file_name()).cmp(&month_and_part(b.file_name())).then_with(|| a.cmp(b)));
        let mut out: Vec<LedgerEntry> = files
            .iter()
            .filter_map(|f| vault.storage().read(f).ok())
            .flat_map(|text| text.lines().filter_map(parse_line).collect::<Vec<_>>())
            .filter(|e| q.since.is_none_or(|s| e.at >= s))
            .filter(|e| q.actor.as_deref().is_none_or(|a| e.actor.id == a))
            .filter(|e| q.run.as_ref().is_none_or(|r| e.run.as_ref() == Some(r)))
            .collect();
        out.sort_by_key(|e| e.at);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actor::DAY_MS;

    #[test]
    fn appends_and_reads_back_across_months() {
        let v = Vault::in_memory(&[]);
        let l = Ledger::new(v.clone(), "d_1");
        let agent = Actor::agent("mcp:claude-code", "Claude Code", crate::Via::McpStdio, "d_1");
        let october_2026 = 1_793_000_000_000;
        let november_2026 = october_2026 + 10 * DAY_MS;
        let mut e = LedgerEntry::new(agent, Op::Write, october_2026).path(&"A.md".into());
        e.after = Some(ContentHash::of("x"));
        l.append(&e).unwrap();
        l.append(&LedgerEntry::new(Actor::human("d_1"), Op::Accept, november_2026)).unwrap();
        let file = NotePath::new(format!("{LEDGER_DIR}/d_1/{}.jsonl", month_of(november_2026)));
        v.storage().append_line(&file, r#"{"v":2,"at":1,"op":"teleport"}"#).unwrap();
        v.storage().append_line(&file, r#"{"v":1,"at":"#).unwrap();
        let all = l.read(&LedgerQuery::default());
        assert_eq!(all.len(), 2);
        assert_eq!(all[0], e);
        assert_eq!(l.read(&LedgerQuery { since: Some(november_2026), ..Default::default() }).len(), 1);
        assert_eq!(l.read(&LedgerQuery { actor: Some("mcp:claude-code".into()), ..Default::default() }).len(), 1);
        assert_eq!(v.storage().list_under(&format!("{LEDGER_DIR}/d_1")).unwrap().len(), 2, "one file per month");
        let line = v.storage().read(&NotePath::new(format!("{LEDGER_DIR}/d_1/{}.jsonl", month_of(october_2026)))).unwrap();
        assert!(line.starts_with(r#"{"v":1,"at":1793000000000,"actor":{"kind":"agent""#), "{line}");
        let agent = Actor::agent("mcp:x", "X", crate::Via::McpStdio, "d_1");
        l.append(&LedgerEntry::new(agent, Op::Read, october_2026 + 1).path(&"A.md".into())).unwrap();
        assert_eq!(l.prune_reads(october_2026 + 2, november_2026 + 40 * DAY_MS), 1);
        assert_eq!(l.read(&LedgerQuery::default()).len(), 2);
        assert_eq!(l.prune_reads(october_2026 + 2, october_2026 + 3), 0, "the current month is left alone");
    }
}
