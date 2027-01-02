// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use quire_base::cache::{self, Kind};
use quire_vault::changes::FileHash;
use quire_vault::{NotePath, Vault};

use crate::codec::{Reader, Stored, Writer, decode_record, encode_record};
use crate::fulltext::FullText;
use crate::index::Index;
use crate::terms::TermId;
use crate::tokenize::FastHash;

pub const DERIVE_VERSION: u32 = 1;
pub(crate) const FORMAT: u32 = 1;
pub const DIR: &str = ".quire/cache/index";
const INDEX_FILE: &str = "records.idx";
const LOCK_FILE: &str = "writer.lock";
pub(crate) const SEGMENT_NOTES: usize = 512;
const MAX_SEGMENTS: usize = 256;
const QUIET_BEFORE_FLUSH: Duration = Duration::from_secs(30);
const LONGEST_WITHOUT_FLUSH: Duration = Duration::from_mins(5);
const REMOVED_TEXT_LEAVES_WITHIN: Duration = Duration::from_mins(1);
const CRASH_LEFTOVER_AGE: Duration = Duration::from_mins(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) hash: FileHash,
    pub(crate) segment: u64,
    pub(crate) slot: u32,
    pub(crate) modified: i64,
}

fn segment_name(id: u64) -> String {
    format!("r-{id:016x}.seg")
}

fn segment_id(name: &str) -> Option<u64> {
    let hex = name.strip_prefix("r-")?.strip_suffix(".seg")?;
    (hex.len() == 16).then(|| u64::from_str_radix(hex, 16).ok()).flatten()
}

fn names_a_note(p: &str) -> bool {
    !p.is_empty()
        && !p.starts_with('/')
        && !p.contains('\\')
        && p.split('/').all(|s| !s.is_empty() && s != "." && s != ".." && !s.starts_with('.'))
}

pub(crate) fn encode_index(rows: &BTreeMap<NotePath, Row>) -> Vec<u8> {
    let mut w = Writer::default();
    w.usize(rows.len());
    for (p, r) in rows {
        w.str(p.as_str());
        w.buf.extend_from_slice(&r.hash.0);
        w.buf.extend_from_slice(&r.segment.to_le_bytes());
        w.u64(u64::from(r.slot));
        w.i64(r.modified);
    }
    w.buf
}

pub(crate) fn decode_index(body: &[u8]) -> Option<BTreeMap<NotePath, Row>> {
    let mut r = Reader::new(body);
    let n = r.count_of_items_at_least_a_byte_each()?;
    let mut rows = BTreeMap::new();
    let mut last: Option<&str> = None;
    for _ in 0..n {
        let p = r.str()?;
        if !names_a_note(p) || last.is_some_and(|l| l >= p) {
            return None;
        }
        last = Some(p);
        let hash = FileHash(r.take(32)?.try_into().ok()?);
        let segment = u64::from_le_bytes(r.take(8)?.try_into().ok()?);
        let slot = u32::try_from(r.u64()?).ok().filter(|s| (*s as usize) < SEGMENT_NOTES)?;
        let modified = r.i64()?;
        rows.insert(NotePath::new(p), Row { hash, segment, slot, modified });
    }
    r.is_empty().then_some(rows)
}

fn deflate(b: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::DeflateEncoder::new(Vec::with_capacity(b.len() / 3), flate2::Compression::new(2));
    if e.write_all(b).is_err() {
        return Vec::new();
    }
    e.finish().unwrap_or_default()
}

fn inflate(b: &[u8], len: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    out.try_reserve_exact(len).ok()?;
    let mut d = flate2::read::DeflateDecoder::new(b);
    (&mut d).take(len as u64 + 1).read_to_end(&mut out).ok()?;
    (out.len() == len).then_some(out)
}

pub(crate) struct Entry<'a> {
    pub(crate) rec: &'a crate::NoteRecord,
    pub(crate) content: Vec<(TermId, u32)>,
    pub(crate) bm25: Vec<(TermId, f32)>,
    pub(crate) len: f32,
    pub(crate) source: &'a str,
}

pub(crate) fn entry<'a>(ix: &'a Index, p: &NotePath) -> Option<Entry<'a>> {
    let rec = ix.get(p)?;
    let source = ix.source(p)?;
    let ft = ix.fulltext();
    let doc = ft.doc_id(p)?;
    let bm25 = ft.doc_terms(doc).iter().map(|t| (t, ft.weight(t, doc).unwrap_or(0.0))).collect();
    Some(Entry { rec, content: rec.terms.iter().collect(), bm25, len: ft.doc_len(doc)?, source })
}

