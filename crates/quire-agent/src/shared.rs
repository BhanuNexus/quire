// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};

use base64::Engine as _;
use quire_vault::{ContentHash, NotePath, VaultError};
use serde::{Deserialize, Serialize};

use crate::actor::{DAY_MS, Op, Other};
use crate::ids::ProposalId;
use crate::ledger::{LEDGER_DIR, LedgerEntry, LedgerQuery, month_and_part, month_file_name};
use crate::proposal::{ChangeOp, ChangeState, HunkAction, HunkDecision, PROPOSAL_FORMAT, Proposal, ProposalStatus, ProposalStore};
use crate::review::DecidedContent;
use crate::store::AgentStore;

pub const SHARED_AGENT_DIR: &str = ".quire/shared/agent";
pub(crate) const DEVICES_DIR: &str = ".quire/shared/agent/devices";
pub(crate) const PROPOSALS_DIR: &str = ".quire/shared/agent/proposals";
pub(crate) const DECISIONS_DIR: &str = ".quire/shared/agent/decisions";
pub const SHARED_LEDGER_DIR: &str = ".quire/shared/agent/ledger";
pub(crate) const TEXTS_DIR: &str = ".quire/shared/agent/texts";
pub(crate) const SENT_DECISIONS_DIR: &str = ".quire/agent/sent-decisions";
pub const SHARED_FORMAT: u32 = 1;

pub const PACK_ABOVE: usize = 256 * 1024;
pub const MAX_FILE: usize = 4 * 1024 * 1024;
pub(crate) const LOG_PART: usize = 256 * 1024;
pub const MAX_TEXT: usize = 256 * 1024;
pub const KEEP_RESOLVED_MS: i64 = 30 * DAY_MS;
const SHARE_TEXTS_MS: i64 = 35 * DAY_MS;
const MAX_UNPACKED: u64 = 64 * 1024 * 1024;
const DEVICE_ID_MAX_CHARS: usize = 64;
const DEVICE_NAME_MAX_CHARS: usize = 64;
const SHORT_DEVICE_ID_CHARS: usize = 10;

pub fn valid_device(id: &str) -> bool {
    !id.is_empty() && id.len() <= DEVICE_ID_MAX_CHARS && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

pub(crate) fn month_of(at_ms: i64) -> String {
    quire_base::dates::fmt_utc_ms(at_ms, "%Y-%m").unwrap_or_else(|| "1970-01".into())
}

fn recent_months(now_ms: i64, n: usize) -> Vec<String> {
    let now = quire_base::dates::utc_from_ms(now_ms).unwrap_or(quire_base::dates::EPOCH);
    let (mut y, mut m) = (i32::from(now.year()), i32::from(now.month()));
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(format!("{y:04}-{m:02}"));
        if m == 1 {
            (y, m) = (y - 1, 12);
        } else {
            m -= 1;
        }
    }
    out
}

pub(crate) fn gzip_b64(bytes: &[u8]) -> String {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(bytes).expect("compressing into memory cannot fail");
    base64::engine::general_purpose::STANDARD.encode(e.finish().expect("compressing into memory cannot fail"))
}

