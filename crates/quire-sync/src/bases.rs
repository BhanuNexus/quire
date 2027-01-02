// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest as _, Sha256};

use crate::engine::{DeleteMark, KeptCopy, LeftCopy, Skipped, SyncState, Tracked, is_attachment};
use crate::protocol::{FileId, RevId};

pub(crate) const ATTACHMENT_FINGERPRINT_0_13: &str = "sha256:";

fn write_as_hex<S: Serializer>(b: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&quire_base::enc::hex(b))
}

fn read_from_hex<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
    let s = String::deserialize(d)?;
    parse_hex(&s).ok_or_else(|| serde::de::Error::custom("expected 64 hex digits"))
}

fn parse_hex(s: &str) -> Option<[u8; 32]> {
    quire_base::enc::unhex(s)?.try_into().ok()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Print(#[serde(serialize_with = "write_as_hex", deserialize_with = "read_from_hex")] pub [u8; 32]);

impl Print {
    pub fn of(text: &str) -> Self {
        Self(Sha256::digest(text.as_bytes()).into())
    }

    pub fn to_hex(self) -> String {
        quire_base::enc::hex(&self.0)
    }

    pub fn from_hex(s: &str) -> Option<Self> {
        parse_hex(s).map(Self)
    }
}

impl std::fmt::Debug for Print {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Print({})", &self.to_hex()[..12])
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Stamp(#[serde(serialize_with = "write_as_hex", deserialize_with = "read_from_hex")] pub [u8; 32]);

impl std::fmt::Debug for Stamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Stamp({})", &quire_base::enc::hex(&self.0)[..12])
    }
}

pub trait Bases: Send {
    fn get(&self, p: &Print) -> Result<Option<String>, String>;
    fn put(&mut self, p: Print, text: &str) -> Result<(), String>;
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryBases(pub BTreeMap<Print, String>);

impl Bases for MemoryBases {
    fn get(&self, p: &Print) -> Result<Option<String>, String> {
        Ok(self.0.get(p).cloned())
    }

    fn put(&mut self, p: Print, text: &str) -> Result<(), String> {
        self.0.entry(p).or_insert_with(|| text.to_string());
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State13 {
    pub cursor: u64,
    pub files: BTreeMap<FileId, Tracked13>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub left: BTreeMap<String, LeftCopy13>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub skipped: BTreeMap<FileId, Skipped>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deletes_sent: Vec<DeleteMark>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tracked13 {
    pub path: String,
    pub synced_path: String,
    pub head: RevId,
    pub head_seq: u64,
    pub base: String,
    pub deleted: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outside: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub absorbed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept: Option<KeptCopy13>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub up: Vec<RevId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptCopy13 {
    pub path: String,
    pub base: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftCopy13 {
    pub file: FileId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
}

fn print_13(path: &str, base: &str, bases: &mut dyn Bases) -> Result<Print, String> {
    if is_attachment(path) {
        let hash_in_the_fingerprint = base.strip_prefix(ATTACHMENT_FINGERPRINT_0_13).and_then(Print::from_hex);
        return Ok(hash_in_the_fingerprint.unwrap_or_else(|| Print::of(base)));
    }
    let p = Print::of(base);
    bases.put(p, base)?;
    Ok(p)
}

impl State13 {
    pub fn into_state(self, bases: &mut dyn Bases) -> Result<SyncState, String> {
        let mut files = BTreeMap::new();
        for (id, t) in self.files {
            let kept = match t.kept {
                Some(k) => Some(KeptCopy { base: print_13(&k.path, &k.base, bases)?, path: k.path }),
                None => None,
            };
            files.insert(
                id,
                Tracked {
                    base: print_13(&t.path, &t.base, bases)?,
                    path: t.path,
                    synced_path: t.synced_path,
                    head: t.head,
                    head_seq: t.head_seq,
                    deleted: t.deleted,
                    outside: t.outside,
                    absorbed: t.absorbed,
                    kept,
                    up: t.up,
                    disk: None,
                },
            );
        }
        let mut left = BTreeMap::new();
        for (path, l) in self.left {
            let base = match l.base {
                Some(b) => Some(print_13(&path, &b, bases)?),
                None => None,
            };
            left.insert(path, LeftCopy { file: l.file, base });
        }
        Ok(SyncState { cursor: self.cursor, files, left, skipped: self.skipped, deletes_sent: self.deletes_sent })
    }

    pub fn from_state(state: &SyncState, bases: &dyn Bases) -> Option<Self> {
        let text = |path: &str, p: &Print| -> Option<String> {
            if is_attachment(path) {
                Some(format!("{ATTACHMENT_FINGERPRINT_0_13}{}", p.to_hex()))
            } else if *p == Print::of("") {
                Some(String::new())
            } else {
                bases.get(p).ok().flatten()
            }
        };
        let mut files = BTreeMap::new();
        for (id, t) in &state.files {
            let kept = match &t.kept {
                Some(k) => Some(KeptCopy13 { path: k.path.clone(), base: text(&k.path, &k.base)? }),
                None => None,
            };
            files.insert(
                id.clone(),
                Tracked13 {
                    path: t.path.clone(),
                    synced_path: t.synced_path.clone(),
                    head: t.head.clone(),
                    head_seq: t.head_seq,
                    base: text(&t.path, &t.base)?,
                    deleted: t.deleted,
                    outside: t.outside,
                    absorbed: t.absorbed,
                    kept,
                    up: t.up.clone(),
                },
            );
        }
        let mut left = BTreeMap::new();
        for (path, l) in &state.left {
            let base = match &l.base {
                Some(b) => Some(text(path, b)?),
                None => None,
            };
            left.insert(path.clone(), LeftCopy13 { file: l.file.clone(), base });
        }
        Some(Self { cursor: state.cursor, files, left, skipped: state.skipped.clone(), deletes_sent: state.deletes_sent.clone() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_print_is_the_hash_inside_the_old_fingerprint() {
        let b64 = "aGVsbG8=";
        let old = crate::engine::fingerprint("pic.png", b64);
        assert_eq!(old, format!("sha256:{}", Print::of(b64).to_hex()));
        assert_eq!(Print::from_hex(&Print::of("x").to_hex()), Some(Print::of("x")));
        assert_eq!(Print::from_hex("zz"), None);
        let json = serde_json::to_string(&Print::of("x")).unwrap();
        assert_eq!(json, format!("\"{}\"", Print::of("x").to_hex()));
        assert!(serde_json::from_str::<Print>("\"abc\"").is_err());
    }

    #[test]
    fn an_attachment_0_13_kept_over_a_delete_has_the_print_of_an_empty_text() {
        let mut bases = MemoryBases::default();
        assert_eq!(print_13("pic.png", "", &mut bases), Ok(Print::of("")));
        assert_eq!(bases, MemoryBases::default());
    }

    #[test]
    fn a_013_state_turns_into_prints_and_back() {
        let json = r#"{"cursor":7,"files":{
            "f1":{"path":"Plan.md","synced_path":"Plan.md","head":"r1","head_seq":3,"base":"one\n","deleted":false,
                  "kept":{"path":"Old/Plan.md","base":"zero\n"},"up":["r0"]},
            "f2":{"path":"pic.png","synced_path":"pic.png","head":"r2","head_seq":4,"base":"sha256:2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824","deleted":false},
            "f3":{"path":"Gone.md","synced_path":"Gone.md","head":"r3","head_seq":5,"base":"","deleted":true,"future":1}},
            "left":{"Away.md":{"file":"f1","base":"away\n"}},
            "deletes_sent":[{"at":1,"held":2,"sent":3}]}"#;
        let old: State13 = serde_json::from_str(json).unwrap();
        let mut bases = MemoryBases::default();
        let state = old.clone().into_state(&mut bases).unwrap();
        assert_eq!(state.cursor, 7);
        let f1 = &state.files[&FileId("f1".into())];
        assert_eq!((f1.base, f1.disk), (Print::of("one\n"), None), "no stamp is known yet, so the first pass reads the note");
        assert_eq!(bases.get(&f1.base).unwrap().as_deref(), Some("one\n"));
        assert_eq!(bases.get(&f1.kept.as_ref().unwrap().base).unwrap().as_deref(), Some("zero\n"));
        let png = &state.files[&FileId("f2".into())];
        assert_eq!(png.base, Print::of("hello"), "the fingerprint's hash is the print");
        assert!(bases.get(&png.base).unwrap().is_none(), "attachments keep no text");
        assert_eq!(bases.get(&state.left["Away.md"].base.unwrap()).unwrap().as_deref(), Some("away\n"));
        assert_eq!(State13::from_state(&state, &bases), Some(old));
        assert_eq!(State13::from_state(&state, &MemoryBases::default()), None, "a missing text is never saved as empty");
    }
}