pub(crate) fn encode_segment(ft: &FullText, entries: &[Entry<'_>]) -> Vec<u8> {
    let used = entries.iter().flat_map(|e| e.content.iter().map(|(t, _)| *t).chain(e.bm25.iter().map(|(t, _)| *t)));
    let mut ids: HashMap<TermId, u32, FastHash> = used.map(|t| (t, 0)).collect();
    let mut table: Vec<(&str, TermId)> = ids.keys().map(|t| (ft.term(*t), *t)).collect();
    table.sort_unstable();
    for (i, (_, t)) in table.iter().enumerate() {
        ids.insert(*t, u32::try_from(i).unwrap_or(u32::MAX));
    }
    let mut a = Writer::default();
    let mut b = Vec::new();
    for e in entries {
        let mut content: Vec<(u32, u32)> = e.content.iter().map(|(t, n)| (ids[t], *n)).collect();
        let mut bm25: Vec<(u32, f32)> = e.bm25.iter().map(|(t, f)| (ids[t], *f)).collect();
        content.sort_unstable_by_key(|(t, _)| *t);
        bm25.sort_unstable_by_key(|(t, _)| *t);
        encode_record(&mut a, e.rec, &content, &bm25, e.len);
        a.usize(e.source.len());
        b.extend_from_slice(e.source.as_bytes());
    }
    let mut w = Writer::default();
    w.usize(table.len());
    for (name, _) in &table {
        w.str(name);
    }
    w.usize(entries.len());
    for section in [&a.buf, &b] {
        w.usize(section.len());
        w.bytes(&deflate(section));
    }
    w.buf
}

#[derive(Debug)]
pub(crate) struct Texts {
    deflated: Vec<u8>,
    len: usize,
}

impl Texts {
    pub(crate) fn inflate(&self) -> Option<Vec<u8>> {
        inflate(&self.deflated, self.len)
    }

    pub(crate) fn text(all: &[u8], range: &std::ops::Range<usize>) -> Option<String> {
        std::str::from_utf8(all.get(range.clone())?).ok().map(str::to_string)
    }
}

#[derive(Debug, Default)]
pub(crate) struct Table {
    text: String,
    ends: Vec<u32>,
}

impl Table {
    fn read(r: &mut Reader<'_>) -> Option<Self> {
        let n = r.count_of_items_at_least_a_byte_each()?;
        let mut t = Self { text: String::new(), ends: Vec::with_capacity(n) };
        for _ in 0..n {
            t.text.push_str(r.str()?);
            t.ends.push(u32::try_from(t.text.len()).ok()?);
        }
        Some(t)
    }

    pub(crate) const fn len(&self) -> usize {
        self.ends.len()
    }

    pub(crate) fn names(&self) -> Vec<&str> {
        let mut from = 0;
        self.ends.iter().map(|end| &self.text[std::mem::replace(&mut from, *end as usize)..*end as usize]).collect()
    }
}

pub(crate) struct Segment {
    pub(crate) table: Table,
    pub(crate) notes: Vec<(Stored, std::ops::Range<usize>)>,
    pub(crate) texts: std::sync::Arc<Texts>,
}

pub(crate) fn decode_segment(body: &[u8]) -> Option<Segment> {
    let mut r = Reader::new(body);
    let table = Table::read(&mut r)?;
    let n = r.usize().filter(|n| (1..=SEGMENT_NOTES).contains(n))?;
    let a_len = r.usize()?;
    let a = inflate(r.bytes()?, a_len)?;
    let b_len = r.usize()?;
    let texts = Texts { deflated: r.bytes()?.to_vec(), len: b_len };
    if !r.is_empty() {
        return None;
    }
    let mut ra = Reader::new(&a);
    let mut at = 0usize;
    let mut notes = Vec::with_capacity(n);
    for _ in 0..n {
        let stored = decode_record(&mut ra, table.len())?;
        let len = ra.usize()?;
        let end = at.checked_add(len)?;
        notes.push((stored, at..end));
        at = end;
    }
    (ra.is_empty() && at == b_len).then(|| Segment { table, notes, texts: std::sync::Arc::new(texts) })
}

pub(crate) fn pool<T: Sync, R: Send>(jobs: &[T], threads: usize, f: impl Fn(&T) -> R + Sync) -> Vec<Option<R>> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut slots: Vec<Option<R>> = (0..jobs.len()).map(|_| None).collect();
    std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads.clamp(1, jobs.len().max(1)))
            .map(|_| {
                s.spawn(|| {
                    crate::background::lower_priority();
                    let mut done = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(job) = jobs.get(i) else { break done };
                        done.push((i, f(job)));
                    }
                })
            })
            .collect();
        for w in workers {
            for (i, r) in w.join().unwrap_or_default() {
                slots[i] = Some(r);
            }
        }
    });
    slots
}