fn gunzip_b64(s: &str) -> Option<Vec<u8>> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(s).ok()?;
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(bytes.as_slice()).take(MAX_UNPACKED).read_to_end(&mut out).ok()?;
    Some(out)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DeviceFile {
    format: u32,
    id: String,
    #[serde(default)]
    name: String,
    #[serde(flatten)]
    other: Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SharedHunk {
    path: NotePath,
    hunk: String,
    action: HunkAction,
    at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SharedDecided {
    path: NotePath,
    #[serde(flatten)]
    content: DecidedContent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SharedState {
    path: NotePath,
    op: ChangeOp,
    state: ChangeState,
    at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DecisionsFile {
    format: u32,
    proposal: ProposalId,
    device: String,
    updated: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    hunks: Vec<SharedHunk>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    decided: Vec<SharedDecided>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    changes: Vec<SharedState>,
    #[serde(flatten)]
    other: Other,
}

impl DecisionsFile {
    fn is_empty(&self) -> bool {
        self.hunks.is_empty() && self.decided.is_empty() && self.changes.is_empty()
    }

    fn absorb(&mut self, other: Self) -> bool {
        let n = self.hunks.len() + self.decided.len() + self.changes.len();
        for h in other.hunks {
            if !self.hunks.contains(&h) {
                self.hunks.push(h);
            }
        }
        for d in other.decided {
            if !self.decided.contains(&d) {
                self.decided.push(d);
            }
        }
        for c in other.changes {
            if !self.changes.contains(&c) {
                self.changes.push(c);
            }
        }
        self.updated = self.updated.max(other.updated);
        n != self.hunks.len() + self.decided.len() + self.changes.len()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TextLine {
    v: u32,
    hash: ContentHash,
    gz: String,
}

struct TextPart {
    number: usize,
    text: String,
    grew: bool,
}

fn add_text_line(parts: &mut Vec<TextPart>, line: &str) -> bool {
    let line_end = 1;
    let month_size: usize = parts.iter().map(|p| p.text.len()).sum();
    if month_size + line.len() + line_end > MAX_FILE {
        return false;
    }
    if parts.last().is_none_or(|p| p.text.len() + line.len() + line_end > LOG_PART) {
        let number = parts.last().map_or(1, |p| p.number + 1);
        parts.push(TextPart { number, text: String::new(), grew: false });
    }
    let last = parts.last_mut().expect("just pushed");
    last.text.push_str(line);
    last.text.push('\n');
    last.grew = true;
    true
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub added: usize,
    pub updated: usize,
    pub decided: usize,
    pub settled: usize,
}

impl ImportReport {
    pub const fn changed_anything(&self) -> bool {
        self.added + self.updated + self.decided + self.settled > 0
    }
}

fn line_to_share(line: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    if value.get("op").and_then(|o| o.as_str()) == Some("read") {
        return None;
    }
    let names_sources = value.get("sources").is_some();
    match serde_json::from_value::<LedgerEntry>(value) {
        Ok(mut entry) if names_sources => {
            entry.origin.forget_unused_reads();
            serde_json::to_string(&entry).ok()
        }
        _ => Some(line.to_string()),
    }
}

fn is_from_before_small_parts(first_part: &[u8]) -> bool {
    let holds_more_than_one_line = first_part.strip_suffix(b"\n").is_some_and(|lines| lines.contains(&b'\n'));
    first_part.len() > LOG_PART && holds_more_than_one_line
}

fn parts_of_about(part_size: usize, lines: &[String]) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for line in lines.iter().filter(|l| l.len() < MAX_FILE) {
        match parts.last_mut().filter(|p| p.len() + line.len() < part_size) {
            Some(part) => part.push_str(line),
            None => parts.push(line.clone()),
        }
        parts.last_mut().expect("just pushed").push('\n');
    }
    parts
}

pub(crate) fn other_devices(vault: &quire_vault::Vault, me: &str) -> Vec<String> {
    vault
        .storage()
        .list_under(DEVICES_DIR)
        .unwrap_or_default()
        .iter()
        .filter_map(|f| f.file_name().strip_suffix(".json").map(str::to_string))
        .filter(|id| valid_device(id) && id != me)
        .collect()
}

fn body_hash(p: &Proposal) -> ContentHash {
    let changes: Vec<serde_json::Value> = p
        .changes
        .iter()
        .map(|c| serde_json::json!([c.op, c.path, c.from, c.to, c.update_links, c.base, c.base_text, c.base_text_gz, c.new_text, c.text]))
        .collect();
    let v = serde_json::json!([p.status, p.title, p.rationale, p.sources, p.trust, changes]);
    ContentHash::of(&v.to_string())
}

fn change_mut<'a>(p: &'a mut Proposal, path: &NotePath, op: Option<ChangeOp>) -> Option<&'a mut crate::proposal::ProposalChange> {
    p.changes
        .iter_mut()
        .find(|c| c.subject() == Some(path) && op.is_none_or(|o| o == c.op || (o == ChangeOp::Create && c.op == ChangeOp::Edit)))
}

fn same_decision(a: &HunkDecision, b: &HunkDecision) -> bool {
    a.hunk == b.hunk && a.action == b.action && a.at == b.at && a.device() == b.device()
}

impl AgentStore {
    fn put(&self, path: &NotePath, bytes: &[u8]) -> bool {
        let st = self.vault().storage();
        if st.read_bytes(path).ok().as_deref() == Some(bytes) {
            return false;
        }
        st.write_bytes_atomic(path, bytes).is_ok()
    }

    fn prune(&self, folder: &str, keep: &BTreeSet<String>) {
        let st = self.vault().storage();
        for f in st.list_under(folder).unwrap_or_default() {
            if !keep.contains(f.file_name()) {
                #[expect(clippy::let_underscore_must_use, reason = "a stale shared file, removed again on the next export")]
                let _ = st.remove(&f);
            }
        }
    }

    fn recent_proposals(&self) -> Vec<(Proposal, bool)> {
        let store = ProposalStore::new(self.vault().clone());
        let now = self.now_ms();
        let mut v: Vec<(Proposal, bool)> = store.list().into_iter().map(|p| (p, false)).collect();
        v.extend(store.archived(now).into_iter().filter(|p| now - p.updated <= KEEP_RESOLVED_MS).map(|p| (p, true)));
        v
    }

    fn made_here(&self, p: &Proposal) -> bool {
        p.origin().is_none_or(|(id, _)| id == self.device().id)
    }

    pub fn export_shared(&self) -> usize {
        let me = self.device().id.clone();
        if !valid_device(&me) {
            return 0;
        }
        let mut n = 0;
        let st = self.vault().storage();
        let ignore = NotePath::new(format!("{SHARED_AGENT_DIR}/.gitignore"));
        if !st.exists(&ignore) {
            #[expect(clippy::let_underscore_must_use, reason = "tried again on every export; sharing works without it")]
            let _ = st.write_atomic(&ignore, "# Quire: review history shared through Quire Sync. Not for git.\n*\n");
        }
        let dev = DeviceFile { format: SHARED_FORMAT, id: me.clone(), name: self.device().name.clone(), other: Other::new() };
        if let Ok(bytes) = serde_json::to_vec_pretty(&dev) {
            n += usize::from(self.put(&NotePath::new(format!("{DEVICES_DIR}/{me}.json")), &bytes));
        }
        let recent = self.recent_proposals();
        n += self.export_proposals(&me, &recent);
        n += self.export_decisions(&me, &recent);
        n += self.export_ledger(&me);
        n += self.export_texts(&me);
        n
    }

    fn export_proposals(&self, me: &str, recent: &[(Proposal, bool)]) -> usize {
        let folder = format!("{PROPOSALS_DIR}/{me}");
        let mut keep = BTreeSet::new();
        let mut n = 0;
        for (p, _) in recent.iter().filter(|(p, _)| self.made_here(p)) {
            let mut out = p.clone();
            for c in &mut out.changes {
                c.review = None;
            }
            out.other.insert("origin".into(), serde_json::json!({"id": me, "name": self.device().name}));
            let Ok(mut bytes) = serde_json::to_vec(&out) else { continue };
            if bytes.len() > PACK_ABOVE {
                let packed = serde_json::json!({
                    "format": PROPOSAL_FORMAT, "id": out.id, "updated": out.updated, "status": out.status,
                    "origin": {"id": me}, "packed": gzip_b64(&bytes),
                });
                bytes = packed.to_string().into_bytes();
            }
            if bytes.len() > MAX_FILE {
                continue;
            }
            let name = format!("{}.json", p.id);
            n += usize::from(self.put(&NotePath::new(format!("{folder}/{name}")), &bytes));
            keep.insert(name);
        }
        self.prune(&folder, &keep);
        n
    }

    fn export_decisions(&self, me: &str, recent: &[(Proposal, bool)]) -> usize {
        let folder = format!("{DECISIONS_DIR}/{me}");
        let st = self.vault().storage();
        let now = self.now_ms();
        let mut keep = BTreeSet::new();
        let mut n = 0;
        for (p, _) in recent {
            let here = self.made_here(p);
            let mine = |dev: Option<&str>| dev.map_or(here, |d| d == me);
            let mut f = DecisionsFile {
                format: SHARED_FORMAT,
                proposal: p.id.clone(),
                device: me.to_string(),
                updated: 0,
                hunks: Vec::new(),
                decided: Vec::new(),
                changes: Vec::new(),
                other: Other::new(),
            };
            for c in &p.changes {
                let Some(path) = c.subject().cloned() else { continue };
                for d in c.decisions.iter().filter(|d| mine(d.device())) {
                    f.hunks.push(SharedHunk { path: path.clone(), hunk: d.hunk.clone(), action: d.action, at: d.at, text: d.text.clone() });
                    f.updated = f.updated.max(d.at);
                }
                for d in c.decided.iter().filter(|d| mine(d.device.as_deref())) {
                    let mut content = d.clone();
                    content.device = Some(me.to_string());
                    f.decided.push(SharedDecided { path: path.clone(), content });
                }
                if let Some(state) = c.state
                    && mine(c.state_by().map(|(d, _)| d))
                {
                    let at = c.state_by().map_or(p.updated, |(_, at)| at);
                    f.changes.push(SharedState { path, op: c.op, state, at });
                    f.updated = f.updated.max(at);
                }
            }
            let name = format!("{}.json", p.id);
            let file = NotePath::new(format!("{folder}/{name}"));
            let sent = NotePath::new(format!("{SENT_DECISIONS_DIR}/{name}"));
            let earlier = st.read_bytes(&sent).ok().or_else(|| st.read_bytes(&file).ok());
            if let Some(old) =
                earlier.and_then(|b| serde_json::from_slice::<DecisionsFile>(&b).ok()).filter(|o| o.device == me && o.proposal == p.id)
            {
                f.absorb(old);
            }
            if f.is_empty() {
                continue;
            }
            keep.insert(name);
            if let Ok(bytes) = serde_json::to_vec(&f)
                && bytes.len() <= MAX_FILE
            {
                n += usize::from(self.put(&file, &bytes));
                self.put(&sent, &bytes);
            }
        }
        for f in st.list_under(&folder).unwrap_or_default() {
            if keep.contains(f.file_name()) {
                continue;
            }
            let recent_file = st
                .read_bytes(&f)
                .ok()
                .and_then(|b| serde_json::from_slice::<DecisionsFile>(&b).ok())
                .is_some_and(|d| now - d.updated <= KEEP_RESOLVED_MS);
            if !recent_file {
                #[expect(clippy::let_underscore_must_use, reason = "an old decisions file, removed again on the next pass")]
                let _ = st.remove(&f);
                #[expect(clippy::let_underscore_must_use, reason = "an old decisions file, removed again on the next pass")]
                let _ = st.remove(&NotePath::new(format!("{SENT_DECISIONS_DIR}/{}", f.file_name())));
            }
        }
        n
    }

    fn export_ledger(&self, me: &str) -> usize {
        let st = self.vault().storage();
        let folder = format!("{SHARED_LEDGER_DIR}/{me}");
        let mut keep = BTreeSet::new();
        let mut n = 0;
        for file in st.list_under(&format!("{LEDGER_DIR}/{me}")).unwrap_or_default() {
            let Some(month) = file.file_name().strip_suffix(".jsonl") else { continue };
            match self.ledger_parts(&file, &NotePath::new(format!("{folder}/{}", month_file_name(month, 1)))) {
                Ok(parts) => {
                    for (i, part) in parts.into_iter().enumerate() {
                        let name = month_file_name(month, i + 1);
                        n += usize::from(self.put(&NotePath::new(format!("{folder}/{name}")), part.as_bytes()));
                        keep.insert(name);
                    }
                }
                Err(e) => {
                    self.tell_month_not_shared(SHARED_LEDGER_DIR, month, &e);
                    keep.extend(self.shared_parts(&folder, month).iter().map(|(_, f)| f.file_name().to_string()));
                }
            }
        }
        self.prune(&folder, &keep);
        n
    }

    fn ledger_parts(&self, file: &NotePath, first_shared_part: &NotePath) -> Result<Vec<String>, VaultError> {
        let st = self.vault().storage();
        let lines: Vec<String> = st.read(file)?.lines().filter_map(line_to_share).collect();
        let part_size = match st.read_bytes(first_shared_part) {
            Ok(first) if is_from_before_small_parts(&first) => MAX_FILE,
            Ok(_) | Err(VaultError::NotFound(_)) => LOG_PART,
            Err(e) => return Err(e),
        };
        Ok(parts_of_about(part_size, &lines))
    }

    fn shared_parts(&self, folder: &str, month: &str) -> Vec<(usize, NotePath)> {
        let files = self.vault().storage().list_under(folder).unwrap_or_default();
        let mut parts: Vec<(usize, NotePath)> = files
            .into_iter()
            .filter_map(|f| month_and_part(f.file_name()).filter(|(m, _)| *m == month).map(|(_, number)| number).map(|number| (number, f)))
            .collect();
        parts.sort();
        parts
    }

    fn read_text_parts(&self, folder: &str, month: &str) -> Result<Vec<TextPart>, VaultError> {
        let read = |(number, file): (usize, NotePath)| Ok(TextPart { number, text: self.vault().storage().read(&file)?, grew: false });
        self.shared_parts(folder, month).into_iter().map(read).collect()
    }

    fn tell_month_not_shared(&self, folder: &str, month: &str, e: &VaultError) {
        self.vault().tell_once(&NotePath::new(folder), || {
            format!(
                "Quire couldn't read its review history of {month} to share it ({e}). Your other devices keep what they \
                 have of it, and Quire tries again at the next sync; check that the vault's .quire folder can be read."
            )
        });
    }

    fn export_texts(&self, me: &str) -> usize {
        let folder = format!("{TEXTS_DIR}/{me}");
        let now = self.now_ms();
        let mut months: BTreeMap<String, Vec<TextPart>> = BTreeMap::new();
        let mut have: BTreeSet<ContentHash> = BTreeSet::new();
        let mut keep = BTreeSet::new();
        for m in recent_months(now, 2) {
            match self.read_text_parts(&folder, &m) {
                Ok(parts) => {
                    let lines = parts.iter().flat_map(|p| p.text.lines());
                    have.extend(lines.filter_map(|l| serde_json::from_str::<TextLine>(l).ok()).map(|t| t.hash));
                    months.insert(m, parts);
                }
                Err(e) => {
                    self.tell_month_not_shared(TEXTS_DIR, &m, &e);
                    keep.extend(self.shared_parts(&folder, &m).iter().map(|(_, f)| f.file_name().to_string()));
                }
            }
        }
        let since = now - SHARE_TEXTS_MS;
        for e in self.ledger().read(&LedgerQuery { since: Some(since), ..LedgerQuery::default() }) {
            if !matches!(e.op, Op::Write | Op::Create | Op::Delete | Op::Revert | Op::Accept | Op::Observe) {
                continue;
            }
            let Some(path) = e.path.clone() else { continue };
            let Some(parts) = months.get_mut(&month_of(e.at)) else { continue };
            for (snap, hash) in [(e.snap_before, e.before.clone()), (e.snap_after, e.after)] {
                let (Some(snap), Some(hash)) = (snap, hash) else { continue };
                if have.contains(&hash) {
                    continue;
                }
                let Some(s) = self.vault().history(&path).into_iter().find(|s| s.at_ms == snap) else { continue };
                let Ok(text) = self.vault().read_snapshot(&s) else { continue };
                if text.len() > MAX_TEXT || ContentHash::of(&text) != hash {
                    continue;
                }
                let line = serde_json::to_string(&TextLine { v: 1, hash: hash.clone(), gz: gzip_b64(text.as_bytes()) }).unwrap_or_default();
                if add_text_line(parts, &line) {
                    have.insert(hash);
                }
            }
        }
        let mut n = 0;
        for (m, parts) in &months {
            for part in parts.iter().filter(|p| !p.text.is_empty()) {
                let name = month_file_name(m, part.number);
                if part.grew {
                    n += usize::from(self.put(&NotePath::new(format!("{folder}/{name}")), part.text.as_bytes()));
                }
                keep.insert(name);
            }
        }
        self.prune(&folder, &keep);
        n
    }

    pub fn device_names(&self) -> BTreeMap<String, String> {
        let st = self.vault().storage();
        let mut out: BTreeMap<String, String> = st
            .list_under(DEVICES_DIR)
            .unwrap_or_default()
            .iter()
            .filter_map(|f| {
                let d = serde_json::from_slice::<DeviceFile>(&st.read_bytes(f).ok()?).ok()?;
                (f.file_name().strip_suffix(".json") == Some(d.id.as_str())).then_some(d)
            })
            .filter(|d| d.format <= SHARED_FORMAT && valid_device(&d.id) && d.id != self.device().id)
            .map(|d| (d.id, clean_name(&d.name)))
            .filter(|(_, name)| !name.is_empty())
            .collect();
        out.insert(self.device().id.clone(), self.device().name.clone());
        out
    }

    pub fn device_label(&self, id: &str) -> String {
        if id == self.device().id {
            return "this device".into();
        }
        device_label(id, self.device_names().get(id).map_or("", String::as_str))
    }

    pub(crate) fn shared_text(&self, hash: &ContentHash) -> Option<String> {
        let st = self.vault().storage();
        let mut devices = other_devices(self.vault(), &self.device().id);
        devices.push(self.device().id.clone());
        let needle = format!("\"hash\":\"{hash}\"");
        for dev in devices {
            for f in st.list_under(&format!("{TEXTS_DIR}/{dev}")).unwrap_or_default() {
                let Ok(text) = st.read(&f) else { continue };
                for l in text.lines().filter(|l| l.contains(&needle)) {
                    let Ok(t) = serde_json::from_str::<TextLine>(l) else { continue };
                    if t.v > 1 || t.hash != *hash {
                        continue;
                    }
                    let Some(s) = gunzip_b64(&t.gz).and_then(|b| String::from_utf8(b).ok()) else { continue };
                    if ContentHash::of(&s) == *hash {
                        return Some(s);
                    }
                }
            }
        }
        None
    }

    pub(crate) fn shared_log(&self, q: &LedgerQuery) -> Vec<LedgerEntry> {
        other_devices(self.vault(), &self.device().id)
            .iter()
            .flat_map(|dev| {
                crate::ledger::Ledger::read_folder(self.vault(), &format!("{SHARED_LEDGER_DIR}/{dev}"), q)
                    .into_iter()
                    .filter(move |e| e.actor.device == *dev)
                    .map(move |mut e| {
                        e.other.insert(FROM_SHARED.into(), dev.clone().into());
                        e
                    })
            })
            .filter(|e| [&e.path, &e.to].into_iter().flatten().all(|p| crate::vault_path::vault_file(self.vault(), p).is_ok()))
            .collect()
    }

    pub(crate) fn shared_log_stamp(&self) -> Vec<(NotePath, Option<std::time::SystemTime>)> {
        let st = self.vault().storage();
        let mut out = Vec::new();
        for dev in other_devices(self.vault(), &self.device().id) {
            for f in st.list_under(&format!("{SHARED_LEDGER_DIR}/{dev}")).unwrap_or_default() {
                let m = st.modified(&f).ok();
                out.push((f, m));
            }
        }
        out.sort();
        out
    }

    pub fn import_shared(&self) -> ImportReport {
        let me = self.device().id.clone();
        let st = self.vault().storage();
        let mut report = ImportReport::default();
        let devices = other_devices(self.vault(), &me);
        if devices.is_empty() {
            return report;
        }
        let mut archived = ProposalStore::new(self.vault().clone()).archived(self.now_ms());
        for dev in &devices {
            for f in st.list_under(&format!("{PROPOSALS_DIR}/{dev}")).unwrap_or_default() {
                let Some(p) = st.read_bytes(&f).ok().and_then(|b| read_shared_proposal(&b)) else { continue };
                if f.file_name().strip_suffix(".json") != Some(p.id.as_str()) || p.origin().is_none_or(|(id, _)| id != dev) {
                    continue;
                }
                let Some(p) = self.checked_mirror(p, dev) else { continue };
                self.import_proposal(p, &mut archived, &mut report);
            }
        }
        for dev in &devices {
            for f in st.list_under(&format!("{DECISIONS_DIR}/{dev}")).unwrap_or_default() {
                let Some(d) = st.read_bytes(&f).ok().and_then(|b| serde_json::from_slice::<DecisionsFile>(&b).ok()) else { continue };
                if d.format > SHARED_FORMAT || d.device != *dev || f.file_name().strip_suffix(".json") != Some(d.proposal.as_str()) {
                    continue;
                }
                self.merge_decisions(&d, &mut archived, &mut report);
            }
        }
        report
    }

    fn checked_mirror(&self, mut p: Proposal, dev: &str) -> Option<Proposal> {
        if p.actor.is_human() || p.actor.device != dev {
            return None;
        }
        for c in &p.changes {
            if c.subject().is_none() || c.paths().iter().any(|x| crate::vault_path::vault_file(self.vault(), x).is_err()) {
                return None;
            }
        }
        if let Some(src) = self.untrusted_source(&p.sources) {
            p.trust = crate::actor::Trust::Untrusted;
            p.untrusted_source.get_or_insert(src);
        }
        Some(p)
    }

    fn settle_quiet(&self, p: &mut Proposal) -> bool {
        let mut any = false;
        for c in p.changes.iter_mut().filter(|c| c.state.is_none() && !c.decisions.is_empty()) {
            let Some(path) = c.subject().cloned() else { continue };
            let Ok(current) = self.vault().read(&path) else { continue };
            let texts = match c.op {
                ChangeOp::Edit => c.base_text().zip(c.new_text.clone()),
                ChangeOp::Create => c.text.clone().map(|t| (current.clone(), t)),
                ChangeOp::Rename | ChangeOp::Delete => None,
            };
            let Some((base, new)) = texts else { continue };
            let all = crate::review::review_hunks(&path, &base, &current, &new, c.review.as_ref());
            if crate::review::visible(&current, all, &c.decisions, &c.decided, &self.device().id).is_empty() {
                let at = c.decisions.iter().map(|x| x.at).max().unwrap_or_default();
                let by = crate::ops::effective(&c.decisions)
                    .iter()
                    .filter_map(|x| x.device())
                    .min()
                    .unwrap_or_else(|| &self.device().id)
                    .to_string();
                c.set_state(crate::ops::final_state(&c.decisions), &by, at);
                c.review = None;
                any = true;
            }
        }
        any
    }

    fn import_proposal(&self, ext: Proposal, archived: &mut Vec<Proposal>, report: &mut ImportReport) {
        let store = ProposalStore::new(self.vault().clone());
        let now = self.now_ms();
        let body = body_hash(&ext).to_string();
        let seen_body = |p: &Proposal| p.other.get("origin_body").and_then(|v| v.as_str()) == Some(body.as_str());
        if let Some(local) = store.load(&ext.id) {
            if seen_body(&local) {
                return;
            }
            let loaded = local.updated;
            let mut merged = merge_body(&local, ext, &body, now);
            self.settle_quiet(&mut merged);
            if let Some(s) = merged.settled_status() {
                merged.status = s;
            }
            if store.save_if(&merged, loaded).unwrap_or(false) {
                report.updated += 1;
                if merged.status != ProposalStatus::Pending {
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "a settled proposal left in place is never shown as waiting: its status says settled"
                    )]
                    let _ = store.archive(&merged.id);
                }
            }
            return;
        }
        let found = archived.iter().position(|p| p.id == ext.id);
        match found.map(|i| archived[i].clone()) {
            None if ext.status == ProposalStatus::Pending => {
                let mut mirror = ext;
                for c in &mut mirror.changes {
                    c.review = None;
                }
                mirror.other.insert("origin_body".into(), body.into());
                if store.save(&mirror).is_ok() {
                    report.added += 1;
                }
            }
            Some(a) if ext.status == ProposalStatus::Pending && !seen_body(&a) && ext.updated > a.updated => {
                let old = a.clone();
                let mut merged = merge_body(&a, ext, &body, now);
                self.settle_quiet(&mut merged);
                merged.status = merged.settled_status().unwrap_or(ProposalStatus::Pending);
                if merged.status == ProposalStatus::Pending && store.save(&merged).is_ok() {
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "a copy left in the archive only lists it there too; the waiting one is the one acted on"
                    )]
                    let _ = store.remove_archived(&old);
                    archived.retain(|p| p.id != old.id);
                    report.updated += 1;
                }
            }
            _ => {}
        }
    }

    fn merge_decisions(&self, d: &DecisionsFile, resolved: &mut [Proposal], report: &mut ImportReport) {
        let store = ProposalStore::new(self.vault().clone());
        let now = self.now_ms();
        let (mut p, archived) = match store.load(&d.proposal) {
            Some(p) => (p, false),
            None => match resolved.iter().find(|p| p.id == d.proposal && now - p.updated <= KEEP_RESOLVED_MS) {
                Some(p) => (p.clone(), true),
                None => return,
            },
        };
        let loaded = p.updated;
        let was_pending = !archived && p.status == ProposalStatus::Pending;
        let reopened = p.other.get(REOPENED_AT).and_then(serde_json::Value::as_i64).unwrap_or(i64::MIN);
        let mut touched: BTreeSet<NotePath> = BTreeSet::new();
        for h in d.hunks.iter().filter(|h| h.at > reopened) {
            let Some(c) = change_mut(&mut p, &h.path, None) else { continue };
            let mut dec = HunkDecision { hunk: h.hunk.clone(), action: h.action, at: h.at, text: h.text.clone(), other: Other::new() };
            dec = dec.on_device(&d.device);
            if !c.decisions.iter().any(|x| same_decision(x, &dec)) {
                c.decisions.push(dec);
                touched.insert(h.path.clone());
            }
        }
        for x in d.decided.iter().filter(|x| x.content.at > reopened) {
            let Some(c) = change_mut(&mut p, &x.path, None) else { continue };
            let mut content = x.content.clone();
            content.device = Some(d.device.clone());
            if !c.decided.contains(&content) {
                c.decided.push(content);
                touched.insert(x.path.clone());
            }
        }
        let mut states = false;
        for s in d.changes.iter().filter(|s| s.at > reopened) {
            let Some(c) = change_mut(&mut p, &s.path, Some(s.op)) else { continue };
            let theirs = (s.state.rank(), std::cmp::Reverse((s.at, d.device.clone())));
            let ours = c.state.map(|st| {
                let (dev, at) = c.state_by().map_or((String::new(), 0), |(dv, at)| (dv.to_string(), at));
                (st.rank(), std::cmp::Reverse((at, dev)))
            });
            if ours.is_none_or(|o| theirs > o) {
                c.set_state(s.state, &d.device, s.at);
                c.review = None;
                states = true;
            }
        }
        for c in p.changes.iter_mut().filter(|c| c.state.is_some() && !c.decisions.is_empty()) {
            let Some(path) = c.subject() else { continue };
            if !touched.contains(path) {
                continue;
            }
            let from_hunks = crate::ops::final_state(&c.decisions);
            if c.state.is_some_and(|s| from_hunks.rank() > s.rank()) {
                let at = c.decisions.iter().map(|x| x.at).max().unwrap_or_default();
                let by = crate::ops::effective(&c.decisions).iter().filter_map(|x| x.device()).min().unwrap_or(&d.device).to_string();
                c.set_state(from_hunks, &by, at);
                states = true;
            }
        }
        if archived {
            if touched.is_empty() && !states {
                return;
            }
            if let Some(s) = p.settled_status() {
                p.status = s;
            }
            if store.save_archived(&p).is_ok() {
                report.decided += 1;
                if let Some(slot) = resolved.iter_mut().find(|x| x.id == p.id) {
                    *slot = p;
                }
            }
            return;
        }
        for c in p.changes.iter_mut().filter(|c| c.subject().is_some_and(|s| touched.contains(s))) {
            c.drop_rejected();
        }
        states |= self.settle_quiet(&mut p);
        if touched.is_empty() && !states {
            return;
        }
        p.updated = now.max(loaded + 1);
        if let Some(s) = p.settled_status() {
            p.status = s;
        }
        if p.status != ProposalStatus::Pending && was_pending {
            p.other.insert(SETTLED_BY.into(), serde_json::json!({"device": d.device, "at": now}));
        }
        if store.save_if(&p, loaded).unwrap_or(false) {
            report.decided += 1;
            if p.status != ProposalStatus::Pending {
                report.settled += 1;
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "a settled proposal left in place is never shown as waiting: its status says settled"
                )]
                let _ = store.archive(&p.id);
                if was_pending {
                    let op = if p.status == ProposalStatus::Rejected { Op::Reject } else { Op::Accept };
                    let mut e = LedgerEntry::new(crate::actor::Actor::human(&d.device), op, now);
                    e.proposal = Some(p.id.clone());
                    e.from = Some(p.actor.id.clone());
                    e.path = p.changes.iter().find_map(|c| c.subject().cloned());
                    e.other.insert("settled_from".into(), d.device.clone().into());
                    self.record(&e);
                }
            }
        }
    }

    pub fn reopen_proposal(&self, id: &ProposalId) -> Result<(), crate::change::WriteError> {
        let store = ProposalStore::new(self.vault().clone());
        let now = self.now_ms();
        let me = self.device().id.clone();
        let (mut p, archived) = match store.load(id) {
            Some(p) => (p, None),
            None => match store.archived(now).into_iter().find(|p| &p.id == id) {
                Some(p) => (p.clone(), Some(p)),
                None => return Err(crate::change::WriteError::NotFound { path: NotePath::new(id.to_string()) }),
            },
        };
        for c in &mut p.changes {
            c.decisions.retain(|d| d.device().is_none_or(|dev| dev == me));
            c.decided.retain(|d| d.device.as_deref().is_none_or(|dev| dev == me));
            if c.state_by().is_some_and(|(dev, _)| dev != me) {
                c.state = None;
                c.other.remove("state_device");
                c.other.remove("state_at");
            }
            if c.state.is_none() && c.decisions.is_empty() {
                c.review = None;
            }
        }
        p.other.insert(REOPENED_AT.into(), now.into());
        p.other.remove(SETTLED_BY);
        p.updated = now.max(p.updated + 1);
        p.status = p.settled_status().unwrap_or(ProposalStatus::Pending);
        store.save(&p)?;
        if let Some(old) = archived {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "a copy left in the archive only lists it there too; the waiting one is the one acted on"
            )]
            let _ = store.remove_archived(&old);
        }
        if p.status != ProposalStatus::Pending {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "a settled proposal left in place is never shown as waiting: its status says settled"
            )]
            let _ = store.archive(&p.id);
        }
        let mut e = LedgerEntry::new(crate::actor::Actor::human(&me), Op::Revert, now);
        e.proposal = Some(p.id.clone());
        e.from = Some(p.actor.id.clone());
        self.record(&e);
        Ok(())
    }
}

