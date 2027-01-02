// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use quire_sync::{Bases, Print};
use serde::{Deserialize, Serialize};

use super::disk::{open_append, sync_data, sync_folder, write_all};
use super::{Body, cant_read};

pub(super) type PackNumber = u32;
pub(super) type RecordStart = u64;
pub(super) type RecordLength = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Place(pub(super) PackNumber, pub(super) RecordStart, pub(super) RecordLength);

pub(super) const PACK_LIMIT: u64 = if cfg!(test) { 4 * 1024 } else { 16 * 1024 * 1024 };

pub(super) const DAMAGED_BASE: &str = "Part of sync's record on this device (the last synced text of some notes) was damaged. Nothing is lost: where both this device and another changed such a note, both versions are kept, one as a copy like “Plan (conflict …).md”.";

pub(super) const LENGTH_BYTES: usize = 4;
pub(super) const CODEC_AT: usize = LENGTH_BYTES + 32;
pub(super) const HEADER_BYTES: usize = CODEC_AT + 1;
pub(super) const CODEC_PLAIN: u8 = 0;
pub(super) const CODEC_DEFLATE: u8 = 1;

pub(super) fn pack_name(n: u32) -> String {
    format!("bases-{n:06}.pack")
}

pub(super) fn encode_record(p: Print, text: &str) -> Vec<u8> {
    let raw = text.as_bytes();
    let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
    let packed = z.write_all(raw).and_then(|()| z.finish()).ok().filter(|z| z.len() < raw.len());
    let (codec, bytes) = match &packed {
        Some(z) => (CODEC_DEFLATE, z.as_slice()),
        None => (CODEC_PLAIN, raw),
    };
    let mut out = Vec::with_capacity(HEADER_BYTES + bytes.len());
    out.extend_from_slice(&u32::try_from(bytes.len()).unwrap_or(u32::MAX).to_le_bytes());
    out.extend_from_slice(&p.0);
    out.push(codec);
    out.extend_from_slice(bytes);
    out
}

pub(super) fn decode_record(rec: &[u8], p: &Print) -> Option<String> {
    let len = usize::try_from(u32::from_le_bytes(rec.get(..LENGTH_BYTES)?.try_into().ok()?)).ok()?;
    if rec.get(LENGTH_BYTES..CODEC_AT)? != p.0 || rec.len() != HEADER_BYTES + len {
        return None;
    }
    let bytes = &rec[HEADER_BYTES..];
    let text = match rec[CODEC_AT] {
        CODEC_PLAIN => String::from_utf8(bytes.to_vec()).ok()?,
        CODEC_DEFLATE => {
            let mut out = String::new();
            flate2::read::DeflateDecoder::new(bytes).read_to_string(&mut out).ok()?;
            out
        }
        _ => return None,
    };
    (Print::of(&text) == *p).then_some(text)
}

#[derive(Debug)]
pub(super) struct Packs {
    pub(super) dir: PathBuf,
    pub(super) places: BTreeMap<Print, Place>,
    pub(super) lens: BTreeMap<u32, u64>,
    pub(super) active: u32,
    pub(super) unflushed: BTreeSet<u32>,
    pub(super) folder_entry_unflushed: bool,
    pub(super) damaged: bool,
    pub(super) damage_told: bool,
    pub(super) open: Option<(u32, File)>,
}

impl Packs {
    fn path(&self, n: u32) -> PathBuf {
        self.dir.join(pack_name(n))
    }

