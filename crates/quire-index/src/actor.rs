// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard};
use std::thread::JoinHandle;

use crossbeam_channel::{Receiver, Sender, unbounded};
use quire_base::time::now_ms;
use quire_vault::changes::{Delta, FileHash, Manifest};
use quire_vault::{NotePath, Vault};

use crate::fulltext::DocId;
use crate::index::Index;
use crate::index::SourceLoader;
use crate::record::NoteRecord;
use crate::scope::{FitSet, Scope, ScopeKey, ScopeRead, Scopes, Visible};
use crate::semantic::SemanticIndex;
use crate::store::{Found, Segment, Store, Texts};

const SEMANTIC_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(700);

const PERCENT_PARSED_THAT_MAKES_A_CACHE_STALE: usize = 5;

const EXIT_FLUSH_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);

const UTF8_BYTE_ORDER_MARK: &[u8] = &[0xEF, 0xBB, 0xBF];

const SEMANTIC_NOTES_PER_LOCK: usize = 256;

const REFIT_AFTER_PERCENT_CHANGED: usize = 10;
const REFIT_MIN_PASSAGES_CHANGED: usize = 8;
const IDLE_REFIT_AFTER: std::time::Duration = std::time::Duration::from_mins(10);
const IDLE_REFIT_MIN_FIT_AGE: std::time::Duration = std::time::Duration::from_hours(6);
const BLIND_REFIT_GAP_IN_FIT_TIMES: u32 = 10;
const FIT_CHEAP_ENOUGH_TO_REPEAT_AT_ONCE: std::time::Duration = std::time::Duration::from_millis(100);
const BLIND_REFIT_MIN_GAP: std::time::Duration = std::time::Duration::from_mins(1);
const REFIT_RULE_CHECKED_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

enum SemMsg {
    Rebuild,
    Changed(Vec<NotePath>),
    Removed(Vec<NotePath>),
    Taint,
    Refit,
    Flush(Sender<()>),
    Shutdown,
}

