// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::io::{Read, Write};
use std::ops::Range;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MAGIC: &[u8; 8] = b"QUIREHP1";
const DIGEST_BYTES: usize = 32;
const INDEX_LENGTH_BYTES: usize = 4;
const INDEX_LENGTH_AT: usize = MAGIC.len();
const INDEX_DIGEST_AT: usize = INDEX_LENGTH_AT + INDEX_LENGTH_BYTES;
const INDEX_AT: usize = INDEX_DIGEST_AT + DIGEST_BYTES;
const VERSIONS_PER_GROUP: usize = 16;
const GROUP_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PackedVersion {
    pub at_ms: i64,
    pub text: String,
    pub provenance: Option<Vec<u8>>,
}

impl PackedVersion {
    fn size(&self) -> usize {
        self.text.len() + self.provenance.as_ref().map_or(0, Vec::len)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct VersionEntry {
    at: i64,
    text: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prov: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct GroupEntry {
    packed: usize,
    digest: [u8; DIGEST_BYTES],
    versions: Vec<VersionEntry>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Pack {
    bytes: Vec<u8>,
    groups: Vec<GroupEntry>,
    first_group_at: usize,
}

fn digest_of(bytes: &[u8]) -> [u8; DIGEST_BYTES] {
    Sha256::digest(bytes).into()
}

fn groups_of(newest_first: &[PackedVersion]) -> Vec<&[PackedVersion]> {
    let mut groups = Vec::new();
    let (mut start, mut size) = (0, 0);
    for (i, version) in newest_first.iter().enumerate() {
        let is_full = i - start == VERSIONS_PER_GROUP || (i > start && size + version.size() > GROUP_BYTES);
        if is_full {
            groups.push(newest_first.get(start..i).unwrap_or_default());
            (start, size) = (i, 0);
        }
        size += version.size();
    }
    groups.push(newest_first.get(start..).unwrap_or_default());
    groups.retain(|g| !g.is_empty());
    groups
}

fn deflated(versions: &[PackedVersion]) -> std::io::Result<Vec<u8>> {
    let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    for version in versions {
        e.write_all(version.text.as_bytes())?;
        e.write_all(version.provenance.as_deref().unwrap_or_default())?;
    }
    e.finish()
}

pub(crate) fn encode(mut versions: Vec<PackedVersion>) -> std::io::Result<Vec<u8>> {
    versions.sort_by_key(|v| std::cmp::Reverse(v.at_ms));
    let mut groups = Vec::new();
    let mut body = Vec::new();
    for group in groups_of(&versions) {
        let packed = deflated(group)?;
        let versions =
            group.iter().map(|v| VersionEntry { at: v.at_ms, text: v.text.len(), prov: v.provenance.as_ref().map(Vec::len) }).collect();
        groups.push(GroupEntry { packed: packed.len(), digest: digest_of(&packed), versions });
        body.extend(packed);
    }
    let index = serde_json::to_vec(&groups)?;
    let index_length = u32::try_from(index.len()).map_err(std::io::Error::other)?;
    let mut out = MAGIC.to_vec();
    out.extend(index_length.to_le_bytes());
    out.extend(digest_of(&index));
    out.extend(index);
    out.extend(body);
    Ok(out)
}

impl Pack {
    pub(crate) fn parse(bytes: Vec<u8>) -> Result<Self, &'static str> {
        const CUT_SHORT: &str = "the file of older versions is cut short";
        if !bytes.starts_with(MAGIC) {
            return Err("the file of older versions has an unknown format");
        }
        let length =
            bytes.get(INDEX_LENGTH_AT..INDEX_DIGEST_AT).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes).ok_or(CUT_SHORT)?;
        let first_group_at = usize::try_from(length).ok().and_then(|l| l.checked_add(INDEX_AT)).ok_or(CUT_SHORT)?;
        let index = bytes.get(INDEX_AT..first_group_at).ok_or(CUT_SHORT)?;
        if bytes.get(INDEX_DIGEST_AT..INDEX_AT) != Some(digest_of(index).as_slice()) {
            return Err("the list of older versions is damaged");
        }
        let groups: Vec<GroupEntry> = serde_json::from_slice(index).ok().ok_or("the list of older versions can't be read")?;
        Ok(Self { bytes, groups, first_group_at })
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn times(&self) -> impl Iterator<Item = (i64, bool)> + '_ {
        self.groups.iter().flat_map(|g| &g.versions).map(|v| (v.at, v.prov.is_some()))
    }

    pub(crate) fn version(&self, at_ms: i64) -> Option<Result<PackedVersion, &'static str>> {
        let group = self.groups.iter().position(|g| g.versions.iter().any(|v| v.at == at_ms))?;
        Some(self.group(group).and_then(|vs| vs.into_iter().find(|v| v.at_ms == at_ms).ok_or("an older version is missing")))
    }

    pub(crate) fn versions(&self) -> Result<Vec<PackedVersion>, &'static str> {
        let mut all = Vec::new();
        for group in 0..self.groups.len() {
            all.extend(self.group(group)?);
        }
        Ok(all)
    }