pub(crate) fn pool_in_order<T: Sync, R: Send>(
    jobs: &[T],
    threads: usize,
    f: impl Fn(&T) -> R + Sync,
    mut each: impl FnMut(&T, Option<R>) -> bool,
) {
    let threads = threads.clamp(1, jobs.len().max(1));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let (tx, rx) = crossbeam_channel::bounded(threads);
    std::thread::scope(|s| {
        let (next, f) = (&next, &f);
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                let tx = tx.clone();
                s.spawn(move || {
                    crate::background::lower_priority();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(job) = jobs.get(i) else { break };
                        if tx.send((i, f(job))).is_err() {
                            break;
                        }
                    }
                })
            })
            .collect();
        drop(tx);
        let mut ahead = BTreeMap::new();
        let mut at = 0;
        let mut go = true;
        while go && at < jobs.len() {
            if let Ok((i, r)) = rx.recv() {
                ahead.insert(i, r);
                while go && let Some(r) = ahead.remove(&at) {
                    go = each(&jobs[at], Some(r));
                    at += 1;
                }
            } else {
                go = each(&jobs[at], ahead.remove(&at));
                at += 1;
            }
        }
        drop(rx);
        for w in workers {
            drop(w.join());
        }
    });
}

fn newer_format(path: &Path) -> bool {
    let mut h = [0u8; 14];
    let Ok(mut f) = File::open(path) else { return false };
    f.read_exact(&mut h).is_ok()
        && h[..8] == cache::MAGIC
        && u16::from_le_bytes([h[8], h[9]]) == Kind::RECORDS_INDEX.0
        && u32::from_le_bytes([h[10], h[11], h[12], h[13]]) > FORMAT
}

fn any_locked<'a>(vault: &Vault, paths: impl IntoIterator<Item = &'a NotePath>) -> bool {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    paths.into_iter().any(|p| {
        let folder = p.as_str().rsplit_once('/').map_or("", |(f, _)| f);
        seen.insert(folder) && vault.locked_folder(p).is_some()
    })
}

