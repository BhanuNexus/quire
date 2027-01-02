// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::io::Read as _;
use std::path::Path;

use sha2::{Digest as _, Sha256};

use crate::fs::Options;

pub const MAGIC: [u8; 8] = *b"QUIRECA2";

const HASH_LEN: usize = 32;
const RESERVED_FLAGS: std::ops::Range<usize> = 18..22;
const NO_FLAGS: [u8; 4] = [0; 4];
pub const HEADER_LEN: usize = 8 + 2 + 4 + 4 + NO_FLAGS.len() + 8 + HASH_LEN;

const HASHED: usize = HEADER_LEN - HASH_LEN;
const READ_CHUNK: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Kind(pub u16);

impl Kind {
    pub const MANIFEST: Self = Self(1);
    pub const RECORDS_INDEX: Self = Self(2);
    pub const RECORDS_SEGMENT: Self = Self(3);
    pub const PASSAGES_INDEX: Self = Self(4);
    pub const PASSAGES_SEGMENT: Self = Self(5);
    pub const LSA_MODEL: Self = Self(6);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "a cache left alone was not written"]
pub enum Written {
    Written,
    KeptNewer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Header {
    kind: Kind,
    format: u32,
    builder: u32,
    body_len: u64,
    hash: [u8; HASH_LEN],
}

impl Header {
    fn encode(&self) -> [u8; HEADER_LEN] {
        let mut h = [0u8; HEADER_LEN];
        h[..8].copy_from_slice(&MAGIC);
        h[8..10].copy_from_slice(&self.kind.0.to_le_bytes());
        h[10..14].copy_from_slice(&self.format.to_le_bytes());
        h[14..18].copy_from_slice(&self.builder.to_le_bytes());
        h[RESERVED_FLAGS].copy_from_slice(&NO_FLAGS);
        h[22..30].copy_from_slice(&self.body_len.to_le_bytes());
        h[30..].copy_from_slice(&self.hash);
        h
    }

    fn decode(h: &[u8; HEADER_LEN]) -> Option<Self> {
        let (magic, rest) = h.split_first_chunk::<8>()?;
        if *magic != MAGIC {
            return None;
        }
        let (kind, rest) = rest.split_first_chunk::<2>()?;
        let (format, rest) = rest.split_first_chunk::<4>()?;
        let (builder, rest) = rest.split_first_chunk::<4>()?;
        let (_flags, rest) = rest.split_first_chunk::<4>()?;
        let (body_len, rest) = rest.split_first_chunk::<8>()?;
        let hash: [u8; HASH_LEN] = rest.try_into().ok()?;
        Some(Self {
            kind: Kind(u16::from_le_bytes(*kind)),
            format: u32::from_le_bytes(*format),
            builder: u32::from_le_bytes(*builder),
            body_len: u64::from_le_bytes(*body_len),
            hash,
        })
    }
}

fn read_header(file: &mut std::fs::File) -> Option<(Header, [u8; HEADER_LEN])> {
    let mut raw = [0u8; HEADER_LEN];
    file.read_exact(&mut raw).ok()?;
    Some((Header::decode(&raw)?, raw))
}

fn is_whole(file_len: u64, h: &Header) -> bool {
    file_len.checked_sub(HEADER_LEN as u64) == Some(h.body_len)
}

fn hasher_after(raw: &[u8; HEADER_LEN]) -> Sha256 {
    let mut hasher = Sha256::new();
    hasher.update(&raw[..HASHED]);
    hasher
}

fn body_matches_header(file: &mut std::fs::File, h: &Header, raw: &[u8; HEADER_LEN]) -> bool {
    if !file.metadata().is_ok_and(|m| is_whole(m.len(), h)) {
        return false;
    }
    let mut hasher = hasher_after(raw);
    let mut buf = vec![0u8; READ_CHUNK];
    let mut seen = 0u64;
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                hasher.update(&buf[..n]);
                seen += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return false,
        }
    }
    seen == h.body_len && hasher.finalize().as_slice() == h.hash
}