    fn place_of(&self, group: usize) -> Option<Range<usize>> {
        let before = self.groups.get(..group)?.iter().try_fold(self.first_group_at, |at, g| at.checked_add(g.packed))?;
        Some(before..before.checked_add(self.groups.get(group)?.packed)?)
    }

    fn group(&self, group: usize) -> Result<Vec<PackedVersion>, &'static str> {
        const DAMAGED: &str = "some older versions are damaged";
        let entry = self.groups.get(group).ok_or(DAMAGED)?;
        let packed = self.place_of(group).and_then(|place| self.bytes.get(place)).ok_or(DAMAGED)?;
        if digest_of(packed) != entry.digest {
            return Err(DAMAGED);
        }
        let mut inflated = flate2::read::DeflateDecoder::new(packed);
        let mut next = |length: usize| {
            let mut piece = Vec::new();
            let read = inflated.by_ref().take(length as u64).read_to_end(&mut piece);
            if read.is_ok_and(|n| n == length) { Ok(piece) } else { Err(DAMAGED) }
        };
        entry
            .versions
            .iter()
            .map(|v| {
                let text = String::from_utf8(next(v.text)?).ok().ok_or(DAMAGED)?;
                Ok(PackedVersion { at_ms: v.at, text, provenance: v.prov.map(&mut next).transpose()? })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn versions(count: i64) -> Vec<PackedVersion> {
        (0..count)
            .map(|i| PackedVersion {
                at_ms: i * 1_000,
                text: format!("# Plan\nÜber ropes, version {i}\n"),
                provenance: (i % 3 == 0).then(|| format!(r#"{{"format":1,"n":{i}}}"#).into_bytes()),
            })
            .collect()
    }

    #[test]
    fn every_version_comes_back_as_it_was_newest_first() {
        let mut expected = versions(50);
        let pack = Pack::parse(encode(expected.clone()).unwrap()).unwrap();
        assert_eq!(pack.version(7_000).unwrap().unwrap(), expected[7]);
        assert_eq!(pack.version(7_001), None);
        expected.reverse();
        assert_eq!(pack.versions().unwrap(), expected);
        assert_eq!(pack.times().collect::<Vec<_>>(), expected.iter().map(|v| (v.at_ms, v.provenance.is_some())).collect::<Vec<_>>());
    }

    #[test]
    fn a_large_version_gets_a_group_of_its_own() {
        let large = |at_ms| PackedVersion { at_ms, text: "x".repeat(GROUP_BYTES), provenance: None };
        let pack = Pack::parse(encode(vec![large(1), large(2), large(3)]).unwrap()).unwrap();
        assert_eq!(pack.groups.len(), 3);
        assert_eq!(pack.versions().unwrap().len(), 3);
    }

    #[test]
    fn damage_to_one_group_leaves_the_others_readable() {
        let mut bytes = encode(versions(40)).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        let pack = Pack::parse(bytes).unwrap();
        assert!(pack.version(0).unwrap().is_err(), "the oldest group");
        assert!(pack.version(39_000).unwrap().is_ok());
        assert!(pack.versions().is_err());
    }

    #[test]
    fn a_damaged_or_cut_off_index_is_an_error_at_any_length() {
        let bytes = encode(versions(3)).unwrap();
        let groups_start = Pack::parse(bytes.clone()).unwrap().first_group_at;
        for cut in 0..groups_start {
            assert!(Pack::parse(bytes[..cut].to_vec()).is_err(), "{cut}");
            let mut flipped = bytes.clone();
            flipped[cut] ^= 1;
            assert!(Pack::parse(flipped).is_err(), "{cut}");
        }
    }
}