#[cfg(test)]
thread_local! {
    pub(crate) static WRITES_LEFT_BEFORE_THE_CRASH: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

fn put(path: &Path, kind: Kind, body: &[u8]) -> std::io::Result<cache::Written> {
    #[cfg(test)]
    if let Some(n) = WRITES_LEFT_BEFORE_THE_CRASH.get() {
        if n == 0 {
            return Err(std::io::Error::other("stopped by the test"));
        }
        WRITES_LEFT_BEFORE_THE_CRASH.set(Some(n - 1));
    }
    cache::write(path, kind, FORMAT, DERIVE_VERSION, body)
}

#[derive(Default)]
pub(crate) struct Found {
    pub(crate) parse: Vec<NotePath>,
    pub(crate) usable: bool,
}

pub(crate) struct Store {
    dir: PathBuf,
    vault: Vault,
    lock: Option<File>,
    rows: BTreeMap<NotePath, Row>,
    current: HashMap<NotePath, (FileHash, i64)>,
    dirty: BTreeSet<NotePath>,
    first_change: Option<Instant>,
    last_change: Option<Instant>,
    removed_text_since: Option<Instant>,
    left_to_a_newer_build: bool,
    segments_with_a_stale_copy: BTreeSet<u64>,
    rows_checked_as_writer: bool,
    quiet: Duration,
    pub(crate) flushes: u64,
    pub(crate) written: u64,
}

impl Store {
    pub(crate) fn open(vault: &Vault) -> Option<Self> {
        let dir = vault.storage().absolute(&NotePath::new(DIR))?;
        quire_base::fs::sweep_leftovers(&dir, CRASH_LEFTOVER_AGE);
        Some(Self {
            dir,
            vault: vault.clone(),
            lock: None,
            rows: BTreeMap::new(),
            current: HashMap::new(),
            dirty: BTreeSet::new(),
            first_change: None,
            last_change: None,
            removed_text_since: None,
            left_to_a_newer_build: false,
            segments_with_a_stale_copy: BTreeSet::new(),
            rows_checked_as_writer: false,
            quiet: QUIET_BEFORE_FLUSH,
            flushes: 0,
            written: 0,
        })
    }

    pub(crate) fn purge(&mut self) {
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            if e.file_name() != LOCK_FILE {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "a file already gone is what was wanted; the rest are retried at the next purge"
                )]
                let _ = std::fs::remove_file(e.path());
            }
        }
        self.rows.clear();
        self.dirty.extend(self.current.keys().cloned());
        self.touch();
    }

    pub(crate) fn load(&mut self, notes: &[(NotePath, FileHash)], threads: usize, mut install: impl FnMut(Segment)) -> Found {
        let index_file = self.dir.join(INDEX_FILE);
        let Some(rows) = cache::read(&index_file, Kind::RECORDS_INDEX, FORMAT, DERIVE_VERSION).and_then(|b| decode_index(&b)) else {
            if !newer_format(&index_file) && self.is_writer_or_takes_the_free_lock() {
                self.purge();
            }
            return Found { parse: notes.iter().map(|(p, _)| p.clone()).collect(), usable: false };
        };
        if any_locked(&self.vault, rows.keys()) {
            self.purge();
            return Found { parse: notes.iter().map(|(p, _)| p.clone()).collect(), usable: false };
        }
        let mut wanted: BTreeMap<u64, Vec<(u32, NotePath)>> = BTreeMap::new();
        let mut parse = Vec::new();
        for (p, hash) in notes {
            match rows.get(p) {
                Some(r) if r.hash == *hash => wanted.entry(r.segment).or_default().push((r.slot, p.clone())),
                _ => parse.push(p.clone()),
            }
        }
        let jobs: Vec<(u64, Vec<(u32, NotePath)>)> = wanted.into_iter().collect();
        let dir = &self.dir;
        let mut lost: Vec<NotePath> = Vec::new();
        pool_in_order(
            &jobs,
            threads,
            |(id, want)| read_segment(dir, *id, want),
            |(_, want), read| {
                let (seg, missed) = read.unwrap_or_else(|| (None, want.iter().map(|(_, p)| p.clone()).collect()));
                lost.extend(missed);
                if let Some(seg) = seg {
                    install(seg);
                }
                true
            },
        );
        let mut rows = rows;
        for p in &lost {
            if let Some(r) = rows.remove(p) {
                self.segments_with_a_stale_copy.insert(r.segment);
            }
        }
        parse.extend(lost);
        self.rows = rows;
        if !self.segments_with_a_stale_copy.is_empty() {
            self.removed_text_since.get_or_insert_with(Instant::now);
            self.touch();
        }
        Found { parse, usable: true }
    }

    pub(crate) fn note(&mut self, p: &NotePath, hash: FileHash, modified: i64) {
        let was = self.current.insert(p.clone(), (hash, modified)).map(|(h, _)| h);
        if self.rows.get(p).map(|r| r.hash) != Some(hash) {
            self.dirty.insert(p.clone());
        }
        if was != Some(hash) {
            self.touch();
        }
    }

    pub(crate) fn gone(&mut self, p: &NotePath) {
        self.current.remove(p);
        self.dirty.remove(p);
        if self.rows.contains_key(p) {
            self.removed_text_since.get_or_insert_with(Instant::now);
            self.touch();
        }
    }

    pub(crate) fn settle_after_load(&mut self) {
        if self.rows.keys().any(|p| !self.current.contains_key(p)) {
            self.removed_text_since.get_or_insert_with(Instant::now);
            self.touch();
        }
    }

    pub(crate) fn hash_of(&self, p: &NotePath) -> Option<FileHash> {
        self.current.get(p).map(|(h, _)| *h)
    }

    pub(crate) fn forget_rows(&mut self, paths: &[NotePath]) {
        for p in paths {
            if let Some(r) = self.rows.remove(p) {
                self.segments_with_a_stale_copy.insert(r.segment);
                self.removed_text_since.get_or_insert_with(Instant::now);
            }
        }
    }

    pub(crate) fn row_modified(&self, p: &NotePath) -> Option<i64> {
        self.rows.get(p).map(|r| r.modified)
    }

    fn touch(&mut self) {
        let now = Instant::now();
        self.first_change.get_or_insert(now);
        self.last_change = Some(now);
    }

    pub(crate) fn due(&self) -> Option<Instant> {
        if self.left_to_a_newer_build {
            return None;
        }
        let last = self.last_change? + self.quiet;
        let first = self.first_change? + LONGEST_WITHOUT_FLUSH;
        let due = last.min(first);
        Some(self.removed_text_since.map_or(due, |r| due.min(r + REMOVED_TEXT_LEAVES_WITHIN)))
    }

    pub(crate) const fn set_quiet(&mut self, quiet: Duration) {
        self.quiet = quiet;
    }

    fn is_writer_or_takes_the_free_lock(&mut self) -> bool {
        if self.lock.is_some() {
            return true;
        }
        if std::fs::create_dir_all(&self.dir).is_err() {
            return false;
        }
        let Ok(file) = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(self.dir.join(LOCK_FILE)) else {
            return false;
        };
        if file.try_lock().is_ok() {
            self.lock = Some(file);
            true
        } else {
            false
        }
    }

    pub(crate) fn flush(&mut self, ix: &Index, deadline: Option<Instant>) -> std::io::Result<bool> {
        let done = self.try_flush(ix, deadline);
        let wait_for_the_next_flush = !matches!(done, Ok(true));
        if wait_for_the_next_flush {
            let now = Instant::now();
            if self.first_change.is_some() || !self.dirty.is_empty() {
                (self.first_change, self.last_change) = (Some(now), Some(now));
            }
            self.removed_text_since = self.removed_text_since.map(|_| now);
        }
        done
    }

    fn try_flush(&mut self, ix: &Index, deadline: Option<Instant>) -> std::io::Result<bool> {
        if self.left_to_a_newer_build || !self.is_writer_or_takes_the_free_lock() {
            return Ok(false);
        }
        if !self.rows_checked_as_writer {
            self.rows_checked_as_writer = true;
            self.drop_rows_without_segment();
        }
        if newer_format(&self.dir.join(INDEX_FILE)) {
            self.left_to_a_newer_build = true;
            return Ok(false);
        }
        let still_true = |p: &NotePath, r: &Row, s: &Self| !s.dirty.contains(p) && s.current.get(p).is_some_and(|(h, _)| *h == r.hash);
        let dead: BTreeSet<u64> = self
            .rows
            .iter()
            .filter(|(p, r)| !still_true(p, r, self))
            .map(|(_, r)| r.segment)
            .chain(self.segments_with_a_stale_copy.iter().copied())
            .collect();
        let mut kept: BTreeMap<NotePath, Row> =
            self.rows.iter().filter(|(p, r)| still_true(p, r, self)).map(|(p, r)| (p.clone(), *r)).collect();
        let segments: BTreeSet<u64> = kept.values().map(|r| r.segment).collect();
        let rewrite_all = segments.len() > MAX_SEGMENTS;
        let mut write: BTreeSet<NotePath> = self.dirty.iter().filter(|p| self.current.contains_key(*p)).cloned().collect();
        kept.retain(|p, r| {
            let again = rewrite_all || dead.contains(&r.segment);
            if again {
                write.insert(p.clone());
            }
            !again
        });
        let write: Vec<NotePath> = write.into_iter().filter(|p| ix.get(p).is_some() && ix.source(p).is_some()).collect();
        if write.is_empty()
            && self.segments_with_a_stale_copy.is_empty()
            && kept.len() == self.rows.len()
            && self.dir.join(INDEX_FILE).exists()
        {
            (self.first_change, self.last_change, self.removed_text_since) = (None, None, None);
            return Ok(true);
        }
        let mut rows = kept;
        let parts: Vec<&[NotePath]> = write.chunks(SEGMENT_NOTES).collect();
        let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        let encode = |part: &&[NotePath]| {
            let entries: Vec<Entry<'_>> = part.iter().filter_map(|p| entry(ix, p)).collect();
            let paths: Vec<&NotePath> = entries.iter().map(|e| &e.rec.path).collect();
            let body = if entries.is_empty() { Vec::new() } else { encode_segment(ix.fulltext(), &entries) };
            (paths, body)
        };
        let mut written = 0;
        let mut put = Ok(true);
        pool_in_order(&parts, threads, encode, |_, encoded| {
            let Some((paths, body)) = encoded else {
                put = Err(std::io::Error::other("a segment could not be encoded"));
                return false;
            };
            if !paths.is_empty() {
                put = self.put_segment(&paths, &body, &mut rows);
                if !matches!(put, Ok(true)) {
                    return false;
                }
            }
            written += 1;
            deadline.is_none_or(|d| Instant::now() <= d)
        });
        if !put? {
            return Ok(false);
        }
        let left: BTreeSet<NotePath> = parts[written..].iter().flat_map(|p| p.iter().cloned()).collect();
        let paths: Vec<&NotePath> = rows.keys().collect();
        if !self.put_unless_a_folder_is_locked(&self.dir.join(INDEX_FILE), Kind::RECORDS_INDEX, &encode_index(&rows), &paths)? {
            return Ok(false);
        }
        let live: BTreeSet<u64> = rows.values().map(|r| r.segment).collect();
        self.rows = rows;
        self.flushes += 1;
        self.segments_with_a_stale_copy.clear();
        self.removed_text_since = None;
        self.delete_unreferenced(&live);
        let done = left.is_empty();
        self.dirty = left;
        if done {
            (self.first_change, self.last_change) = (None, None);
        }
        Ok(done)
    }

    fn put_segment(&mut self, paths: &[&NotePath], body: &[u8], rows: &mut BTreeMap<NotePath, Row>) -> std::io::Result<bool> {
        let (id, file) = loop {
            let id =
                u64::from_le_bytes(quire_base::rand::bytes::<8>().map_err(|e| std::io::Error::other(format!("a segment name: {e:?}")))?);
            let file = self.dir.join(segment_name(id));
            if !file.exists() {
                break (id, file);
            }
        };
        if !self.put_unless_a_folder_is_locked(&file, Kind::RECORDS_SEGMENT, body, paths)? {
            return Ok(false);
        }
        for (slot, p) in paths.iter().enumerate() {
            let (hash, modified) = self.current[*p];
            rows.insert((*p).clone(), Row { hash, segment: id, slot: u32::try_from(slot).unwrap_or(u32::MAX), modified });
        }
        Ok(true)
    }

    fn put_unless_a_folder_is_locked(&mut self, file: &Path, kind: Kind, body: &[u8], paths: &[&NotePath]) -> std::io::Result<bool> {
        if any_locked(&self.vault, paths.iter().copied()) {
            self.purge();
            return Ok(false);
        }
        self.written = self.written.saturating_add(u64::try_from(body.len()).unwrap_or(u64::MAX));
        match put(file, kind, body)? {
            cache::Written::KeptNewer => {
                self.left_to_a_newer_build = true;
                return Ok(false);
            }
            cache::Written::Written => {}
        }
        if any_locked(&self.vault, paths.iter().copied()) {
            #[expect(clippy::let_underscore_must_use, reason = "the purge below removes it again if this failed")]
            let _ = std::fs::remove_file(file);
            self.purge();
            return Ok(false);
        }
        Ok(true)
    }

    fn drop_rows_without_segment(&mut self) {
        let ids: BTreeSet<u64> = self.rows.values().map(|r| r.segment).collect();
        let gone: BTreeSet<u64> = ids.into_iter().filter(|id| !self.dir.join(segment_name(*id)).exists()).collect();
        if gone.is_empty() {
            return;
        }
        let lost: Vec<NotePath> = self.rows.iter().filter(|(_, r)| gone.contains(&r.segment)).map(|(p, _)| p.clone()).collect();
        for p in lost {
            self.rows.remove(&p);
            if self.current.contains_key(&p) {
                self.dirty.insert(p);
            }
        }
    }

    fn delete_unreferenced(&self, live: &BTreeSet<u64>) {
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if segment_id(&name).is_some_and(|id| !live.contains(&id)) {
                #[expect(clippy::let_underscore_must_use, reason = "a segment that can't be deleted now is deleted by the next flush")]
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

fn read_segment(dir: &Path, id: u64, want: &[(u32, NotePath)]) -> (Option<Segment>, Vec<NotePath>) {
    let all_missed = || want.iter().map(|(_, p)| p.clone()).collect();
    let Some(mut seg) =
        cache::read(&dir.join(segment_name(id)), Kind::RECORDS_SEGMENT, FORMAT, DERIVE_VERSION).and_then(|b| decode_segment(&b))
    else {
        return (None, all_missed());
    };
    let mut slots: Vec<Option<(Stored, std::ops::Range<usize>)>> = seg.notes.drain(..).map(Some).collect();
    let mut missed = Vec::new();
    for (slot, p) in want {
        match slots.get_mut(*slot as usize).and_then(Option::take) {
            Some(n) if n.0.rec.path == *p => seg.notes.push(n),
            _ => missed.push(p.clone()),
        }
    }
    (Some(seg), missed)
}
