// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};

use crate::crypto::{CryptoError, hex_bytes, random_bytes, sealed_epoch};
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

pub const PROTOCOL: u32 = 1;
pub const API_ROOT: &str = "/sync/v1";
pub const PROTOCOL_HEADER: &str = "Quire-Sync-Protocol";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub protocol: ProtocolRange,
    pub server: String,
}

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
            return line_has_a_number && n <= self.n;
        }
        !line_has_a_number && (seg < self.seg || (seg == self.seg && line <= self.line))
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
    pub from: String,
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

fn bound_header(space: &SpaceId, r: &Revision, epoch: u32) -> Vec<u8> {
    let join = |v: &[RevId]| v.iter().map(|p| p.0.as_str()).collect::<Vec<_>>().join(",");
    format!("quire-sync/revision/v1/{space}/{}/{}/{}/{}/{}/{epoch}", r.file, r.rev, r.device, join(&r.parents), join(&r.chain)).into_bytes()
}

impl Content {
    pub fn seal(&self, keys: &KeySet, space: &SpaceId, r: &Revision) -> Result<Vec<u8>, CryptoError> {
        let epoch = keys.current();
        keys.current_keys().seal_revision(epoch, &self.padded()?, &bound_header(space, r, epoch))
    }

    pub fn open(keys: &KeySet, space: &SpaceId, r: &Revision) -> Result<Self, CryptoError> {
        let epoch = sealed_epoch(&r.sealed)?;
        let keys = keys.get(epoch).ok_or(CryptoError::UnknownEpoch(epoch))?;
        Self::unpad(&keys.open_revision(&r.sealed, &bound_header(space, r, epoch))?)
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

    fn revision_of(c: &Content, keys: &KeySet, space: &SpaceId) -> Revision {
        let id = || RevId::random().unwrap();
        let mut r = Revision {
            file: FileId::random().unwrap(),
            rev: id(),
            parents: vec![id()],
            seq: 0,
            device: DeviceId::random().unwrap(),
            sealed: Vec::new(),
            chain: vec![id()],
        };
        r.sealed = c.seal(keys, space, &r).unwrap();
        r
    }

    fn note(text: &str) -> Content {
        Content { path: "Projects/Plan.md".into(), deleted: false, text: text.into(), from: "laptop".into(), at: 1, actor: None }
    }

    #[test]
    fn content_round_trips_padded() {
        let keys = KeySet::new(&VaultKey::generate().unwrap());
        let space = SpaceId::random().unwrap();
        let c = note("# Plan\nShip it.\n");
        let r = revision_of(&c, &keys, &space);
        assert_eq!(r.sealed.len(), revision_of(&note("x"), &keys, &space).sealed.len(), "short notes all look the same size");
        assert_eq!(Content::open(&keys, &space, &r).unwrap(), c);
        assert!(!String::from_utf8_lossy(&r.sealed).contains("Plan"), "the path isn't readable");
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(serde_json::from_str::<Revision>(&json).unwrap(), r);
    }

    #[test]
    fn no_part_of_a_revisions_header_can_be_changed() {
        let first = VaultKey::generate().unwrap();
        let mut keys = KeySet::new(&first);
        keys.insert(1, VaultKey::generate().unwrap());
        let space = SpaceId::random().unwrap();
        let r = revision_of(&note("text"), &keys, &space);
        assert!(Content::open(&keys, &space, &r).is_ok());
        let id = || RevId::random().unwrap();
        let mut another_epoch = r.clone();
        another_epoch.sealed[1] = 0;
        for changed in [
            Revision { file: FileId::random().unwrap(), ..r.clone() },
            Revision { rev: id(), ..r.clone() },
            Revision { device: DeviceId::random().unwrap(), ..r.clone() },
            Revision { parents: vec![id()], ..r.clone() },
            Revision { parents: vec![], ..r.clone() },
            Revision { chain: vec![id()], ..r.clone() },
            Revision { chain: vec![], ..r.clone() },
            another_epoch,
        ] {
            assert_eq!(Content::open(&keys, &space, &changed), Err(CryptoError::Tampered));
        }
        assert_eq!(Content::open(&keys, &SpaceId::random().unwrap(), &r), Err(CryptoError::Tampered));
        assert_eq!(Content::open(&KeySet::new(&first), &space, &r), Err(CryptoError::UnknownEpoch(1)));
    }

    #[test]
    fn a_sealed_box_and_a_sealed_revision_never_open_as_each_other() {
        let keys = KeySet::new(&VaultKey::generate().unwrap());
        let space = SpaceId::random().unwrap();
        let mut r = revision_of(&note("text"), &keys, &space);
        let (context, plain) = (bound_header(&space, &r, 0), note("text").padded().unwrap());
        assert_eq!(keys.current_keys().open(&r.sealed, &context), Err(CryptoError::Tampered));
        r.sealed = keys.current_keys().seal(&plain, &context).unwrap();
        assert_eq!(keys.current_keys().open_revision(&r.sealed, &context), Err(CryptoError::Tampered));
        assert!(Content::open(&keys, &space, &r).is_err());
        r.sealed[0] = 9;
        assert_eq!(Content::open(&keys, &space, &r), Err(CryptoError::UnknownVersion(9)));
        r.sealed.clear();
        assert_eq!(Content::open(&keys, &space, &r), Err(CryptoError::Truncated));
    }

    #[test]
    fn an_actor_travels_and_the_persons_own_edits_name_none() {
        let actor = ActorRef { id: "mcp:claude-code".into(), label: "Claude Code".into(), kind: "agent".into(), trust: None };
        let c = Content { actor: Some(actor), ..note("a") };
        assert_eq!(serde_json::from_str::<Content>(&serde_json::to_string(&c).unwrap()).unwrap(), c);
        assert!(!serde_json::to_string(&note("a")).unwrap().contains("actor"));
    }

    #[test]
    fn a_position_covers_only_lines_counted_its_own_way() {
        let numbered = LanePos { n: 7, ..LanePos::default() };
        assert!(numbered.covers(0, 0, 7) && !numbered.covers(0, 0, 8));
        assert!(!numbered.covers(2, 900, 0));
        let by_place = LanePos { seg: 2, line: 5, n: 0 };
        assert!(by_place.covers(1, 900, 0) && by_place.covers(2, 5, 0) && !by_place.covers(2, 6, 0));
        assert!(!by_place.covers(1, 1, 3));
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