pub(crate) const FROM_SHARED: &str = "_from_shared";

pub const SETTLED_BY: &str = "settled_by";
pub const REOPENED_AT: &str = "reopened_at";

pub fn device_label(id: &str, name: &str) -> String {
    let short: String = id.chars().take(SHORT_DEVICE_ID_CHARS).collect();
    let more = if id.chars().count() > SHORT_DEVICE_ID_CHARS { "…" } else { "" };
    let name = clean_name(name);
    if name.is_empty() { format!("device {short}{more}") } else { format!("“{name}” (self-reported name, device {short}{more})") }
}

fn clean_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(DEVICE_NAME_MAX_CHARS).collect::<String>().trim().to_string()
}

fn read_shared_proposal(bytes: &[u8]) -> Option<Proposal> {
    let v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    if v.get("format")?.as_u64()? > u64::from(PROPOSAL_FORMAT) {
        return None;
    }
    let p: Proposal = match v.get("packed").and_then(|p| p.as_str()) {
        Some(packed) => serde_json::from_slice(&gunzip_b64(packed)?).ok()?,
        None => serde_json::from_value(v).ok()?,
    };
    (p.format <= PROPOSAL_FORMAT).then_some(p)
}

fn merge_body(local: &Proposal, mut ext: Proposal, body: &str, now: i64) -> Proposal {
    for c in &mut ext.changes {
        c.review = None;
        let Some(subject) = c.subject().cloned() else { continue };
        let Some(l) = local.changes.iter().find(|l| l.subject() == Some(&subject) && (l.op == c.op || l.op == ChangeOp::Edit)) else {
            continue;
        };
        for d in &l.decisions {
            if !c.decisions.iter().any(|x| same_decision(x, d)) {
                c.decisions.push(d.clone());
            }
        }
        for d in &l.decided {
            if !c.decided.contains(d) {
                c.decided.push(d.clone());
            }
        }
        match (l.state, c.state) {
            (Some(ls), Some(cs)) if ls.rank() > cs.rank() => {
                c.state = Some(ls);
                for k in ["state_device", "state_at"] {
                    if let Some(v) = l.other.get(k) {
                        c.other.insert(k.into(), v.clone());
                    }
                }
            }
            (Some(ls), None) if l.decisions.is_empty() => {
                c.state = Some(ls);
                for k in ["state_device", "state_at"] {
                    if let Some(v) = l.other.get(k) {
                        c.other.insert(k.into(), v.clone());
                    }
                }
            }
            _ => {}
        }
    }
    for c in &mut ext.changes {
        c.drop_rejected();
    }
    ext.other.insert("origin_body".into(), body.into());
    ext.updated = now.max(local.updated + 1).max(ext.updated);
    ext
}
