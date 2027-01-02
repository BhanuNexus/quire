// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::io::{Read, Write};
use std::ops::Range;

use base64::Engine as _;
use quire_vault::{ContentHash, NotePath, Vault};
use serde::{Deserialize, Serialize};

use crate::actor::{Actor, DAY_MS, Other, SourceRef, Trust};
use crate::change::WriteError;
use crate::ids::{ProposalId, RunId};

pub const PROPOSALS_DIR: &str = ".quire/agent/proposals";
pub const PROPOSAL_FORMAT: u32 = 1;
pub const INLINE_BASE_LIMIT: usize = 64 * 1024;
const CLOCK_AHEAD_MS: i64 = 31 * DAY_MS;
const ARCHIVE_MONTHS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    Pending,
    Applied,
    PartiallyApplied,
    Rejected,
    Expired,
    Superseded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeOp {
    Edit,
    Create,
    Rename,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HunkAction {
    Accepted,
    Rejected,
    Edited,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeState {
    Applied,
    PartiallyApplied,
    Rejected,
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HunkDecision {
    pub hunk: String,
    pub action: HunkAction,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(flatten)]
    pub other: Other,
}

impl HunkDecision {
    pub fn device(&self) -> Option<&str> {
        self.other.get("device").and_then(serde_json::Value::as_str)
    }

    #[must_use]
    pub fn on_device(mut self, device: &str) -> Self {
        self.other.insert("device".into(), device.into());
        self
    }
}

impl ChangeState {
    pub const fn rank(self) -> u8 {
        match self {
            Self::Applied => 3,
            Self::PartiallyApplied => 2,
            Self::Rejected => 1,
            Self::Superseded => 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalChange {
    pub op: ChangeOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<NotePath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<NotePath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<NotePath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_links: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<ContentHash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_text_gz: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<HunkDecision>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decided: Vec<crate::review::DecidedContent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ChangeState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<crate::review::ReviewCache>,
    #[serde(flatten)]
    pub other: Other,
}

impl ProposalChange {
    fn blank(op: ChangeOp) -> Self {
        Self {
            op,
            path: None,
            from: None,
            to: None,
            update_links: None,
            base: None,
            base_text: None,
            base_text_gz: None,
            new_text: None,
            text: None,
            decisions: Vec::new(),
            decided: Vec::new(),
            state: None,
            review: None,
            other: Other::new(),
        }
    }

    pub fn edit(path: &NotePath, base_text: &str, new_text: &str) -> Self {
        let mut c = Self::blank(ChangeOp::Edit);
        c.path = Some(path.clone());
        c.set_base_text(base_text);
        c.new_text = Some(new_text.to_string());
        c
    }

    pub fn create(path: &NotePath, text: &str) -> Self {
        let mut c = Self::blank(ChangeOp::Create);
        c.path = Some(path.clone());
        c.text = Some(text.to_string());
        c
    }

    pub fn rename(from: &NotePath, to: &NotePath, update_links: bool) -> Self {
        let mut c = Self::blank(ChangeOp::Rename);
        c.from = Some(from.clone());
        c.to = Some(to.clone());
        c.update_links = Some(update_links);
        c
    }

    pub fn delete(path: &NotePath) -> Self {
        let mut c = Self::blank(ChangeOp::Delete);
        c.path = Some(path.clone());
        c
    }

    pub fn set_base_text(&mut self, text: &str) {
        self.base = Some(ContentHash::of(text));
        if text.len() > INLINE_BASE_LIMIT {
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            e.write_all(text.as_bytes()).expect("compressing into memory cannot fail");
            self.base_text_gz =
                Some(base64::engine::general_purpose::STANDARD.encode(e.finish().expect("compressing into memory cannot fail")));
            self.base_text = None;
        } else {
            self.base_text = Some(text.to_string());
            self.base_text_gz = None;
        }
    }

    pub fn base_text(&self) -> Option<String> {
        if let Some(t) = &self.base_text {
            return Some(t.clone());
        }
        let bytes = base64::engine::general_purpose::STANDARD.decode(self.base_text_gz.as_ref()?).ok()?;
        let mut out = String::new();
        flate2::read::GzDecoder::new(bytes.as_slice()).read_to_string(&mut out).ok()?;
        Some(out)
    }

    pub fn is_pending_create_of(&self, path: &NotePath) -> bool {
        self.state.is_none() && self.op == ChangeOp::Create && self.path.as_ref() == Some(path)
    }

    pub fn subject(&self) -> Option<&NotePath> {
        self.path.as_ref().or(self.from.as_ref())
    }

    pub fn paths(&self) -> Vec<NotePath> {
        [&self.path, &self.from, &self.to].into_iter().flatten().cloned().collect()
    }

    pub fn drop_rejected(&mut self) -> bool {
        use crate::review::{Choice, DecidedContent};
        let (Some(path), Some(new_text), Some(base)) = (self.path.clone(), self.new_text.clone(), self.base_text()) else { return false };
        if self.op != ChangeOp::Edit || self.state.is_some() {
            return false;
        }
        let rejected: Vec<&str> = self.decisions.iter().filter(|d| d.action == HunkAction::Rejected).map(|d| d.hunk.as_str()).collect();
        let turned_down: Vec<&DecidedContent> = self.decided.iter().filter(|d| d.action == HunkAction::Rejected).collect();
        if rejected.is_empty() && turned_down.is_empty() {
            return false;
        }
        let hunks = crate::review::hunks(&path, &base, &base, &new_text);
        let lines = crate::review::split_lines(&base);
        let keep = |h: &Hunk| {
            let (before, after) = crate::review::context_of(&lines, &h.range_in_current);
            let (b, a) = (before.as_deref(), after.as_deref());
            if rejected.contains(&h.id.as_str()) || turned_down.iter().any(|d| d.covers(h, b, a)) {
                return Choice::Reject;
            }
            let mut kept = h.new_lines.clone();
            let mut stripped = false;
            for d in &turned_down {
                let probe = Hunk { new_lines: kept.clone(), ..h.clone() };
                if let Some(l) = d.strip(&probe, b, a) {
                    kept = l;
                    stripped = true;
                }
            }
            if !stripped {
                Choice::Pending
            } else if kept == h.old_lines {
                Choice::Reject
            } else {
                Choice::Edit(kept.concat())
            }
        };
        let out = crate::review::apply(&base, &hunks, keep).new_text;
        if out == new_text {
            return false;
        }
        self.new_text = Some(out);
        self.review = None;
        true
    }

    pub fn state_by(&self) -> Option<(&str, i64)> {
        let dev = self.other.get("state_device")?.as_str()?;
        Some((dev, self.other.get("state_at").and_then(serde_json::Value::as_i64).unwrap_or_default()))
    }

    pub fn set_state(&mut self, state: ChangeState, device: &str, at: i64) {
        self.state = Some(state);
        self.other.insert("state_device".into(), device.into());
        self.other.insert("state_at".into(), at.into());
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    pub format: u32,
    pub id: ProposalId,
    pub created: i64,
    pub updated: i64,
    pub status: ProposalStatus,
    pub actor: Actor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    pub title: String,
    #[serde(default)]
    pub rationale: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SourceRef>,
    #[serde(default, skip_serializing_if = "is_trusted")]
    pub trust: Trust,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub untrusted_source: Option<String>,
    pub changes: Vec<ProposalChange>,
    #[serde(flatten)]
    pub other: Other,
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde's skip_serializing_if passes a reference")]
fn is_trusted(t: &Trust) -> bool {
    *t == Trust::Trusted
}

impl Proposal {
    pub fn origin(&self) -> Option<(&str, &str)> {
        let o = self.other.get("origin")?;
        Some((o.get("id")?.as_str()?, o.get("name").and_then(serde_json::Value::as_str).unwrap_or_default()))
    }

    pub fn pending_changes(&self) -> impl Iterator<Item = &ProposalChange> {
        self.changes.iter().filter(|c| c.state.is_none())
    }

    pub fn settled_status(&self) -> Option<ProposalStatus> {
        if self.changes.iter().any(|c| c.state.is_none()) {
            return None;
        }
        let has = |s: ChangeState| self.changes.iter().any(|c| c.state == Some(s));
        let all = |s: ChangeState| self.changes.iter().all(|c| c.state == Some(s));
        Some(if self.changes.is_empty() || all(ChangeState::Rejected) {
            ProposalStatus::Rejected
        } else if all(ChangeState::Applied) {
            ProposalStatus::Applied
        } else if all(ChangeState::Superseded) {
            ProposalStatus::Superseded
        } else if has(ChangeState::Applied) || has(ChangeState::PartiallyApplied) {
            ProposalStatus::PartiallyApplied
        } else if has(ChangeState::Rejected) {
            ProposalStatus::Rejected
        } else {
            ProposalStatus::Superseded
        })
    }

    pub fn summary(&self) -> ProposalSummary {
        ProposalSummary {
            id: self.id.clone(),
            status: self.status,
            title: self.title.clone(),
            actor: self.actor.clone(),
            run: self.run.clone(),
            files: self.changes.iter().flat_map(ProposalChange::paths).collect(),
            created: self.created,
            updated: self.updated,
            decided_hunks: self.changes.iter().map(|c| c.decisions.len()).sum(),
            pending_files: self.pending_changes().filter_map(ProposalChange::subject).cloned().collect(),
            untrusted_source: self.untrusted_source.clone(),
            from_device: self.origin().map(|(id, name)| (id.to_string(), name.to_string())),
            settled_by: self.settled_by().map(str::to_string),
        }
    }

    pub fn settled_by(&self) -> Option<&str> {
        self.other.get(crate::shared::SETTLED_BY)?.get("device")?.as_str()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalSummary {
    pub id: ProposalId,
    pub status: ProposalStatus,
    pub title: String,
    pub actor: Actor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    pub files: Vec<NotePath>,
    pub created: i64,
    pub updated: i64,
    pub decided_hunks: usize,
    #[serde(default)]
    pub pending_files: Vec<NotePath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub untrusted_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_device: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_by: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ProposalFilter {
    pub status: Option<ProposalStatus>,
    pub actor: Option<String>,
    pub path: Option<NotePath>,
}

impl ProposalFilter {
    pub fn pending() -> Self {
        Self { status: Some(ProposalStatus::Pending), ..Self::default() }
    }

    pub fn matches(&self, p: &ProposalSummary) -> bool {
        self.status.is_none_or(|s| s == p.status)
            && self.actor.as_deref().is_none_or(|a| p.actor.id == a)
            && self.path.as_ref().is_none_or(|path| p.files.contains(path))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub id: String,
    pub range_in_current: Range<u32>,
    pub old_lines: Vec<String>,
    pub new_lines: Vec<String>,
    pub base_lines: Vec<String>,
    pub conflict: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Review {
    pub hunks: Vec<Hunk>,
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decided {
    pub text: String,
    pub status: ProposalStatus,
    pub pending: usize,
    pub accepted: usize,
    pub rejected: usize,
    pub updated: i64,
}

#[derive(Clone)]
pub struct ProposalStore {
    vault: Vault,
}

impl ProposalStore {
    pub fn new(vault: Vault) -> Self {
        Self { vault }
    }

    fn file(id: &ProposalId) -> NotePath {
        NotePath::new(format!("{PROPOSALS_DIR}/{id}.json"))
    }

    fn format_on_disk(&self, id: &ProposalId) -> Option<u64> {
        let bytes = self.vault.storage().read_bytes(&Self::file(id)).ok()?;
        serde_json::from_slice::<serde_json::Value>(&bytes).ok()?.get("format")?.as_u64()
    }

    pub fn save(&self, p: &Proposal) -> Result<(), WriteError> {
        if self.format_on_disk(&p.id).is_some_and(|f| f > u64::from(PROPOSAL_FORMAT)) {
            return Err(WriteError::Io(format!("proposal {} was made by a newer Quire", p.id)));
        }
        let bytes = serde_json::to_vec_pretty(p).map_err(|e| WriteError::Io(e.to_string()))?;
        self.vault.storage().write_bytes_atomic(&Self::file(&p.id), &bytes)?;
        Ok(())
    }

    pub fn load(&self, id: &ProposalId) -> Option<Proposal> {
        let bytes = self.vault.storage().read_bytes(&Self::file(id)).ok()?;
        let p: Proposal = serde_json::from_slice(&bytes).ok()?;
        (p.format <= PROPOSAL_FORMAT).then_some(p)
    }

    pub fn list(&self) -> Vec<Proposal> {
        let mut v: Vec<Proposal> = self
            .vault
            .storage()
            .list_under(PROPOSALS_DIR)
            .unwrap_or_default()
            .iter()
            .filter_map(|f| ProposalId::parse(f.file_name().strip_suffix(".json")?))
            .filter_map(|id| self.load(&id))
            .collect();
        v.sort_by(|a, b| a.created.cmp(&b.created).then_with(|| a.id.cmp(&b.id)));
        v
    }

    pub fn save_if(&self, p: &Proposal, seen: i64) -> Result<bool, WriteError> {
        match self.load(&p.id) {
            Some(on_disk) if on_disk.updated != seen => Ok(false),
            None if self.vault.storage().exists(&Self::file(&p.id)) => Err(WriteError::Io(format!("proposal {} can't be read", p.id))),
            _ => self.save(p).map(|()| true),
        }
    }

    fn archive_file(id: &ProposalId, updated: i64) -> NotePath {
        let month = quire_base::dates::fmt_utc_ms(updated, "%Y-%m").unwrap_or_else(|| "1970-01".into());
        NotePath::new(format!("{PROPOSALS_DIR}/archive/{month}/{id}.json"))
    }

    pub fn archive(&self, id: &ProposalId) -> Result<(), WriteError> {
        let Some(p) = self.load(id) else { return Err(WriteError::NotFound { path: Self::file(id) }) };
        let dest = Self::archive_file(id, p.updated);
        let bytes = self.vault.storage().read_bytes(&Self::file(id))?;
        self.vault.storage().write_bytes_atomic(&dest, &bytes)?;
        self.vault.storage().remove(&Self::file(id))?;
        Ok(())
    }

    fn archive_files(&self, now_ms: i64) -> Vec<NotePath> {
        let now = quire_base::dates::utc_from_ms(now_ms.saturating_add(CLOCK_AHEAD_MS)).unwrap_or(quire_base::dates::EPOCH);
        let mut out = Vec::new();
        let (mut y, mut m) = (i32::from(now.year()), i32::from(now.month()));
        for _ in 0..ARCHIVE_MONTHS {
            out.extend(self.vault.storage().list_under(&format!("{PROPOSALS_DIR}/archive/{y:04}-{m:02}")).unwrap_or_default());
            if m == 1 {
                (y, m) = (y - 1, 12);
            } else {
                m -= 1;
            }
        }
        out
    }

    pub fn archived(&self, now_ms: i64) -> Vec<Proposal> {
        let mut v: Vec<Proposal> = self
            .archive_files(now_ms)
            .iter()
            .filter_map(|f| {
                let bytes = self.vault.storage().read_bytes(f).ok()?;
                let p: Proposal = serde_json::from_slice(&bytes).ok()?;
                (p.format <= PROPOSAL_FORMAT).then_some(p)
            })
            .collect();
        v.sort_by_key(|p| std::cmp::Reverse((p.updated, p.created)));
        v
    }

    pub fn save_archived(&self, p: &Proposal) -> Result<(), WriteError> {
        let file = Self::archive_file(&p.id, p.updated);
        let on_disk = self.vault.storage().read_bytes(&file).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
        if on_disk.and_then(|v| v.get("format").and_then(serde_json::Value::as_u64)).is_none_or(|f| f > u64::from(PROPOSAL_FORMAT)) {
            return Err(WriteError::NotFound { path: file });
        }
        let bytes = serde_json::to_vec_pretty(p).map_err(|e| WriteError::Io(e.to_string()))?;
        self.vault.storage().write_bytes_atomic(&file, &bytes)?;
        Ok(())
    }

    pub fn remove_archived(&self, p: &Proposal) -> Result<(), WriteError> {
        Ok(self.vault.storage().remove(&Self::archive_file(&p.id, p.updated))?)
    }

    pub fn restore(&self, id: &ProposalId, now: i64) -> Result<(), WriteError> {
        let Some(mut p) = self.archived(now).into_iter().find(|p| &p.id == id) else {
            return Err(WriteError::NotFound { path: Self::file(id) });
        };
        let old = Self::archive_file(id, p.updated);
        p.status = ProposalStatus::Pending;
        p.updated = now;
        for c in &mut p.changes {
            if c.state == Some(ChangeState::Superseded) {
                c.state = None;
            }
        }
        self.save(&p)?;
        #[expect(
            clippy::let_underscore_must_use,
            reason = "a copy left in the archive only lists it there too; the waiting one is the one acted on"
        )]
        let _ = self.vault.storage().remove(&old);
        Ok(())
    }

    pub fn purge_archive(&self, before: i64, now_ms: i64) -> usize {
        let mut n = 0;
        for f in self.archive_files(now_ms) {
            let old = self
                .vault
                .storage()
                .read_bytes(&f)
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .and_then(|v| Some((v.get("updated")?.as_i64()?, v.get("format")?.as_u64()?)))
                .is_some_and(|(u, fmt)| u < before && fmt <= u64::from(PROPOSAL_FORMAT));
            if old && self.vault.storage().remove(&f).is_ok() {
                n += 1;
            }
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Via;

    fn sample(id: &ProposalId) -> Proposal {
        Proposal {
            format: 1,
            id: id.clone(),
            created: 1_793_000_000_000,
            updated: 1_793_000_000_000,
            status: ProposalStatus::Pending,
            actor: Actor::agent("mcp:claude-code", "Claude Code", Via::McpStdio, "d_1"),
            run: None,
            title: "Add undo details".into(),
            rationale: "because".into(),
            sources: vec![SourceRef::uri("quire://note/raw/paper.md")],
            trust: Trust::Trusted,
            untrusted_source: None,
            changes: vec![
                ProposalChange::edit(&"Rope Notes.md".into(), "# Rope\n", "# Rope\nUndo is cheap.\n"),
                ProposalChange::create(&"wiki/Ropes.md".into(), "# Ropes\n"),
                ProposalChange::rename(&"A.md".into(), &"B.md".into(), true),
                ProposalChange::delete(&"Old.md".into()),
            ],
            other: Other::new(),
        }
    }

    #[test]
    fn file_format_round_trips_and_keeps_unknown_fields() {
        let v = Vault::in_memory(&[]);
        let store = ProposalStore::new(v.clone());
        let id = ProposalId::new(1_793_000_000_000);
        store.save(&sample(&id)).unwrap();
        let path = NotePath::new(format!("{PROPOSALS_DIR}/{id}.json"));
        let mut json: serde_json::Value = serde_json::from_slice(&v.storage().read_bytes(&path).unwrap()).unwrap();
        assert_eq!(json["changes"][0]["op"], "edit");
        assert_eq!(json["changes"][0]["base"], ContentHash::of("# Rope\n").as_str());
        assert_eq!(json["changes"][2], serde_json::json!({"op": "rename", "from": "A.md", "to": "B.md", "update_links": true}));
        assert_eq!(json["actor"]["via"], "mcp-stdio");
        json["reviewer_note"] = "keep me".into();
        json["changes"][1]["template"] = "concept".into();
        v.storage().write_bytes_atomic(&path, &serde_json::to_vec(&json).unwrap()).unwrap();
        let mut p = store.load(&id).unwrap();
        p.status = ProposalStatus::Rejected;
        store.save(&p).unwrap();
        let back: serde_json::Value = serde_json::from_slice(&v.storage().read_bytes(&path).unwrap()).unwrap();
        assert_eq!(back["reviewer_note"], "keep me");
        assert_eq!(back["changes"][1]["template"], "concept");
        assert_eq!(back["status"], "rejected");
        json["format"] = 2.into();
        v.storage().write_bytes_atomic(&path, &serde_json::to_vec(&json).unwrap()).unwrap();
        assert_eq!(store.list(), []);
        assert!(store.save(&p).is_err());
    }

    #[test]
    fn large_bases_are_compressed() {
        let big = "line of text\n".repeat(10_000);
        let c = ProposalChange::edit(&"Big.md".into(), &big, "x");
        assert!(c.base_text.is_none() && c.base_text_gz.is_some());
        assert_eq!(c.base_text().as_deref(), Some(big.as_str()));
        assert_eq!(c.base, Some(ContentHash::of(&big)));
    }

    #[test]
    fn lists_filters_and_archives() {
        let v = Vault::in_memory(&[]);
        let store = ProposalStore::new(v);
        let (a, b) = (ProposalId::new(1), ProposalId::new(2));
        store.save(&sample(&a)).unwrap();
        let mut pb = sample(&b);
        pb.created = 2;
        pb.status = ProposalStatus::Applied;
        store.save(&pb).unwrap();
        let all = store.list();
        assert_eq!(all.len(), 2);
        let pending: Vec<_> = all.iter().map(Proposal::summary).filter(|s| ProposalFilter::pending().matches(s)).collect();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].files.len(), 5);
        let by_path = ProposalFilter { path: Some("Old.md".into()), ..Default::default() };
        assert!(by_path.matches(&pending[0]));
        store.archive(&b).unwrap();
        assert_eq!(store.list().len(), 1);
        assert!(store.load(&b).is_none());
    }
}