pub enum IndexMsg {
    Load(Vault),
    LoadCached { vault: Vault, manifest: Manifest },
    Upsert { path: NotePath, source: String, hash: Option<FileHash> },
    Remove(NotePath),
    UpsertAttachment(crate::attach::AttachmentText),
    RemoveAttachment(NotePath),
    LinkConfig(crate::relations::LinkConfig),
    Flush(Sender<()>),
    PurgeCache,
    Detach,
    FlushCache(Sender<()>),
    Bound { epoch: u64, msg: Box<Self> },
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IndexStatus {
    pub indexed: usize,
    pub total: usize,
    pub busy: bool,
}

#[derive(Default)]
struct Shared {
    version: AtomicU64,
    indexed: AtomicUsize,
    total: AtomicUsize,
    busy: AtomicBool,
    note_count: AtomicUsize,
    semantic_version: AtomicU64,
    semantic_busy: AtomicBool,
    semantic_fits: AtomicU64,
    notes_read: AtomicUsize,
    one_shot: AtomicBool,
    report: Mutex<LoadReport>,
    untold_listing_failure: Mutex<Option<String>>,
    flushes: AtomicU64,
    written: AtomicU64,
    test_quiet_ms: AtomicU64,
    flush_wakeups: AtomicU64,
    held_once: AtomicBool,
    binding: Mutex<Binding>,
}

#[derive(Default)]
struct Binding {
    changes: u64,
    vault: Option<std::path::PathBuf>,
}

pub fn vault_folder(vault: &Vault) -> Option<std::path::PathBuf> {
    vault.storage().absolute(&NotePath::new(""))
}

fn holds(shared: &Shared) -> Option<std::path::PathBuf> {
    shared.binding.lock().unwrap_or_else(std::sync::PoisonError::into_inner).vault.clone()
}

fn bind(shared: &Shared, root: Option<std::path::PathBuf>) {
    let mut b = shared.binding.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    b.changes += 1;
    if root.is_some() {
        shared.held_once.store(true, Ordering::Release);
    }
    b.vault = root;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CacheWrites {
    #[default]
    Always,
    WhenStale,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LoadReport {
    pub cached: bool,
    pub cache_found: bool,
    pub writes: bool,
    pub notes: usize,
    pub from_cache: usize,
    pub parsed: usize,
    pub hashed: usize,
    pub scan_ms: f64,
    pub install_ms: f64,
    pub texts_ms: f64,
    pub parse_ms: f64,
    pub graph_ms: f64,
    pub keyword_ms: f64,
    pub total_ms: f64,
    pub listing_failure: Option<String>,
}

impl LoadReport {
    pub fn files_opened(&self) -> usize {
        self.hashed + self.parsed
    }
}

fn ms_since(t: std::time::Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

type SharedSemantic = Arc<RwLock<Option<Arc<SemanticIndex>>>>;

pub type EmbedderSetup = Arc<dyn Fn() -> (Arc<dyn crate::semantic::Embedder>, crate::semantic::VectorCache) + Send + Sync>;

#[derive(Default)]
struct SemanticConfig {
    setup: Option<EmbedderSetup>,
    last_error: Option<String>,
    fit_hook: Option<Arc<dyn Fn() + Send + Sync>>,
}

pub struct IndexService {
    index: Arc<RwLock<Index>>,
    tx: Sender<IndexMsg>,
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    semantic: SharedSemantic,
    sem_tx: Sender<SemMsg>,
    sem_worker: Option<JoinHandle<()>>,
    sem_config: Arc<RwLock<SemanticConfig>>,
    scopes: Arc<Mutex<Scopes>>,
    meaning_off: Arc<AtomicBool>,
}

pub struct Scoped<'a> {
    ix: RwLockReadGuard<'a, Index>,
    scope: Arc<Scope>,
    semantic: Option<Arc<SemanticIndex>>,
    loading: bool,
}

impl Scoped<'_> {
    pub fn semantic(&self) -> Option<&SemanticIndex> {
        self.semantic.as_deref()
    }

    pub fn meaning_loading(&self) -> bool {
        self.loading && self.semantic.is_none() && self.scope.hides_nothing()
    }

    pub(crate) fn scope(&self) -> ScopeRead<'_> {
        ScopeRead::View(&self.scope)
    }

    pub(crate) fn index(&self) -> &Index {
        &self.ix
    }

    pub fn view(&self) -> &Scope {
        &self.scope
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<crate::SearchHit> {
        self.ix.search_in(query, limit, self.scope())
    }

    pub fn idf(&self, term: &str) -> Option<f32> {
        self.ix.idf_in(term, self.scope())
    }

    pub fn len(&self) -> usize {
        self.ix.len_in(self.scope())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn has_note(&self, p: &NotePath) -> bool {
        self.scope().has_note(&self.ix, p)
    }

    pub fn source(&self, p: &NotePath) -> Option<&str> {
        self.has_note(p).then(|| self.ix.source(p)).flatten()
    }

    pub fn get(&self, p: &NotePath) -> Option<&NoteRecord> {
        self.has_note(p).then(|| self.ix.get(p)).flatten()
    }

    pub fn modified(&self, p: &NotePath) -> Option<i64> {
        self.has_note(p).then(|| self.ix.modified(p)).flatten()
    }
}

static SPAWNED: AtomicUsize = AtomicUsize::new(0);

impl IndexService {
    pub fn spawned() -> usize {
        SPAWNED.load(Ordering::Relaxed)
    }

    pub fn spawn() -> Self {
        SPAWNED.fetch_add(1, Ordering::Relaxed);
        let index = Arc::new(RwLock::new(Index::new()));
        let shared = Arc::new(Shared::default());
        let semantic: SharedSemantic = Arc::new(RwLock::new(None));
        let sem_config: Arc<RwLock<SemanticConfig>> = Arc::default();
        let (tx, rx) = unbounded();
        let (sem_tx, sem_rx) = unbounded();
        let scopes: Arc<Mutex<Scopes>> = Arc::default();
        let worker = {
            let index = Arc::clone(&index);
            let shared = Arc::clone(&shared);
            let sem_tx = sem_tx.clone();
            let scopes = Arc::clone(&scopes);
            let semantic = Arc::clone(&semantic);
            std::thread::Builder::new()
                .name("quire-index".into())
                .spawn(move || {
                    crate::background::lower_priority();
                    run(&rx, &index, &shared, &sem_tx, &scopes, &semantic);
                })
                .expect("spawn index worker")
        };
        let sem_worker = {
            let index = Arc::clone(&index);
            let shared = Arc::clone(&shared);
            let semantic = Arc::clone(&semantic);
            let cfg = Arc::clone(&sem_config);
            let scopes = Arc::clone(&scopes);
            std::thread::Builder::new()
                .name("quire-semantic".into())
                .spawn(move || {
                    crate::background::lower_priority();
                    run_semantic(&sem_rx, &index, &shared, &semantic, &cfg, &scopes);
                })
                .expect("spawn semantic worker")
        };
        Self {
            index,
            tx,
            shared,
            worker: Some(worker),
            semantic,
            sem_tx,
            sem_worker: Some(sem_worker),
            sem_config,
            scopes,
            meaning_off: Arc::default(),
        }
    }

    pub fn set_embedder(&self, setup: Option<EmbedderSetup>) {
        let mut c = self.sem_config.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        c.setup = setup;
        c.last_error = None;
        drop(c);
        let _ = self.sem_tx.send(SemMsg::Rebuild);
    }

    pub fn has_embedder(&self) -> bool {
        self.sem_config.read().unwrap_or_else(std::sync::PoisonError::into_inner).setup.is_some()
    }

    pub fn refit_semantic(&self) {
        self.flush();
        let _ = self.sem_tx.send(SemMsg::Refit);
        self.flush_semantic();
    }

    pub fn semantic_fits(&self) -> u64 {
        self.shared.semantic_fits.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn set_fit_hook(&self, hook: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.sem_config.write().unwrap_or_else(std::sync::PoisonError::into_inner).fit_hook = hook;
    }

    pub fn semantic_error(&self) -> Option<String> {
        self.sem_config.read().unwrap_or_else(std::sync::PoisonError::into_inner).last_error.clone()
    }

    pub fn shared(&self) -> Arc<RwLock<Index>> {
        Arc::clone(&self.index)
    }

    pub fn semantic(&self) -> Option<Arc<SemanticIndex>> {
        if self.meaning_off.load(Ordering::Relaxed) {
            return None;
        }
        self.semantic.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn set_meaning(&self, on: bool) {
        self.meaning_off.store(!on, Ordering::Relaxed);
    }

    pub fn scoped(&self, key: ScopeKey, visible: Visible) -> Scoped<'_> {
        let ix = self.read();
        let lock = || self.scopes.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let found = lock().get(&key, &ix, &visible);
        let scope = if let Some(s) = found {
            s
        } else {
            let built = Arc::new(Scope::build(&ix, visible));
            lock().insert(key, built)
        };
        let current = self.semantic();
        let loading = current.is_none() && !self.meaning_off.load(Ordering::Relaxed) && !ix.is_empty();
        let semantic = current.filter(|m| !m.is_tainted()).filter(|m| {
            let mut reg = lock();
            if !reg.fit.as_ref().is_some_and(|f| f.is_for(m, &ix)) {
                reg.fit = Some(FitSet::of(m, &ix));
            }
            reg.fit.as_ref().is_some_and(|f| scope.may_use(f))
        });
        Scoped { ix, scope, semantic, loading }
    }

    pub fn scope_count(&self) -> usize {
        self.scopes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).len()
    }

    pub fn semantic_version(&self) -> u64 {
        self.shared.semantic_version.load(Ordering::Acquire)
    }

    pub fn semantic_busy(&self) -> bool {
        self.shared.semantic_busy.load(Ordering::Relaxed)
    }

    pub fn flush_semantic(&self) {
        self.flush();
        let (done_tx, done_rx) = crossbeam_channel::bounded(1);
        let _ = self.sem_tx.send(SemMsg::Flush(done_tx));
        let _ = done_rx.recv();
    }

    pub fn send(&self, msg: IndexMsg) {
        let _ = self.tx.send(msg);
    }

    pub fn load(&self, vault: Vault) {
        self.send(IndexMsg::Load(vault));
    }

    pub fn load_cached(&self, vault: Vault, manifest: Manifest) {
        self.send(IndexMsg::LoadCached { vault, manifest });
    }

    pub fn upsert(&self, path: NotePath, source: String) {
        self.send(IndexMsg::Upsert { path, source, hash: None });
    }

    pub fn upsert_hashed(&self, path: NotePath, source: String, hash: FileHash) {
        self.send(IndexMsg::Upsert { path, source, hash: Some(hash) });
    }

    pub fn detach(&self) {
        self.send(IndexMsg::Detach);
    }

    pub fn purge_cache(&self) {
        self.send(IndexMsg::PurgeCache);
    }

    pub fn bound_to(&self, root: &std::path::Path) -> Option<u64> {
        let b = self.shared.binding.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        (b.vault.as_deref() == Some(root)).then_some(b.changes)
    }

    pub fn has_held_a_vault(&self) -> bool {
        self.shared.held_once.load(Ordering::Acquire)
    }

    pub fn still_bound(&self, epoch: u64) -> bool {
        self.shared.binding.lock().unwrap_or_else(std::sync::PoisonError::into_inner).changes == epoch
    }

    pub fn meaning_loading(&self) -> bool {
        !self.meaning_off.load(Ordering::Relaxed)
            && self.semantic.read().unwrap_or_else(std::sync::PoisonError::into_inner).is_none()
            && self.note_count() > 0
    }

    #[cfg(test)]
    pub(crate) fn set_cache_quiet(&self, quiet: std::time::Duration) {
        self.shared.test_quiet_ms.store(u64::try_from(quiet.as_millis()).unwrap_or(u64::MAX).max(1), Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn flush_wakeups(&self) -> u64 {
        self.shared.flush_wakeups.load(Ordering::Relaxed)
    }

    pub fn set_cache_writes(&self, w: CacheWrites) {
        self.shared.one_shot.store(w == CacheWrites::WhenStale, Ordering::Relaxed);
    }

    pub fn load_report(&self) -> LoadReport {
        self.shared.report.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn take_listing_failure(&self) -> Option<String> {
        self.shared.untold_listing_failure.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
    }

    pub fn cache_writes(&self) -> (u64, u64) {
        (self.shared.flushes.load(Ordering::Relaxed), self.shared.written.load(Ordering::Relaxed))
    }

    pub fn flush_cache(&self) {
        let (done_tx, done_rx) = crossbeam_channel::bounded(1);
        self.send(IndexMsg::FlushCache(done_tx));
        let _ = done_rx.recv();
    }

    pub fn remove(&self, path: NotePath) {
        self.send(IndexMsg::Remove(path));
    }

    pub fn upsert_bound(&self, path: NotePath, source: String, epoch: Option<u64>) {
        let msg = IndexMsg::Upsert { path, source, hash: None };
        self.send(match epoch {
            Some(epoch) => IndexMsg::Bound { epoch, msg: Box::new(msg) },
            None => msg,
        });
    }

    pub fn remove_bound(&self, path: NotePath, epoch: Option<u64>) {
        let msg = IndexMsg::Remove(path);
        self.send(match epoch {
            Some(epoch) => IndexMsg::Bound { epoch, msg: Box::new(msg) },
            None => msg,
        });
    }

    pub fn upsert_attachment(&self, text: crate::attach::AttachmentText) {
        self.send(IndexMsg::UpsertAttachment(text));
    }

    pub fn remove_attachment(&self, path: NotePath) {
        self.send(IndexMsg::RemoveAttachment(path));
    }

    pub fn set_link_config(&self, cfg: crate::relations::LinkConfig) {
        self.send(IndexMsg::LinkConfig(cfg));
    }

    pub fn handle(&self) -> Arc<RwLock<Index>> {
        Arc::clone(&self.index)
    }

    pub fn read(&self) -> RwLockReadGuard<'_, Index> {
        self.index.read().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn try_read(&self) -> Option<RwLockReadGuard<'_, Index>> {
        match self.index.try_read() {
            Ok(g) => Some(g),
            Err(std::sync::TryLockError::Poisoned(p)) => Some(p.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    pub fn note_count(&self) -> usize {
        self.shared.note_count.load(Ordering::Relaxed)
    }

    pub fn notes_read(&self) -> usize {
        self.shared.notes_read.load(Ordering::Relaxed)
    }

    pub fn version(&self) -> u64 {
        self.shared.version.load(Ordering::Acquire)
    }

    pub fn status(&self) -> IndexStatus {
        IndexStatus {
            indexed: self.shared.indexed.load(Ordering::Relaxed),
            total: self.shared.total.load(Ordering::Relaxed),
            busy: self.shared.busy.load(Ordering::Relaxed),
        }
    }

    pub fn flush(&self) {
        let (done_tx, done_rx) = crossbeam_channel::bounded(1);
        self.send(IndexMsg::Flush(done_tx));
        let _ = done_rx.recv();
    }
}

impl Drop for IndexService {
    fn drop(&mut self) {
        let _ = self.sem_tx.send(SemMsg::Shutdown);
        let _ = self.tx.send(IndexMsg::Shutdown);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
        if let Some(w) = self.sem_worker.take() {
            let _ = w.join();
        }
    }
}

type Parsed = (NoteRecord, String, i64);

fn read_note(vault: &Vault, manifest: Option<&Manifest>, p: &NotePath) -> Option<(String, FileHash)> {
    if vault.locked_folder(p).is_some() {
        return None;
    }
    let bytes = vault.storage().read_bytes(p).ok()?;
    let hash = FileHash::of(&bytes);
    let hash = match manifest {
        Some(m) if m.get(p).is_none_or(|r| r.hash != hash) => m.observed(p, &bytes),
        _ => hash,
    };
    let text = String::from_utf8_lossy(bytes.strip_prefix(UTF8_BYTE_ORDER_MARK).unwrap_or(&bytes)).into_owned();
    Some((text, hash))
}

fn parse_hashed(vault: &Vault, manifest: &Manifest, paths: &[NotePath], shared: &Shared) -> Vec<Prepared> {
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get).max(1);
    crate::store::pool(paths, threads, |p| {
        let (src, hash) = read_note(vault, Some(manifest), p)?;
        let rec = NoteRecord::from_source(p.clone(), &src);
        shared.indexed.fetch_add(1, Ordering::Relaxed);
        Some(Prepared::Note(Box::new((rec, src, file_ms(vault, p))), Some(hash)))
    })
    .into_iter()
    .flatten()
    .flatten()
    .collect()
}

fn file_ms(vault: &Vault, p: &NotePath) -> i64 {
    vault
        .storage()
        .modified(p)
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

const LOAD_BATCH: usize = 512;

fn catch_up(index: &RwLock<Index>, scopes: &Mutex<Scopes>, mut store: Option<&mut Store>, batch: Vec<Prepared>) {
    let mut ix = index.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut touched: Vec<DocId> = Vec::new();
    for item in batch {
        let Prepared::Note(note, hash) = item else { continue };
        let (rec, src, modified) = *note;
        let path = rec.path.clone();
        touched.extend(ix.doc_id(&path));
        if let Some(s) = store.as_deref_mut() {
            s.note(&path, hash.unwrap_or_else(|| FileHash::of(src.as_bytes())), modified);
        }
        ix.insert_record(rec, src);
        ix.set_modified(&path, modified);
        touched.extend(ix.doc_id(&path));
    }
    ix.recount();
    if !touched.is_empty() {
        touched.sort_unstable();
        touched.dedup();
        scopes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).patch(&ix, &touched, false);
    }
    ix.end_batch();
}

fn index_in_batches(vault: &Vault, paths: &[NotePath], shared: &Shared) -> Index {
    let mut ix = Index::new();
    for part in paths.chunks(LOAD_BATCH) {
        for (rec, src, modified) in parse_parallel(vault, part, shared) {
            let path = rec.path.clone();
            ix.insert_record(rec, src);
            ix.set_modified(&path, modified);
        }
    }
    ix
}

fn parse_parallel(vault: &Vault, paths: &[NotePath], shared: &Shared) -> Vec<Parsed> {
    let threads = std::thread::available_parallelism().map_or(2, std::num::NonZero::get).clamp(1, 8);
    let chunk = paths.len().div_ceil(threads).max(1);
    std::thread::scope(|s| {
        paths
            .chunks(chunk)
            .map(|part| {
                s.spawn(move || {
                    crate::background::lower_priority();
                    part.iter()
                        .filter_map(|p| {
                            let src = vault.read(p).ok()?;
                            let rec = NoteRecord::from_source(p.clone(), &src);
                            let modified = file_ms(vault, p);
                            shared.indexed.fetch_add(1, Ordering::Relaxed);
                            Some((rec, src, modified))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    })
}

enum Prepared {
    Note(Box<Parsed>, Option<FileHash>),
    Remove(NotePath),
    Touch(NotePath, i64),
    Attachment(crate::attach::AttachmentText),
    RemoveAttachment(NotePath),
}

struct Cached {
    manifest: Manifest,
    deltas: Receiver<Arc<Delta>>,
    store: Option<Store>,
    writes: bool,
}

enum Next {
    Msg(Box<IndexMsg>),
    Delta(Arc<Delta>),
    FlushDue,
    Closed,
}

fn next(rx: &Receiver<IndexMsg>, cached: Option<&Cached>) -> Next {
    let scan_changes_go_first = cached.and_then(|c| c.deltas.try_recv().ok());
    if let Some(d) = scan_changes_go_first {
        return Next::Delta(d);
    }
    let never = crossbeam_channel::never();
    let deltas = cached.map_or(&never, |c| &c.deltas);
    let timer_of_a_process_that_writes =
        cached.filter(|c| c.writes).and_then(|c| c.store.as_ref()?.due()).map_or_else(crossbeam_channel::never, crossbeam_channel::at);
    crossbeam_channel::select! {
        recv(rx) -> m => m.map_or(Next::Closed, |m| Next::Msg(Box::new(m))),
        recv(deltas) -> d => d.map_or(Next::FlushDue, Next::Delta),
        recv(timer_of_a_process_that_writes) -> _ => Next::FlushDue,
    }
}

fn indexable(vault: &Vault, p: &NotePath) -> bool {
    p.is_markdown() && !vault.is_template(p) && vault.locked_folder(p).is_none()
}

fn from_delta(
    delta: &Delta,
    vault: &Vault,
    manifest: &Manifest,
    known: &dyn Fn(&NotePath) -> Option<FileHash>,
    ix: &Index,
) -> Vec<Prepared> {
    let mut out = Vec::new();
    for row in &delta.changed {
        if !indexable(vault, &row.path) || known(&row.path) == Some(row.hash) {
            continue;
        }
        if let Some((source, hash)) = read_note(vault, Some(manifest), &row.path) {
            if known(&row.path) == Some(hash) {
                continue;
            }
            let modified = Some(i64::try_from(row.mtime_ns / 1_000_000).unwrap_or(i64::MAX))
                .filter(|m| *m > 0)
                .or_else(|| Some(file_ms(vault, &row.path)).filter(|m| *m > 0))
                .unwrap_or_else(now_ms);
            out.push(Prepared::Note(Box::new((NoteRecord::from_source(row.path.clone(), &source), source, modified)), Some(hash)));
        }
    }
    out.extend(delta.removed.iter().filter(|p| ix.contains(p)).cloned().map(Prepared::Remove));
    out
}

fn delta_work(d: &Delta, loaded: Option<&Vault>, cached: Option<&Cached>, index: &RwLock<Index>) -> Vec<Prepared> {
    let (Some(v), Some(c)) = (loaded, cached) else { return Vec::new() };
    let ix = index.read().unwrap_or_else(std::sync::PoisonError::into_inner);
    let known = |p: &NotePath| match c.store.as_ref().and_then(|s| s.hash_of(p)) {
        Some(h) => Some(h),
        None => ix.source(p).map(|s| FileHash::of(s.as_bytes())),
    };
    from_delta(d, v, &c.manifest, &known, &ix)
}

fn flush_cache(cached: Option<&mut Cached>, index: &RwLock<Index>, shared: &Shared, deadline: Option<std::time::Instant>, asked: bool) {
    let Some(c) = cached else { return };
    if !asked && !c.writes {
        return;
    }
    #[expect(clippy::let_underscore_must_use, reason = "the manifest is a cache; a failed write is retried at the next flush")]
    let _ = c.manifest.flush();
    let Some(store) = c.store.as_mut() else { return };
    let ix = index.read().unwrap_or_else(std::sync::PoisonError::into_inner);
    #[expect(clippy::let_underscore_must_use, reason = "the cache is disposable; a failed flush is retried at the next one")]
    let _ = store.flush(&ix, deadline);
    shared.flushes.store(store.flushes, Ordering::Relaxed);
    shared.written.store(store.written, Ordering::Relaxed);
}

fn report_listing_failure(shared: &Shared, cached: bool, why: &quire_vault::VaultError) {
    let why = why.to_string();
    *shared.report.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
        LoadReport { cached, listing_failure: Some(why.clone()), ..LoadReport::default() };
    *shared.untold_listing_failure.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(why);
}

fn load_cached(
    vault: &Vault,
    manifest: Manifest,
    link_config: crate::relations::LinkConfig,
    index: &RwLock<Index>,
    shared: &Shared,
) -> Result<(Cached, Vec<NotePath>, Pending), quire_vault::VaultError> {
    let deltas = manifest.subscribe();
    let started = std::time::Instant::now();
    let scan = manifest.scan();
    let scanned = scan.is_ok();
    let hashed = scan.as_ref().map_or(0, |d| d.read);
    let scan_ms = ms_since(started);
    let paths = vault.notes()?;
    let notes: Vec<(NotePath, FileHash)> = paths.iter().filter_map(|p| Some((p.clone(), manifest.get(p)?.hash))).collect();
    let mut store = if scanned { Store::open(vault) } else { None };
    if let (Some(s), ms @ 1..) = (store.as_mut(), shared.test_quiet_ms.load(Ordering::Relaxed)) {
        s.set_quiet(std::time::Duration::from_millis(ms));
    }
    shared.total.store(if scanned { notes.len() } else { paths.len() }, Ordering::Relaxed);
    shared.indexed.store(0, Ordering::Relaxed);
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get).max(1);
    let mut ix = Index::new();
    ix.set_link_config_without_refresh(link_config);
    let mut texts: Pending = Vec::new();
    let install = |seg: Segment| {
        let map = ix.intern_all(&seg.table.names());
        let mut ranges = Vec::with_capacity(seg.notes.len());
        for (stored, range) in seg.notes {
            ranges.push((stored.rec.path.clone(), range));
            ix.insert_stored(stored, &map, None);
            shared.indexed.fetch_add(1, Ordering::Relaxed);
        }
        texts.push((seg.texts, ranges));
    };
    let found = match store.as_mut() {
        Some(s) => s.load(&notes, threads, install),
        None if scanned => Found { parse: notes.iter().map(|(p, _)| p.clone()).collect(), usable: false },
        None => Found { parse: paths, usable: false },
    };
    for (p, hash) in &notes {
        if !ix.contains(p) {
            continue;
        }
        let modified = manifest
            .get(p)
            .map(|r| i64::try_from(r.mtime_ns / 1_000_000).unwrap_or(i64::MAX))
            .filter(|m| *m > 0)
            .or_else(|| store.as_ref().and_then(|s| s.row_modified(p)))
            .unwrap_or(0);
        ix.set_modified(p, modified);
        if let Some(s) = store.as_mut() {
            s.note(p, *hash, modified);
        }
    }
    ix.set_source_loader(Some(loader(&texts)));
    ix.recount();
    ix.end_batch();
    shared.note_count.store(ix.len(), Ordering::Relaxed);
    {
        let mut w = index.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        *w = ix;
    }
    shared.version.fetch_add(1, Ordering::Release);
    let report = LoadReport {
        cached: true,
        cache_found: found.usable,
        from_cache: shared.indexed.load(Ordering::Relaxed),
        hashed,
        scan_ms,
        install_ms: ms_since(started) - scan_ms,
        ..LoadReport::default()
    };
    *shared.report.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = report;
    Ok((Cached { manifest, deltas, store, writes: true }, found.parse, texts))
}

type Pending = Vec<(Arc<Texts>, Vec<(NotePath, std::ops::Range<usize>)>)>;

fn loader(texts: &Pending) -> SourceLoader {
    let place_of_text: HashMap<NotePath, (usize, std::ops::Range<usize>)> =
        texts.iter().enumerate().flat_map(|(i, (_, notes))| notes.iter().map(move |(p, r)| (p.clone(), (i, r.clone())))).collect();
    let segments: Vec<Arc<Texts>> = texts.iter().map(|(t, _)| Arc::clone(t)).collect();
    let last_segment: Mutex<Option<(usize, Arc<Vec<u8>>)>> = Mutex::new(None);
    SourceLoader(Arc::new(move |p: &NotePath| {
        let (i, range) = place_of_text.get(p)?;
        let mut last = last_segment.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let all = match &*last {
            Some((j, all)) if j == i => Arc::clone(all),
            _ => {
                let all = Arc::new(segments.get(*i)?.inflate()?);
                *last = Some((*i, Arc::clone(&all)));
                all
            }
        };
        Texts::text(&all, range)
    }))
}

fn fill_texts(texts: &Pending, index: &RwLock<Index>, threads: usize) -> Vec<NotePath> {
    type Decoded = (Vec<(NotePath, String, Box<[u32]>)>, Vec<NotePath>);
    let decoded: Vec<Option<Decoded>> = crate::store::pool(texts, threads, |(t, notes)| {
        let Some(all) = t.inflate() else { return (Vec::new(), notes.iter().map(|(p, _)| p.clone()).collect()) };
        let mut ok = Vec::with_capacity(notes.len());
        let mut failed = Vec::new();
        for (p, r) in notes {
            match Texts::text(&all, r) {
                Some(text) => {
                    let starts = crate::index::line_starts(&text);
                    ok.push((p.clone(), text, starts));
                }
                None => failed.push(p.clone()),
            }
        }
        (ok, failed)
    });
    let mut filled = Vec::new();
    let mut failed = Vec::new();
    for (d, (_, notes)) in decoded.into_iter().zip(texts) {
        let (ok, bad) = d.unwrap_or_else(|| (Vec::new(), notes.iter().map(|(p, _)| p.clone()).collect()));
        filled.extend(ok);
        failed.extend(bad);
    }
    let mut ix = index.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    ix.fill_sources(filled);
    ix.set_source_loader(None);
    failed
}

#[expect(clippy::too_many_lines, reason = "one loop over the worker's messages; each arm is short")]
fn run(
    rx: &Receiver<IndexMsg>,
    index: &RwLock<Index>,
    shared: &Shared,
    sem_tx: &Sender<SemMsg>,
    scopes: &Mutex<Scopes>,
    semantic: &SharedSemantic,
) {
    let unbind = || {
        bind(shared, None);
        *semantic.write().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        scopes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).fit = None;
        shared.semantic_version.fetch_add(1, Ordering::Release);
    };
    let read = || index.read().unwrap_or_else(std::sync::PoisonError::into_inner);
    let write = || index.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut loaded: Option<Vault> = None;
    let mut cached: Option<Cached> = None;
    let mut detached = false;
    loop {
        let (first, from_scan) = match next(rx, cached.as_ref()) {
            Next::Msg(m) => (vec![*m], Vec::new()),
            Next::Delta(d) => (Vec::new(), delta_work(&d, loaded.as_ref(), cached.as_ref(), index)),
            Next::FlushDue => {
                shared.flush_wakeups.fetch_add(1, Ordering::Relaxed);
                flush_cache(cached.as_mut(), index, shared, None, false);
                continue;
            }
            Next::Closed => break,
        };
        if first.is_empty() && from_scan.is_empty() {
            continue;
        }
        shared.busy.store(true, Ordering::Relaxed);
        let mut batch = first;
        batch.extend(rx.try_iter());
        let mut from_scan = from_scan;
        if let Some(c) = &cached {
            for d in c.deltas.try_iter() {
                from_scan.extend(delta_work(&d, loaded.as_ref(), Some(c), index));
            }
        }
        let mut locked_text_may_be_fitted = false;
        let mut loaded_cached = false;
        let mut prepared: Vec<Prepared> = from_scan;
        let mut in_batch: std::collections::HashSet<NotePath> = prepared
            .iter()
            .filter_map(|it| match it {
                Prepared::Note(n, _) => Some(n.0.path.clone()),
                Prepared::Remove(p) => Some(p.clone()),
                _ => None,
            })
            .collect();
        let mut reload: Option<Index> = None;
        let mut shutdown = false;
        let mut waiters = Vec::new();
        let mut cache_waiters = Vec::new();
        let mut rebuild = false;
        let mut link_config: Option<crate::relations::LinkConfig> = None;
        let mut scanned_for_an_unlisted_path = false;
        let mut load_started: Option<std::time::Instant> = None;
        let mut bind_after: Option<Option<std::path::PathBuf>> = None;
        let mut batch: std::collections::VecDeque<IndexMsg> = batch.into();
        while let Some(msg) = batch.pop_front() {
            match msg {
                IndexMsg::Load(vault) => {
                    let folder = vault_folder(&vault);
                    let switch = holds(shared) != folder;
                    if switch {
                        unbind();
                    }
                    bind_after = switch.then_some(folder);
                    detached = false;
                    cached = None;
                    loaded = Some(vault.clone());
                    link_config = Some(crate::relations::LinkConfig::load(&vault));
                    let paths = match vault.notes() {
                        Ok(paths) => paths,
                        Err(why) => {
                            report_listing_failure(shared, false, &why);
                            if switch {
                                reload = Some(Index::new());
                                prepared.clear();
                                in_batch.clear();
                            }
                            continue;
                        }
                    };
                    shared.total.store(paths.len(), Ordering::Relaxed);
                    shared.indexed.store(0, Ordering::Relaxed);
                    shared.notes_read.store(paths.len(), Ordering::Relaxed);
                    let started = std::time::Instant::now();
                    reload = Some(index_in_batches(&vault, &paths, shared));
                    let parse_ms = ms_since(started);
                    *shared.report.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                        LoadReport { parsed: paths.len(), parse_ms, keyword_ms: parse_ms, ..LoadReport::default() };
                    load_started = Some(started);
                    prepared.clear();
                    in_batch.clear();
                }
                IndexMsg::LoadCached { vault, manifest } => {
                    let folder = vault_folder(&vault);
                    let switch = holds(shared) != folder;
                    if switch {
                        unbind();
                    }
                    bind_after = None;
                    detached = false;
                    reload = None;
                    loaded = Some(vault.clone());
                    let started = std::time::Instant::now();
                    load_started = Some(started);
                    let cfg = link_config.take().unwrap_or_else(|| crate::relations::LinkConfig::load(&vault));
                    let (mut c, mut parse, texts) = match load_cached(&vault, manifest, cfg, index, shared) {
                        Ok(loaded) => loaded,
                        Err(why) => {
                            report_listing_failure(shared, true, &why);
                            if switch {
                                cached = None;
                                reload = Some(Index::new());
                                prepared.clear();
                                in_batch.clear();
                                bind_after = Some(folder);
                            }
                            continue;
                        }
                    };
                    loaded_cached = true;
                    prepared.clear();
                    in_batch.clear();
                    if switch {
                        bind(shared, folder);
                    }
                    let installed = ms_since(started);
                    let nothing_to_parse = parse.is_empty();
                    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get).max(1);
                    let failed = fill_texts(&texts, index, threads);
                    let filled = ms_since(started);
                    let all_cached = nothing_to_parse && failed.is_empty();
                    if let Some(s) = c.store.as_mut() {
                        s.forget_rows(&failed);
                    }
                    parse.extend(failed);
                    shared.notes_read.store(parse.len(), Ordering::Relaxed);
                    for part in parse.chunks(LOAD_BATCH) {
                        let batch = parse_hashed(&vault, &c.manifest, part, shared);
                        catch_up(index, scopes, c.store.as_mut(), batch);
                    }
                    let parsed = ms_since(started);
                    {
                        let mut r = shared.report.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        r.texts_ms = filled - installed;
                        r.parse_ms = parsed - filled;
                        r.parsed = parse.len();
                        r.keyword_ms = if all_cached { installed } else { parsed };
                        let total = r.from_cache + parse.len();
                        c.writes = !shared.one_shot.load(Ordering::Relaxed)
                            || !r.cache_found
                            || parse.len() * 100 > total * PERCENT_PARSED_THAT_MAKES_A_CACHE_STALE;
                        r.writes = c.writes && c.store.is_some();
                    }
                    cached = Some(c);
                    rebuild = true;
                }
                IndexMsg::Upsert { .. } | IndexMsg::Remove(_) | IndexMsg::UpsertAttachment(_) | IndexMsg::RemoveAttachment(_)
                    if detached => {}
                IndexMsg::Detach => {
                    unbind();
                    bind_after = None;
                    detached = true;
                    cached = None;
                    loaded = None;
                    prepared.clear();
                    in_batch.clear();
                    shared.total.store(0, Ordering::Relaxed);
                    shared.indexed.store(0, Ordering::Relaxed);
                    reload = Some(Index::new());
                }
                IndexMsg::Upsert { path, source, hash } => {
                    if loaded.as_ref().is_some_and(|v| v.locked_folder(&path).is_some()) {
                        locked_text_may_be_fitted = true;
                        in_batch.insert(path.clone());
                        prepared.push(Prepared::Remove(path));
                        continue;
                    }
                    if let Some(c) = &cached
                        && !c.manifest.has(&path)
                        && (scanned_for_an_unlisted_path || {
                            scanned_for_an_unlisted_path = true;
                            c.manifest.scan().is_err() || !c.manifest.has(&path)
                        })
                    {
                        in_batch.insert(path.clone());
                        prepared.push(Prepared::Remove(path));
                        continue;
                    }
                    let file_time = loaded.as_ref().map(|v| file_ms(v, &path)).filter(|m| *m > 0);
                    let changed_earlier_in_this_batch = !in_batch.insert(path.clone());
                    if reload.is_none() && !loaded_cached && !changed_earlier_in_this_batch && read().source(&path) == Some(source.as_str())
                    {
                        if let Some(m) = file_time
                            && read().modified(&path) != Some(m)
                        {
                            prepared.push(Prepared::Touch(path, m));
                        }
                        continue;
                    }
                    prepared.push(Prepared::Note(
                        Box::new((NoteRecord::from_source(path, &source), source, file_time.unwrap_or_else(now_ms))),
                        hash,
                    ));
                }
                IndexMsg::Remove(path) => {
                    in_batch.insert(path.clone());
                    prepared.push(Prepared::Remove(path));
                }
                IndexMsg::UpsertAttachment(text) => {
                    if loaded.as_ref().is_some_and(|v| v.locked_folder(&text.path).is_some()) {
                        prepared.push(Prepared::RemoveAttachment(text.path));
                    } else {
                        prepared.push(Prepared::Attachment(text));
                    }
                }
                IndexMsg::RemoveAttachment(path) => prepared.push(Prepared::RemoveAttachment(path)),
                IndexMsg::LinkConfig(cfg) => link_config = Some(cfg),
                IndexMsg::Flush(reply) => waiters.push(reply),
                IndexMsg::PurgeCache => {
                    if let Some(s) = cached.as_mut().and_then(|c| c.store.as_mut()) {
                        s.purge();
                    }
                    locked_text_may_be_fitted = true;
                }
                IndexMsg::FlushCache(reply) => cache_waiters.push(reply),
                IndexMsg::Bound { epoch, msg } => {
                    let now = shared.binding.lock().unwrap_or_else(std::sync::PoisonError::into_inner).changes;
                    if now == epoch {
                        batch.push_front(*msg);
                    }
                }
                IndexMsg::Shutdown => shutdown = true,
            }
        }
        rebuild |= reload.is_some();
        let reloaded = reload.is_some();
        let (mut sem_changed, mut sem_removed) = (std::collections::BTreeSet::new(), std::collections::BTreeSet::new());
        let mut patched: Vec<NotePath> = Vec::new();
        let mut unlinked: Vec<NoteRecord> = Vec::new();
        let mut keys: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut shares_no_key_in_this_batch = |rec: &NoteRecord| crate::graph::note_keys(rec).into_iter().all(|k| keys.insert(k));
        let mut store = cached.as_mut().and_then(|c| c.store.as_mut());
        {
            let mut ix = write();
            if let Some(new) = reload {
                let cfg = ix.link_config().clone();
                *ix = new;
                ix.set_link_config_without_refresh(link_config.take().unwrap_or(cfg));
                ix.recount();
            }
            let mut touched: Vec<DocId> = Vec::new();
            let mut pages_changed = false;
            for item in prepared {
                match item {
                    Prepared::Note(note, hash) => {
                        let (rec, src, modified) = *note;
                        let path = rec.path.clone();
                        sem_removed.remove(&path);
                        sem_changed.insert(path.clone());
                        touched.extend(ix.doc_id(&path));
                        let new = !ix.contains(&path);
                        if !rebuild && ix.graph_patchable(&rec) && (!new || shares_no_key_in_this_batch(&rec)) {
                            patched.push(path.clone());
                        } else {
                            rebuild = true;
                        }
                        if let Some(s) = store.as_deref_mut() {
                            s.note(&path, hash.unwrap_or_else(|| FileHash::of(src.as_bytes())), modified);
                        }
                        ix.insert_record(rec, src);
                        ix.set_modified(&path, modified);
                        touched.extend(ix.doc_id(&path));
                    }
                    Prepared::Remove(path) => {
                        sem_changed.remove(&path);
                        sem_removed.insert(path.clone());
                        if let Some(old) = ix.get(&path) {
                            if !rebuild && ix.graph_removable(&path) && shares_no_key_in_this_batch(old) {
                                unlinked.push(old.clone());
                            } else {
                                rebuild = true;
                            }
                        }
                        if let Some(id) = ix.doc_id(&path) {
                            touched.push(id);
                            if let Some(fit) = scopes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).fit.as_mut() {
                                fit.removed(ix.build(), id, &path);
                            }
                        }
                        ix.remove_no_refresh(&path);
                        if let Some(s) = store.as_deref_mut() {
                            s.gone(&path);
                        }
                    }
                    Prepared::Attachment(text) => {
                        pages_changed = true;
                        ix.upsert_attachment(text);
                    }
                    Prepared::Touch(path, modified) => {
                        ix.set_modified(&path, modified);
                        if let Some(s) = store.as_deref_mut()
                            && let Some(hash) = s.hash_of(&path)
                        {
                            s.note(&path, hash, modified);
                        }
                    }
                    Prepared::RemoveAttachment(path) => {
                        pages_changed = true;
                        ix.remove_attachment(&path);
                    }
                }
            }
            if let Some(cfg) = link_config {
                rebuild |= cfg != *ix.link_config();
                ix.set_link_config_without_refresh(cfg);
            }
            if !rebuild && (!patched.is_empty() || !unlinked.is_empty()) {
                ix.patch_graph(&patched, &unlinked);
            }
            if !touched.is_empty() || pages_changed {
                touched.sort_unstable();
                touched.dedup();
                scopes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).patch(&ix, &touched, pages_changed);
            }
            ix.end_batch();
            if let Some(s) = store {
                s.settle_after_load();
            }
            shared.note_count.store(ix.len(), Ordering::Relaxed);
        }
        if rebuild {
            let started = std::time::Instant::now();
            let graph = read().build_graph();
            write().install_graph(graph);
            if let Some(t) = load_started {
                let mut r = shared.report.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                r.graph_ms = ms_since(started);
                r.total_ms = ms_since(t);
                r.notes = shared.note_count.load(Ordering::Relaxed);
            }
        }
        if let Some(Some(root)) = bind_after {
            bind(shared, Some(root));
        }
        shared.busy.store(false, Ordering::Relaxed);
        shared.version.fetch_add(1, Ordering::Release);
        if reloaded || loaded_cached {
            let _ = sem_tx.send(SemMsg::Rebuild);
        } else {
            if !sem_removed.is_empty() {
                let _ = sem_tx.send(SemMsg::Removed(sem_removed.into_iter().collect()));
            }
            if !sem_changed.is_empty() {
                let _ = sem_tx.send(SemMsg::Changed(sem_changed.into_iter().collect()));
            }
        }
        if locked_text_may_be_fitted {
            let _ = sem_tx.send(SemMsg::Taint);
        }
        for w in waiters {
            let _ = w.send(());
        }
        if !cache_waiters.is_empty() || shutdown {
            let one_shot = shared.one_shot.load(Ordering::Relaxed);
            let deadline = (shutdown && !one_shot).then(|| std::time::Instant::now() + EXIT_FLUSH_LIMIT);
            flush_cache(cached.as_mut(), index, shared, deadline, !cache_waiters.is_empty());
        }
        for w in cache_waiters {
            let _ = w.send(());
        }
        if shutdown {
            break;
        }
    }
}

struct Sem {
    since_fit: usize,
    blind_since_fit: usize,
    texts_the_fit_saw: std::collections::HashSet<u64>,
    blind_refit_at: Option<std::time::Instant>,
    fitted_at: std::time::Instant,
    fit_took: std::time::Duration,
    last_change: std::time::Instant,
    embedder: Option<(Arc<dyn crate::semantic::Embedder>, crate::semantic::VectorCache)>,
}

impl Sem {
    fn new() -> Self {
        let now = std::time::Instant::now();
        Self {
            since_fit: 0,
            blind_since_fit: 0,
            texts_the_fit_saw: std::collections::HashSet::new(),
            blind_refit_at: None,
            fitted_at: now,
            fit_took: std::time::Duration::ZERO,
            last_change: now,
            embedder: None,
        }
    }

    fn refit_due(&self, live: usize, now: std::time::Instant) -> bool {
        self.since_fit > 0
            && (self.since_fit >= (live * REFIT_AFTER_PERCENT_CHANGED / 100).max(REFIT_MIN_PASSAGES_CHANGED)
                || (now.duration_since(self.last_change) >= IDLE_REFIT_AFTER
                    && now.duration_since(self.fitted_at) >= IDLE_REFIT_MIN_FIT_AGE)
                || (self.blind_since_fit > 0
                    && self.blind_refit_at.is_none_or(|t| now.duration_since(t) >= BLIND_REFIT_MIN_GAP)
                    && (self.fit_took < FIT_CHEAP_ENOUGH_TO_REPEAT_AT_ONCE
                        || now.duration_since(self.fitted_at) >= self.fit_took * BLIND_REFIT_GAP_IN_FIT_TIMES)))
    }
}

const fn fit_time_for_refit_rule(measured: std::time::Duration) -> std::time::Duration {
    let same_on_every_machine = cfg!(test);
    if same_on_every_machine { std::time::Duration::ZERO } else { measured }
}

fn blind_among(sem: &Sem, cur: &SemanticIndex, chunks: &[crate::chunk::Chunk]) -> usize {
    let fresh: Vec<&crate::chunk::Chunk> =
        chunks.iter().filter(|c| !sem.texts_the_fit_saw.contains(&text_hash_where_a_collision_is_harmless(&c.text))).collect();
    cur.blind_to(&fresh)
}

fn text_hash_where_a_collision_is_harmless(text: &str) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::hash::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

#[cfg(test)]
pub(crate) struct RefitProbe(Sem);

#[cfg(test)]
pub(crate) fn refit_probe(now: std::time::Instant) -> RefitProbe {
    let mut s = Sem::new();
    s.fitted_at = now;
    s.last_change = now;
    RefitProbe(s)
}

#[cfg(test)]
impl RefitProbe {
    pub(crate) fn since_fit(&mut self, n: usize) {
        self.0.since_fit = n;
    }
    pub(crate) fn blind(&mut self, n: usize, fit_took: std::time::Duration) {
        self.0.blind_since_fit = n;
        self.0.fit_took = fit_took;
    }
    pub(crate) fn fitted_on(&mut self, chunks: &[crate::chunk::Chunk]) {
        self.0.texts_the_fit_saw = chunks.iter().map(|c| text_hash_where_a_collision_is_harmless(&c.text)).collect();
    }
    pub(crate) fn blind_among(&self, cur: &SemanticIndex, chunks: &[crate::chunk::Chunk]) -> usize {
        blind_among(&self.0, cur, chunks)
    }
    pub(crate) fn blind_refit_at(&mut self, t: std::time::Instant) {
        self.0.blind_refit_at = Some(t);
    }
    pub(crate) fn changed_at(&mut self, t: std::time::Instant) {
        self.0.last_change = t;
    }
    pub(crate) fn due(&self, live: usize, now: std::time::Instant) -> bool {
        self.0.refit_due(live, now)
    }
}

fn chunks_of(index: &RwLock<Index>, paths: &[NotePath]) -> Vec<crate::chunk::Chunk> {
    let mut all = Vec::new();
    each_chunks(index, paths, |chunks| all.extend(chunks));
    all
}

fn each_chunks(index: &RwLock<Index>, paths: &[NotePath], mut take: impl FnMut(Vec<crate::chunk::Chunk>)) {
    for part in paths.chunks(SEMANTIC_NOTES_PER_LOCK) {
        let mut chunks = Vec::new();
        {
            let ix = index.read().unwrap_or_else(std::sync::PoisonError::into_inner);
            for p in part {
                if let (Some(rec), Some(s)) = (ix.get(p), ix.source(p)) {
                    chunks.extend(crate::chunk::chunk_under(p, s, &rec.headings));
                }
            }
        }
        take(chunks);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EmbedderInUse {
    SetUpAgain,
    Kept,
}

fn build_full(index: &RwLock<Index>, cfg: &RwLock<SemanticConfig>, sem: &mut Sem, embedder: EmbedderInUse) -> SemanticIndex {
    let hook = cfg.read().unwrap_or_else(std::sync::PoisonError::into_inner).fit_hook.clone();
    if let Some(h) = hook {
        h();
    }
    let paths = index.read().unwrap_or_else(std::sync::PoisonError::into_inner).paths();
    let started = std::time::Instant::now();
    if embedder == EmbedderInUse::SetUpAgain {
        let setup = cfg.read().unwrap_or_else(std::sync::PoisonError::into_inner).setup.clone();
        sem.embedder = setup.map(|s| s());
    }
    let mut texts_the_fit_saw = std::collections::HashSet::new();
    let built = if let Some((e, cache)) = sem.embedder.as_mut() {
        let chunks = chunks_of(index, &paths);
        texts_the_fit_saw.extend(chunks.iter().map(|c| text_hash_where_a_collision_is_harmless(&c.text)));
        match SemanticIndex::try_with_cache(chunks.clone(), Arc::clone(e), cache) {
            Ok(ix) => {
                cfg.write().unwrap_or_else(std::sync::PoisonError::into_inner).last_error = None;
                ix
            }
            Err(e) => {
                cfg.write().unwrap_or_else(std::sync::PoisonError::into_inner).last_error = Some(e);
                sem.embedder = None;
                SemanticIndex::fit_lsa(chunks)
            }
        }
    } else {
        let mut read = crate::semantic::Read::default();
        each_chunks(index, &paths, |chunks| {
            texts_the_fit_saw.extend(chunks.iter().map(|c| text_hash_where_a_collision_is_harmless(&c.text)));
            read.add(chunks);
        });
        SemanticIndex::fit_read(read)
    };
    sem.since_fit = 0;
    sem.fitted_at = std::time::Instant::now();
    if sem.blind_since_fit > 0 {
        sem.blind_refit_at = Some(sem.fitted_at);
    }
    sem.blind_since_fit = 0;
    sem.texts_the_fit_saw = texts_the_fit_saw;
    sem.fit_took = fit_time_for_refit_rule(sem.fitted_at.duration_since(started));
    built
}

fn update(
    index: &RwLock<Index>,
    cur: &SemanticIndex,
    sem: &mut Sem,
    changed: &[NotePath],
    removed: &[NotePath],
) -> Result<SemanticIndex, String> {
    let gone: Vec<NotePath> = changed.iter().chain(removed).cloned().collect();
    let chunks = chunks_of(index, changed);
    let added = chunks.len();
    let blind = blind_among(sem, cur, &chunks);
    let cache = sem.embedder.as_mut().map(|(_, c)| c);
    let (mut next, _) = cur.updated(&gone, chunks, cache)?;
    if let Some(compact) = next.compacted() {
        next = compact;
    }
    sem.since_fit += added;
    sem.blind_since_fit += blind;
    sem.last_change = std::time::Instant::now();
    Ok(next)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Published {
    Fit,
    SameFit,
}

fn run_semantic(
    rx: &Receiver<SemMsg>,
    index: &RwLock<Index>,
    shared: &Shared,
    out: &SharedSemantic,
    cfg: &RwLock<SemanticConfig>,
    scopes: &Mutex<Scopes>,
) {
    let mut sem = Sem::new();
    let current = || out.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    let publish = |next: SemanticIndex, what: Published, epoch: u64| {
        let next = Arc::new(next);
        {
            let bound = shared.binding.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if bound.changes != epoch {
                return;
            }
            let ix = index.read().unwrap_or_else(std::sync::PoisonError::into_inner);
            let set = (what == Published::Fit).then(|| FitSet::of(&next, &ix));
            *out.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(next);
            if let Some(set) = set {
                scopes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).fit = Some(set);
            }
        }
        if what == Published::Fit {
            shared.semantic_fits.fetch_add(1, Ordering::Release);
        }
        shared.semantic_version.fetch_add(1, Ordering::Release);
    };
    loop {
        let first = match rx.recv_timeout(REFIT_RULE_CHECKED_EVERY) {
            Ok(m) => Some(m),
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => None,
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
        };
        let (mut rebuild, mut refit, mut taint) = (false, false, false);
        let (mut changed, mut removed) = (std::collections::BTreeSet::new(), std::collections::BTreeSet::new());
        let mut waiters: Vec<Sender<()>> = Vec::new();
        let mut take = |m: SemMsg, waiters: &mut Vec<Sender<()>>| -> bool {
            match m {
                SemMsg::Shutdown => return false,
                SemMsg::Flush(r) => waiters.push(r),
                SemMsg::Rebuild => rebuild = true,
                SemMsg::Refit => refit = true,
                SemMsg::Taint => {
                    taint = true;
                    refit = true;
                }
                SemMsg::Changed(ps) => {
                    for p in ps {
                        removed.remove(&p);
                        changed.insert(p);
                    }
                }
                SemMsg::Removed(ps) => {
                    for p in ps {
                        changed.remove(&p);
                        removed.insert(p);
                    }
                }
            }
            true
        };
        if let Some(m) = first {
            if !take(m, &mut waiters) {
                return;
            }
            while waiters.is_empty() {
                match rx.recv_timeout(SEMANTIC_DEBOUNCE) {
                    Ok(m) => {
                        if !take(m, &mut waiters) {
                            return;
                        }
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => break,
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
                }
            }
            for m in rx.try_iter() {
                if !take(m, &mut waiters) {
                    return;
                }
            }
        }
        let (changed, removed): (Vec<NotePath>, Vec<NotePath>) = (changed.into_iter().collect(), removed.into_iter().collect());
        shared.semantic_busy.store(true, Ordering::Relaxed);
        let epoch = shared.binding.lock().unwrap_or_else(std::sync::PoisonError::into_inner).changes;
        let cur = current();
        if rebuild || cur.is_none() && (refit || !changed.is_empty() || !removed.is_empty()) {
            let built = build_full(index, cfg, &mut sem, EmbedderInUse::SetUpAgain);
            publish(built, Published::Fit, epoch);
        } else if let Some(cur) = cur {
            let mut cur = cur;
            if taint && !cur.is_tainted() {
                let t = cur.tainted();
                publish(t, Published::SameFit, epoch);
                cur = current().unwrap_or(cur);
            }
            if !changed.is_empty() || !removed.is_empty() {
                match update(index, &cur, &mut sem, &changed, &removed) {
                    Ok(next) => {
                        publish(next, Published::SameFit, epoch);
                        cur = current().unwrap_or(cur);
                    }
                    Err(e) => {
                        cfg.write().unwrap_or_else(std::sync::PoisonError::into_inner).last_error = Some(e);
                        sem.embedder = None;
                        let built = build_full(index, cfg, &mut sem, EmbedderInUse::Kept);
                        publish(built, Published::Fit, epoch);
                        cur = current().unwrap_or(cur);
                    }
                }
            }
            if refit || cur.is_lsa() && sem.refit_due(cur.len(), std::time::Instant::now()) {
                let built = build_full(index, cfg, &mut sem, EmbedderInUse::Kept);
                publish(built, Published::Fit, epoch);
            }
        }
        shared.semantic_busy.store(false, Ordering::Relaxed);
        for w in waiters {
            let _ = w.send(());
        }
    }
}

#[cfg(test)]
#[path = "cache_tests.rs"]
mod cache_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scoped_view_never_dereferences_to_the_whole_index() {
        trait AmbiguousWhenDeref<Marker> {
            fn no_deref() {}
        }
        struct ImplementsDeref;
        impl<T> AmbiguousWhenDeref<()> for T {}
        impl<T: std::ops::Deref> AmbiguousWhenDeref<ImplementsDeref> for T {}
        <Scoped<'static> as AmbiguousWhenDeref<_>>::no_deref();
    }

    #[test]
    fn loads_and_updates_in_background() {
        let vault = Vault::in_memory(&[("A.md", "links [[B]]"), ("B.md", "# B\nbee"), ("C.md", "sea")]);
        let svc = IndexService::spawn();
        svc.load(vault);
        svc.flush();
        assert_eq!(svc.read().len(), 3);
        assert_eq!(svc.note_count(), 3);
        assert_eq!(svc.read().backlinks(&NotePath::new("B.md")).len(), 1);
        svc.upsert(NotePath::new("C.md"), "now links [[B]] too".into());
        svc.remove(NotePath::new("A.md"));
        svc.flush();
        let ix = svc.read();
        assert_eq!(ix.len(), 2);
        assert_eq!(ix.backlinks(&NotePath::new("B.md"))[0].from.as_str(), "C.md");
        assert_eq!(svc.status().indexed, 3);
        drop(ix);
        svc.flush_semantic();
        let sem = svc.semantic().expect("semantic index built");
        assert!(sem.passages().all(|(_, p)| p.path.as_str() != "A.md"));
        assert_eq!(svc.semantic_fits(), 1, "edits after the load update rows, they don't refit");
    }

    #[test]
    fn edits_patch_the_graph_and_attachments_leave_it() {
        let vault = Vault::in_memory(&[("A.md", "links [[B]]"), ("B.md", "# B\nbee"), ("C.md", "sea")]);
        let svc = IndexService::spawn();
        svc.load(vault);
        svc.flush();
        let b = NotePath::new("B.md");
        svc.upsert(NotePath::new("C.md"), "now [[B]] and [[Bee]]".into());
        svc.flush();
        let from: Vec<String> = svc.read().backlinks(&b).iter().map(|l| l.from.to_string()).collect();
        assert_eq!(from.len(), 2, "{from:?}");
        assert_eq!(svc.read().graph().unresolved().len(), 1, "[[Bee]] doesn't resolve yet");
        svc.upsert(b.clone(), "---\naliases: [Bee]\n---\n# B".into());
        svc.flush();
        assert_eq!(svc.read().backlinks(&b).len(), 3, "the new alias resolves [[Bee]]");
        assert_eq!(svc.read().graph().unresolved(), []);
        svc.upsert_attachment(crate::attach::AttachmentText {
            path: NotePath::new("x.pdf"),
            kind: crate::attach::AttachmentKind::Pdf,
            pages: vec!["[[A]]".into()],
            source_hash: "ab".into(),
            by: crate::attach::TextSource::Embedded,
        });
        svc.flush();
        assert_eq!(svc.read().backlinks(&b).len(), 3, "attachment text is no note");
        svc.upsert(NotePath::new("D.md"), "[[C]]".into());
        svc.upsert(NotePath::new("A.md"), "links [[D]]".into());
        svc.flush();
        assert_eq!(svc.read().backlinks(&NotePath::new("D.md")).len(), 1, "a link to a note added in the same batch");
        assert_eq!(svc.read().backlinks(&b).len(), 2);
    }

    #[test]
    fn attachment_text_is_stored_and_removed() {
        use crate::attach::{AttachmentKind, AttachmentText, TextSource};
        let svc = IndexService::spawn();
        let p = NotePath::new("papers/rope.pdf");
        svc.upsert_attachment(AttachmentText {
            path: p.clone(),
            kind: AttachmentKind::Pdf,
            pages: vec!["page one".into(), "page two".into()],
            source_hash: "ab".into(),
            by: TextSource::Embedded,
        });
        svc.flush();
        assert_eq!(svc.read().attachment(&p).map(|a| a.pages.len()), Some(2));
        assert_eq!(svc.read().len(), 0, "attachments aren't notes");
        svc.remove_attachment(p.clone());
        svc.flush();
        assert!(svc.read().attachment(&p).is_none());
    }
}
