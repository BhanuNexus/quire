// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::protocol::{FileId, PushOutcome, RevId, Revision, Sealing};

pub const LOST_PARENT: &str = "parent doesn't exist";

pub const BATCH_REVISIONS: usize = 1000;
pub const BATCH_BYTES: usize = 4 * 1024 * 1024;

const JSON_OF_A_REVISIONS_FIELD_NAMES: usize = 120;
const JSON_QUOTES_AND_COMMA: usize = "\"\",".len();
const HEX_DIGITS_A_BYTE: usize = 2;

pub fn request_len(rev: &Revision) -> usize {
    let ids = rev.file.0.len() + rev.rev.0.len() + rev.device.0.len();
    let links: usize = rev.parents.iter().chain(&rev.chain).map(|r| r.0.len() + JSON_QUOTES_AND_COMMA).sum();
    JSON_OF_A_REVISIONS_FIELD_NAMES + ids + links + rev.sealed.len() * HEX_DIGITS_A_BYTE
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchOutcome {
    Accepted { seq: u64 },
    Conflict,
    LostParent,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchReply {
    pub outcomes: Vec<BatchOutcome>,
    pub error: Option<TransportError>,
}

impl BatchReply {
    pub fn one_by_one(t: &(impl Transport + ?Sized), revs: &[Revision]) -> Self {
        let mut out = Self::default();
        for r in revs {
            match t.push(r) {
                Ok(PushOutcome::Accepted { seq }) => out.outcomes.push(BatchOutcome::Accepted { seq }),
                Ok(PushOutcome::Conflict { .. }) => out.outcomes.push(BatchOutcome::Conflict),
                Err(TransportError::Refused(why)) if why.contains(LOST_PARENT) => out.outcomes.push(BatchOutcome::LostParent),
                Err(e) => {
                    out.error = Some(e);
                    break;
                }
            }
        }
        out
    }
}

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum TransportError {
    #[error("can't reach the sync server: {0}")]
    Offline(String),
    #[error("the sync server refused: {0}")]
    Refused(String),
}

pub trait Transport {
    fn pull(&self, after: u64) -> Result<Vec<Revision>, TransportError>;
    fn push(&self, rev: &Revision) -> Result<PushOutcome, TransportError>;

    fn push_batch(&self, revs: &[Revision]) -> BatchReply {
        BatchReply::one_by_one(self, revs)
    }

    fn own_seqs_skippable(&self) -> bool {
        false
    }

    fn begin_pass(&self) {}

    fn fork_base(&self, file: &FileId, ours: &RevId, theirs: &Revision) -> Option<Revision> {
        let _ = (file, ours, theirs);
        None
    }

    fn fork(&self, file: &FileId, ours: &RevId, theirs: &Revision) -> Fork {
        self.fork_base(file, ours, theirs).map_or(Fork::Builds, Fork::Base)
    }

    fn sealing(&self) -> Sealing {
        if self.binds_header() { Sealing::Bound } else { Sealing::Plain }
    }

    fn binds_header(&self) -> bool {
        false
    }

    fn history(&self, file: &FileId) -> Result<Vec<Revision>, TransportError> {
        let _ = file;
        Err(TransportError::Refused("this sync server doesn't keep history; update it".into()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fork {
    Builds,
    Base(Revision),
    Unknown,
}

#[derive(Debug, Default)]
struct Log {
    revs: Vec<Revision>,
    heads: HashMap<FileId, usize>,
}

#[derive(Debug, Clone, Default)]
pub struct MemoryServer {
    log: Arc<Mutex<Log>>,
    offline: Arc<Mutex<bool>>,
    requests: Arc<AtomicUsize>,
    no_batches: Arc<Mutex<bool>>,
}

impl MemoryServer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_offline(&self, off: bool) {
        *self.offline.lock().unwrap_or_else(PoisonError::into_inner) = off;
    }

    pub fn len(&self) -> usize {
        self.log.lock().unwrap_or_else(PoisonError::into_inner).revs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn requests(&self) -> usize {
        self.requests.load(Ordering::Relaxed)
    }

    pub fn set_batches(&self, on: bool) {
        *self.no_batches.lock().unwrap_or_else(PoisonError::into_inner) = !on;
    }

    pub fn dump(&self) -> Vec<Revision> {
        self.log.lock().unwrap_or_else(PoisonError::into_inner).revs.clone()
    }

    fn check_online(&self) -> Result<(), TransportError> {
        if *self.offline.lock().unwrap_or_else(PoisonError::into_inner) { Err(TransportError::Offline("simulated".into())) } else { Ok(()) }
    }
}

impl Transport for MemoryServer {
    fn pull(&self, after: u64) -> Result<Vec<Revision>, TransportError> {
        self.check_online()?;
        let log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
        let start = usize::try_from(after).unwrap_or(usize::MAX).min(log.revs.len());
        Ok(log.revs[start..].to_vec())
    }

    fn push(&self, rev: &Revision) -> Result<PushOutcome, TransportError> {
        self.check_online()?;
        self.requests.fetch_add(1, Ordering::Relaxed);
        let mut log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
        Self::push_to(&mut log, rev)
    }

    fn push_batch(&self, revs: &[Revision]) -> BatchReply {
        if *self.no_batches.lock().unwrap_or_else(PoisonError::into_inner) {
            return BatchReply::one_by_one(self, revs);
        }
        if let Err(e) = self.check_online() {
            return BatchReply { outcomes: Vec::new(), error: Some(e) };
        }
        self.requests.fetch_add(1, Ordering::Relaxed);
        let mut log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
        let mut outcomes = Vec::with_capacity(revs.len());
        for r in revs {
            if let Some(stored) = log.revs.iter().find(|x| x.rev == r.rev && x.file == r.file) {
                let sent_again = stored.device == r.device && stored.sealed == r.sealed;
                outcomes.push(if sent_again { BatchOutcome::Accepted { seq: stored.seq } } else { BatchOutcome::Conflict });
                continue;
            }
            outcomes.push(match Self::push_to(&mut log, r) {
                Ok(PushOutcome::Accepted { seq }) => BatchOutcome::Accepted { seq },
                Ok(PushOutcome::Conflict { .. }) => BatchOutcome::Conflict,
                Err(_) => BatchOutcome::LostParent,
            });
        }
        BatchReply { outcomes, error: None }
    }

    fn own_seqs_skippable(&self) -> bool {
        true
    }

    fn history(&self, file: &FileId) -> Result<Vec<Revision>, TransportError> {
        self.check_online()?;
        Ok(self.log.lock().unwrap_or_else(PoisonError::into_inner).revs.iter().filter(|r| r.file == *file).cloned().collect())
    }
}

impl MemoryServer {
    fn push_to(log: &mut Log, rev: &Revision) -> Result<PushOutcome, TransportError> {
        let head = log.heads.get(&rev.file).copied();
        let head_rev = head.map(|i| &log.revs[i].rev);
        if head_rev != rev.parents.first() {
            return match head {
                Some(i) => Ok(PushOutcome::Conflict { head: log.revs[i].clone() }),
                None => Err(TransportError::Refused(LOST_PARENT.into())),
            };
        }
        let seq = log.revs.len() as u64 + 1;
        let mut stored = rev.clone();
        stored.seq = seq;
        log.revs.push(stored);
        let at = log.revs.len() - 1;
        log.heads.insert(rev.file.clone(), at);
        Ok(PushOutcome::Accepted { seq })
    }
}