pub fn read(path: &Path, kind: Kind, format: u32, builder: u32) -> Option<Vec<u8>> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let (h, raw) = read_header(&mut file)?;
    if h.kind != kind || h.format != format || h.builder != builder {
        return None;
    }
    if !is_whole(len, &h) {
        return None;
    }
    let n = usize::try_from(h.body_len).ok()?;
    let mut body = Vec::new();
    body.try_reserve_exact(n).ok()?;
    file.take(h.body_len).read_to_end(&mut body).ok()?;
    let mut hasher = hasher_after(&raw);
    hasher.update(&body);
    if body.len() != n || hasher.finalize().as_slice() != h.hash {
        return None;
    }
    Some(body)
}

pub fn write(path: &Path, kind: Kind, format: u32, builder: u32, body: &[u8]) -> std::io::Result<Written> {
    if let Ok(mut old) = std::fs::File::open(path)
        && let Some((h, raw)) = read_header(&mut old)
        && h.kind == kind
        && h.format > format
        && body_matches_header(&mut old, &h, &raw)
    {
        return Ok(Written::KeptNewer);
    }
    let mut raw = Header { kind, format, builder, body_len: body.len() as u64, hash: [0; HASH_LEN] }.encode();
    let mut hasher = hasher_after(&raw);
    hasher.update(body);
    raw[HASHED..].copy_from_slice(&hasher.finalize());
    crate::fs::write_atomic_parts(path, &[&raw, body], Options::STATE.lazy())?;
    Ok(Written::Written)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, Instant};

    use super::*;

    const K: Kind = Kind(9);

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn a_body_comes_back_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cache").join("thing");
        assert_eq!(write(&p, K, 3, 7, b"hello").unwrap(), Written::Written);
        assert_eq!(read(&p, K, 3, 7).as_deref(), Some(&b"hello"[..]));
        assert_eq!(write(&p, K, 3, 7, b"").unwrap(), Written::Written);
        assert_eq!(read(&p, K, 3, 7).as_deref(), Some(&b""[..]));
        assert_eq!(fs::read(&p).unwrap().len(), HEADER_LEN);
        assert_eq!(&fs::read(&p).unwrap()[..8], b"QUIRECA2");
        assert_eq!(names(&dir.path().join("cache")), ["thing"], "no temporary file left");
    }

    #[test]
    fn any_doubt_is_no_cache() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c");
        assert_eq!(read(&p, K, 1, 1), None, "missing");
        assert_eq!(write(&p, K, 1, 1, b"some body bytes").unwrap(), Written::Written);
        let good = fs::read(&p).unwrap();
        assert!(read(&p, K, 1, 1).is_some());
        assert_eq!(read(&p, Kind(10), 1, 1), None, "another kind");
        assert_eq!(read(&p, K, 2, 1), None, "another format");
        assert_eq!(read(&p, K, 0, 1), None, "an older format");
        assert_eq!(read(&p, K, 1, 2), None, "another builder");
        let damaged = |f: &dyn Fn(&mut Vec<u8>)| {
            let mut b = good.clone();
            f(&mut b);
            fs::write(&p, &b).unwrap();
            read(&p, K, 1, 1)
        };
        assert_eq!(damaged(&|b| b[0] = b'X'), None, "wrong magic");
        assert_eq!(damaged(&|b| b.truncate(HEADER_LEN - 1)), None, "short file");
        assert_eq!(damaged(&|b| b.clear()), None, "empty file");
        assert_eq!(damaged(&|b| b.truncate(b.len() - 1)), None, "truncated body");
        assert_eq!(damaged(&|b| b.push(0)), None, "a byte too many");
        for i in 0..good.len() {
            assert_eq!(damaged(&|b| b[i] ^= 0x01), None, "byte {i} flipped");
        }
        assert_eq!(damaged(&|b| b[7] = b'1'), None, "QUIRECA1, whose hash left out the header, is never trusted");
        assert_eq!(damaged(&|b| b[22..30].copy_from_slice(&u64::MAX.to_le_bytes())), None, "a length bigger than the file");
        assert_eq!(read(dir.path(), K, 1, 1), None, "a folder where the file should be");
    }

    #[test]
    fn a_newer_format_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c");
        assert_eq!(write(&p, K, 5, 1, b"from a newer build").unwrap(), Written::Written);
        assert_eq!(write(&p, K, 4, 1, b"mine").unwrap(), Written::KeptNewer);
        assert_eq!(read(&p, K, 5, 1).as_deref(), Some(&b"from a newer build"[..]));
        assert_eq!(write(&p, K, 5, 2, b"same format").unwrap(), Written::Written);
        assert_eq!(write(&p, K, 6, 2, b"newer").unwrap(), Written::Written);
        assert_eq!(write(&p, Kind(10), 1, 1, b"other kind").unwrap(), Written::Written);
        assert_eq!(read(&p, Kind(10), 1, 1).as_deref(), Some(&b"other kind"[..]));
        fs::write(&p, b"junk").unwrap();
        assert_eq!(write(&p, K, 1, 1, b"x").unwrap(), Written::Written);
        assert_eq!(read(&p, K, 1, 1).as_deref(), Some(&b"x"[..]));
    }

    type Damage<'a> = (&'a str, &'a dyn Fn(&mut Vec<u8>));

    #[test]
    fn a_damaged_file_that_only_looks_newer_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c");
        assert_eq!(write(&p, K, 1, 1, b"a body of some length").unwrap(), Written::Written);
        let good = fs::read(&p).unwrap();
        let cases: [Damage<'_>; 5] = [
            ("format bit alone", &|b| b[13] ^= 0x01),
            ("format bit and a body byte", &|b| {
                b[13] ^= 0x01;
                b[HEADER_LEN] ^= 0x01;
            }),
            ("format bit and the hash", &|b| {
                b[13] ^= 0x01;
                b[40] ^= 0x01;
            }),
            ("format bit and a truncated body", &|b| {
                b[13] ^= 0x01;
                b.truncate(b.len() - 1);
            }),
            ("format bit and the length", &|b| {
                b[13] ^= 0x01;
                b[22] ^= 0x01;
            }),
        ];
        for (what, damage) in cases {
            let mut b = good.clone();
            damage(&mut b);
            fs::write(&p, &b).unwrap();
            assert_eq!(write(&p, K, 1, 1, b"mine").unwrap(), Written::Written, "{what}");
            assert_eq!(read(&p, K, 1, 1).as_deref(), Some(&b"mine"[..]), "{what}");
            fs::write(&p, &good).unwrap();
        }
        assert_eq!(write(&p, K, 2, 1, b"newer").unwrap(), Written::Written);
        assert_eq!(write(&p, K, 1, 1, b"mine").unwrap(), Written::KeptNewer);
    }

    #[test]
    fn a_failed_write_leaves_the_old_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c");
        assert_eq!(write(&p, K, 1, 1, b"old").unwrap(), Written::Written);
        assert!(crate::fs::failing(|| write(&p, K, 1, 1, b"new")).is_err());
        assert_eq!(read(&p, K, 1, 1).as_deref(), Some(&b"old"[..]));
        assert_eq!(names(dir.path()), ["c"]);
    }

    #[test]
    fn the_kinds_are_distinct() {
        let all =
            [Kind::MANIFEST, Kind::RECORDS_INDEX, Kind::RECORDS_SEGMENT, Kind::PASSAGES_INDEX, Kind::PASSAGES_SEGMENT, Kind::LSA_MODEL];
        let set: std::collections::HashSet<Kind> = all.into_iter().collect();
        assert_eq!(set.len(), all.len());
    }

    #[test]
    fn a_five_megabyte_body_reads_quickly_into_one_buffer() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("big");
        let body: Vec<u8> = (0..5_000_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
        assert_eq!(write(&p, K, 1, 1, &body).unwrap(), Written::Written);
        let mut best = Duration::MAX;
        for _ in 0..5 {
            let t = Instant::now();
            let got = read(&p, K, 1, 1).unwrap();
            best = best.min(t.elapsed());
            assert_eq!(got.len(), body.len());
            assert_eq!(got.capacity(), body.len(), "no spare or second buffer");
            assert_eq!(got, body);
        }
        println!("cache::read of a 5 MB body: best of 5 {best:?} (budget 30 ms, report only)");
    }
}
