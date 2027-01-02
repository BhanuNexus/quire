// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};

use crate::crypto::{CryptoError, Keys, hex_bytes, random_bytes};
use crate::keyring::KeySet;

macro_rules! id_type {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            pub fn random() -> Result<Self, CryptoError> {
                Ok(Self(crate::crypto::hex(&random_bytes::<16>()?)))
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

id_type!(SpaceId);
id_type!(FileId);
id_type!(RevId);
id_type!(DeviceId);

pub const PROTOCOL: u32 = 3;
pub const HARDENED_PROTOCOL: u32 = 3;
pub const MIN_PROTOCOL: u32 = 1;
pub const PROTOCOL_HEADER: &str = "Quire-Sync-Protocol";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub protocol: ProtocolRange,
    #[serde(default)]
    pub server: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
}

pub const BATCH_FEATURE: &str = "batch-push";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchRequest {
    pub revisions: Vec<Revision>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireOutcome {
    Accepted { seq: u64 },
    Conflict {},
    LostParent {},
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchResponse {
    pub outcomes: Vec<WireOutcome>,
    pub latest: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolRange {
    pub min: u32,
    pub max: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorRef {
    pub id: String,
    pub label: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revision {
    pub file: FileId,
    pub rev: RevId,
    pub parents: Vec<RevId>,
    pub seq: u64,
    pub device: DeviceId,
    #[serde(with = "hex_bytes")]
    pub sealed: Vec<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chain: Vec<RevId>,
}

pub const CHAIN: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sealing {
    Plain,
    Bound,
    Epoch,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LanePos {
    #[serde(default, skip_serializing_if = "is_zero32")]
    pub seg: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub line: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub n: u64,
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde's skip_serializing_if passes a reference")]
const fn is_zero(n: &u64) -> bool {
    *n == 0
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde's skip_serializing_if passes a reference")]
const fn is_zero32(n: &u32) -> bool {
    *n == 0
}

impl LanePos {
    pub const fn covers(&self, seg: u32, line: u64, n: u64) -> bool {
        if self.is_empty() {
            return false;
        }
        let is_numbered = self.seg == 0;
        let line_has_a_number = n > 0;
        if is_numbered {
            return !line_has_a_number || n <= self.n;
        }
        if line_has_a_number {
            return false;
        }
        seg < self.seg || (seg == self.seg && line <= self.line)
    }

    pub const fn is_empty(&self) -> bool {
        self.seg == 0 && self.line == 0 && self.n == 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Content {
    pub path: String,
    pub deleted: bool,
    pub text: String,
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<ActorRef>,
}

const LEN_PREFIX: usize = size_of::<u32>();
const SMALLEST_PADDED_LEN: usize = 256;
const LARGE_PADDING_STEP: usize = 64 * 1024;

fn padded_len(n: usize) -> usize {
    if n <= SMALLEST_PADDED_LEN {
        SMALLEST_PADDED_LEN
    } else if n <= LARGE_PADDING_STEP {
        n.next_power_of_two()
    } else {
        n.next_multiple_of(LARGE_PADDING_STEP)
    }
}

fn bound_v1(space: &SpaceId, file: &FileId, rev: &RevId) -> Vec<u8> {
    format!("quire-sync/rev/v1/{space}/{file}/{rev}").into_bytes()
}

fn bound_v3(space: &SpaceId, r: &Revision, epoch: u32) -> Vec<u8> {
    let join = |v: &[RevId]| v.iter().map(|p| p.0.as_str()).collect::<Vec<_>>().join(",");
    format!("quire-sync/rev/v3/{space}/{}/{}/{}/{}/{}/{epoch}", r.file, r.rev, r.device, join(&r.parents), join(&r.chain)).into_bytes()
}

fn bound_v2(space: &SpaceId, r: &Revision) -> Vec<u8> {
    let parents: Vec<&str> = r.parents.iter().map(|p| p.0.as_str()).collect();
    format!("quire-sync/rev/v2/{space}/{}/{}/{}/{}", r.file, r.rev, r.device, parents.join(",")).into_bytes()
}

impl Content {
    pub fn seal(&self, keys: &Keys, space: &SpaceId, file: &FileId, rev: &RevId) -> Result<Vec<u8>, CryptoError> {
        let plain = self.padded()?;
        keys.seal(&plain, &bound_v1(space, file, rev))
    }

    pub fn seal_bound(&self, keys: &Keys, space: &SpaceId, r: &Revision) -> Result<Vec<u8>, CryptoError> {
        let plain = self.padded()?;
        keys.seal(&plain, &bound_v2(space, r))
    }

    pub fn seal_epoch(&self, keys: &KeySet, space: &SpaceId, r: &Revision) -> Result<Vec<u8>, CryptoError> {
        let plain = self.padded()?;
        let epoch = keys.current();
        keys.current_keys().seal_epoch(epoch, &plain, &bound_v3(space, r, epoch))
    }

    pub fn seal_as(&self, how: Sealing, keys: &KeySet, space: &SpaceId, r: &Revision) -> Result<Vec<u8>, CryptoError> {
        if how != Sealing::Epoch && keys.current() > 0 {
            return Err(CryptoError::Downgraded);
        }
        let base = keys.get(0).unwrap_or_else(|| keys.current_keys());
        match how {
            Sealing::Plain => self.seal(base, space, &r.file, &r.rev),
            Sealing::Bound => self.seal_bound(base, space, r),
            Sealing::Epoch => self.seal_epoch(keys, space, r),
        }
    }

    pub fn open_set(keys: &KeySet, space: &SpaceId, r: &Revision, bound_first: bool) -> Result<Self, CryptoError> {
        match crate::crypto::sealed_epoch(&r.sealed) {
            Some(e) if r.sealed.first() == Some(&crate::crypto::SEALED_V2) => {
                let k = keys.get(e).ok_or(CryptoError::UnknownEpoch(e))?;
                let plain = k.open_epoch(&r.sealed, &bound_v3(space, r, e))?;
                Self::unpad(&plain)
            }
            _ => {
                let k = keys.get(0).ok_or(CryptoError::UnknownEpoch(0))?;
                Self::open_hinted(k, space, r, bound_first)
            }
        }
    }

    fn unpad(plain: &[u8]) -> Result<Self, CryptoError> {
        let (len_bytes, rest) = plain.split_first_chunk::<LEN_PREFIX>().ok_or(CryptoError::Truncated)?;
        let json = rest.get(..u32::from_le_bytes(*len_bytes) as usize).ok_or(CryptoError::Truncated)?;
        #[expect(clippy::map_err_ignore, reason = "authenticated bytes that aren't a revision count as changed data")]
        serde_json::from_slice(json).map_err(|_| CryptoError::Tampered)
    }

    fn padded(&self) -> Result<Vec<u8>, CryptoError> {
        let json = serde_json::to_vec(self).unwrap_or_default();
        let len = u32::try_from(json.len()).ok().ok_or(CryptoError::Truncated)?;
        let padded = padded_len(LEN_PREFIX + json.len());
        let mut plain = Vec::with_capacity(padded);
        plain.extend_from_slice(&len.to_le_bytes());
        plain.extend_from_slice(&json);
        plain.resize(padded, 0);
        Ok(plain)
    }

    pub fn open(keys: &Keys, space: &SpaceId, r: &Revision) -> Result<Self, CryptoError> {
        Self::open_hinted(keys, space, r, false)
    }

    pub fn open_hinted(keys: &Keys, space: &SpaceId, r: &Revision, bound_first: bool) -> Result<Self, CryptoError> {
        let (short, bound) = (bound_v1(space, &r.file, &r.rev), bound_v2(space, r));
        let (first, second) = if bound_first { (&bound, &short) } else { (&short, &bound) };
        let plain = keys.open(&r.sealed, first).or_else(|_| keys.open(&r.sealed, second))?;
        Self::unpad(&plain)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PushOutcome {
    Accepted { seq: u64 },
    Conflict { head: Revision },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::VaultKey;

    #[test]
    fn content_round_trips_padded_and_bound_to_its_place() {
        let keys = VaultKey::generate().unwrap().keys();
        let space = SpaceId::random().unwrap();
        let (file, rev) = (FileId::random().unwrap(), RevId::random().unwrap());
        let c = Content {
            path: "Projects/Plan.md".into(),
            deleted: false,
            text: "# Plan\nShip it.\n".into(),
            from: "laptop".into(),
            at: 1,
            actor: None,
        };
        let sealed = c.seal(&keys, &space, &file, &rev).unwrap();
        let other = Content { text: "x".into(), ..c.clone() }.seal(&keys, &space, &file, &rev).unwrap();
        assert_eq!(sealed.len(), other.len(), "short notes all look the same size");
        let r = Revision { file, rev, parents: vec![], seq: 0, device: DeviceId::random().unwrap(), sealed, chain: vec![] };
        assert_eq!(Content::open(&keys, &space, &r).unwrap(), c);
        assert!(!String::from_utf8_lossy(&r.sealed).contains("Plan"), "the path isn't readable");
        let moved = Revision { rev: RevId::random().unwrap(), ..r.clone() };
        assert!(Content::open(&keys, &space, &moved).is_err(), "sealed bytes don't open as another revision");
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(serde_json::from_str::<Revision>(&json).unwrap(), r);
    }

    #[test]
    fn a_bound_header_cant_be_changed_and_old_revisions_still_open() {
        let keys = VaultKey::generate().unwrap().keys();
        let space = SpaceId::random().unwrap();
        let c = Content { path: "A.md".into(), deleted: false, text: "old text".into(), from: "laptop".into(), at: 1, actor: None };
        let parent = RevId::random().unwrap();
        let mut r = Revision {
            file: FileId::random().unwrap(),
            rev: RevId::random().unwrap(),
            parents: vec![parent],
            seq: 0,
            device: DeviceId::random().unwrap(),
            sealed: Vec::new(),
            chain: vec![],
        };
        r.sealed = c.seal_bound(&keys, &space, &r).unwrap();
        for hint in [true, false] {
            assert_eq!(Content::open_hinted(&keys, &space, &r, hint).unwrap(), c);
        }
        let other_parent = Revision { parents: vec![RevId::random().unwrap()], ..r.clone() };
        let no_parent = Revision { parents: vec![], ..r.clone() };
        let other_device = Revision { device: DeviceId::random().unwrap(), ..r.clone() };
        for bad in [other_parent, no_parent, other_device] {
            assert!(Content::open(&keys, &space, &bad).is_err());
            assert!(Content::open_hinted(&keys, &space, &bad, true).is_err());
        }
        let sealed_v1 = Revision { sealed: c.seal(&keys, &space, &r.file, &r.rev).unwrap(), ..r };
        assert_eq!(Content::open_hinted(&keys, &space, &sealed_v1, true).unwrap(), c);
        assert_eq!(Content::open(&keys, &space, &sealed_v1).unwrap(), c);
    }

    #[derive(Debug, Deserialize)]
    struct Content08 {
        path: String,
        deleted: bool,
        text: String,
        #[serde(default)]
        from: String,
        #[serde(default)]
        at: i64,
    }

    #[test]
    fn actors_travel_and_older_devices_ignore_them() {
        let actor = ActorRef { id: "mcp:claude-code".into(), label: "Claude Code".into(), kind: "agent".into(), trust: None };
        let c = Content { path: "wiki/A.md".into(), deleted: false, text: "a".into(), from: "laptop".into(), at: 5, actor: Some(actor) };
        let json = serde_json::to_string(&c).unwrap();
        let read_by_08: Content08 = serde_json::from_str(&json).unwrap();
        assert_eq!(
            (read_by_08.path.as_str(), read_by_08.deleted, read_by_08.text.as_str(), read_by_08.from.as_str(), read_by_08.at),
            ("wiki/A.md", false, "a", "laptop", 5)
        );
        let from_08: Content = serde_json::from_str(r#"{"path":"A.md","deleted":false,"text":"x","from":"old","at":1}"#).unwrap();
        assert_eq!(from_08.actor, None);
        assert!(!serde_json::to_string(&from_08).unwrap().contains("actor"), "nothing extra for the person's own edits");
    }

    #[test]
    fn a_line_mirrored_without_a_number_is_older_than_any_numbered_position() {
        let position = LanePos { n: 7, ..LanePos::default() };
        assert!(position.covers(2, 900, 0));
        assert!(position.covers(0, 0, 7) && !position.covers(0, 0, 8));
        assert!(!LanePos::default().covers(0, 0, 0), "an empty position covers nothing");
    }

    #[test]
    fn padding_grows_by_powers_of_two_and_then_by_64_kib() {
        assert_eq!(padded_len(1), 256);
        assert_eq!(padded_len(257), 512);
        assert_eq!(padded_len(40_000), 65_536);
        assert_eq!(padded_len(70_000), 131_072);
    }
}