    fn read(&mut self, p: &Print) -> Result<Option<String>, String> {
        if *p == Print::of("") {
            return Ok(Some(String::new()));
        }
        let Some(Place(n, at, len)) = self.places.get(p).copied() else { return Ok(None) };
        let path = self.path(n);
        let mut f = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.forget_damaged(p);
                return Ok(None);
            }
            Err(e) => return Err(cant_read(&path, &e)),
        };
        let mut rec = vec![0u8; len as usize];
        f.seek(SeekFrom::Start(at)).map_err(|e| cant_read(&path, &e))?;
        match f.read_exact(&mut rec) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                self.forget_damaged(p);
                return Ok(None);
            }
            Err(e) => return Err(cant_read(&path, &e)),
        }
        let text = decode_record(&rec, p);
        if text.is_none() {
            self.forget_damaged(p);
        }
        Ok(text)
    }

    fn unused_number(&self) -> u32 {
        self.lens.keys().next_back().map_or(1, |n| n + 1)
    }

    fn forget_damaged(&mut self, p: &Print) {
        self.damaged = true;
        self.places.remove(p);
    }

    fn append(&mut self, p: Print, text: &str) -> Result<(), String> {
        let rec = encode_record(p, text);
        let at = self.lens.get(&self.active).copied().unwrap_or(0);
        if at > 0 && at + rec.len() as u64 > PACK_LIMIT {
            self.active = self.unused_number().max(self.active + 1);
            return self.append(p, text);
        }
        let path = self.path(self.active);
        let fresh = at == 0;
        if self.open.as_ref().is_none_or(|(n, _)| *n != self.active) {
            self.open = None;
            let opened = std::fs::create_dir_all(&self.dir).and_then(|()| open_append(&path));
            match opened {
                Ok(f) => self.open = Some((self.active, f)),
                Err(e) => return Err(format!("Couldn't save a note's synced text in {}: {e}", path.display())),
            }
        }
        let res = match self.open.as_mut() {
            Some((_, f)) => match f.metadata() {
                Ok(m) if m.len() != at => Err(std::io::Error::other("pack length changed")),
                Ok(_) => write_all(f, &rec),
                Err(e) => Err(e),
            },
            None => Err(std::io::Error::other("the pack isn't open")),
        };
        if let Err(e) = res {
            self.open = None;
            if std::fs::metadata(&path).is_ok_and(|m| m.len() != at) {
                self.lens.entry(self.active).or_insert(0);
                self.active = self.unused_number();
            }
            return Err(format!("Couldn't save a note's synced text in {}: {e}", path.display()));
        }
        self.folder_entry_unflushed |= fresh;
        self.lens.insert(self.active, at + rec.len() as u64);
        self.unflushed.insert(self.active);
        self.places.insert(p, Place(self.active, at, u32::try_from(rec.len()).unwrap_or(u32::MAX)));
        Ok(())
    }

    pub(super) fn flush(&mut self) -> Result<(), String> {
        for n in self.unflushed.clone() {
            let path = self.path(n);
            let f = OpenOptions::new().append(true).open(&path).map_err(|e| e.to_string());
            if let Err(e) = f.and_then(|f| sync_data(&f, &path).map_err(|e| e.to_string())) {
                return Err(format!("Couldn't save sync's record in {}: {e}", path.display()));
            }
            self.unflushed.remove(&n);
        }
        if self.folder_entry_unflushed {
            sync_folder(&self.dir).map_err(|e| e.to_string())?;
            self.folder_entry_unflushed = false;
        }
        Ok(())
    }

    pub(super) fn compact(&mut self, n: u32) -> Result<(), String> {
        if n == self.active {
            self.active = self.unused_number();
        }
        let moving: Vec<Print> = self.places.iter().filter(|(_, pl)| pl.0 == n).map(|(p, _)| *p).collect();
        for p in moving {
            match self.read(&p)? {
                Some(text) => self.append(p, &text)?,
                None => {
                    self.places.remove(&p);
                }
            }
        }
        self.lens.remove(&n);
        Ok(())
    }

    pub(super) fn live_bytes(&self) -> BTreeMap<u32, u64> {
        let mut out = BTreeMap::new();
        for Place(n, _, len) in self.places.values() {
            *out.entry(*n).or_insert(0) += u64::from(*len);
        }
        out
    }
}

#[derive(Debug, Clone)]
pub(in crate::vault_sync) struct PackBases(Arc<Mutex<Packs>>);

impl PackBases {
    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, Packs> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn new(dir: &Path, body: &Body) -> Self {
        let lens = body.packs.clone();
        let active = lens.iter().next_back().map_or(1, |(n, len)| if *len >= PACK_LIMIT { n + 1 } else { *n });
        Self(Arc::new(Mutex::new(Packs {
            dir: dir.to_path_buf(),
            places: body.places.clone(),
            lens,
            active,
            unflushed: BTreeSet::new(),
            folder_entry_unflushed: false,
            damaged: false,
            damage_told: false,
            open: None,
        })))
    }

    pub(in crate::vault_sync) fn take_notice(&self) -> Option<String> {
        let mut p = self.lock();
        (p.damaged && !p.damage_told).then(|| {
            p.damage_told = true;
            DAMAGED_BASE.to_string()
        })
    }
}

impl Bases for PackBases {
    fn get(&self, p: &Print) -> Result<Option<String>, String> {
        self.lock().read(p)
    }

    fn put(&mut self, p: Print, text: &str) -> Result<(), String> {
        let mut packs = self.lock();
        if p == Print::of("") || packs.places.contains_key(&p) {
            return Ok(());
        }
        packs.append(p, text)
    }
}

#[cfg(test)]
pub(super) fn texts_in(pack: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = 0;
    while at + HEADER_BYTES <= pack.len() {
        let len = u32::from_le_bytes([pack[at], pack[at + 1], pack[at + 2], pack[at + 3]]) as usize;
        let Some(rec) = pack.get(at..at + HEADER_BYTES + len) else { break };
        let mut p = [0u8; 32];
        p.copy_from_slice(&rec[LENGTH_BYTES..CODEC_AT]);
        out.extend(decode_record(rec, &Print(p)));
        at += HEADER_BYTES + len;
    }
    out
}
