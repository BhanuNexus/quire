// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::crypto::{
    CryptoError, KEY_BOX, KdfParams, Keys, VaultKey, WrappedKey, derive32, hex, hex_bytes, open_with, random_bytes, seal_with, unhex,
    without_a_passphrase,
};
use crate::protocol::{DeviceId, LanePos, SpaceId};

#[derive(Clone)]
pub struct KeySet {
    current: u32,
    keys: BTreeMap<u32, Keys>,
    raw: BTreeMap<u32, VaultKey>,
}

impl std::fmt::Debug for KeySet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "KeySet(epochs {:?}, current {})", self.keys.keys().collect::<Vec<_>>(), self.current)
    }
}

impl From<Keys> for KeySet {
    fn from(k: Keys) -> Self {
        Self { current: 0, keys: BTreeMap::from([(0, k)]), raw: BTreeMap::new() }
    }
}

impl KeySet {
    pub fn new(epoch0: &VaultKey) -> Self {
        let mut s = Self { current: 0, keys: BTreeMap::new(), raw: BTreeMap::new() };
        s.insert(0, epoch0.clone());
        s
    }

    pub fn at(epoch: u32, key: VaultKey) -> Self {
        let mut s = Self { current: 0, keys: BTreeMap::new(), raw: BTreeMap::new() };
        s.insert(epoch, key);
        s
    }

    pub fn insert(&mut self, epoch: u32, key: VaultKey) {
        self.keys.insert(epoch, key.keys());
        self.raw.insert(epoch, key);
        self.current = self.current.max(epoch);
    }

    pub const fn current(&self) -> u32 {
        self.current
    }

    pub fn current_keys(&self) -> &Keys {
        self.keys.get(&self.current).unwrap_or_else(|| unreachable!("the current epoch always has keys"))
    }

    pub fn get(&self, epoch: u32) -> Option<&Keys> {
        self.keys.get(&epoch)
    }

    pub fn raw(&self, epoch: u32) -> Option<&VaultKey> {
        self.raw.get(&epoch)
    }

    pub fn current_raw(&self) -> Option<&VaultKey> {
        self.raw.get(&self.current)
    }

    pub fn epochs(&self) -> Vec<u32> {
        self.keys.keys().copied().collect()
    }
}

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct DeviceSecret([u8; 32]);

impl std::fmt::Debug for DeviceSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeviceSecret(…)")
    }
}

impl DeviceSecret {
    pub fn generate() -> Result<Self, CryptoError> {
        Ok(Self(random_bytes()?))
    }

    pub fn from_hex(s: &str) -> Option<Self> {
        let mut b = unhex(s.trim())?;
        let arr: [u8; 32] = b.as_slice().try_into().ok()?;
        b.zeroize();
        Some(Self(arr))
    }

    pub fn to_hex(&self) -> zeroize::Zeroizing<String> {
        zeroize::Zeroizing::new(hex(&self.0))
    }

    fn secret(&self) -> x25519_dalek::StaticSecret {
        x25519_dalek::StaticSecret::from(self.0)
    }

    pub fn public(&self) -> [u8; 32] {
        x25519_dalek::PublicKey::from(&self.secret()).to_bytes()
    }
}

fn agree_refusing_low_order_points(me: &x25519_dalek::StaticSecret, them: &[u8; 32]) -> Result<[u8; 32], CryptoError> {
    let ss = me.diffie_hellman(&x25519_dalek::PublicKey::from(*them));
    if !ss.was_contributory() {
        return Err(CryptoError::Tampered);
    }
    Ok(ss.to_bytes())
}

fn box_key(eph_ss: &[u8; 32], static_ss: &[u8; 32], eph: &[u8; 32], to: &[u8; 32], maker: &[u8; 32], context: &[u8]) -> [u8; 32] {
    let mut ikm = [0u8; 64];
    ikm[..32].copy_from_slice(eph_ss);
    ikm[32..].copy_from_slice(static_ss);
    let mut info = Vec::with_capacity(eph.len() + to.len() + maker.len() + context.len());
    info.extend_from_slice(eph);
    info.extend_from_slice(to);
    info.extend_from_slice(maker);
    info.extend_from_slice(context);
    let k = derive32(KEY_BOX, &ikm, &info);
    ikm.zeroize();
    k
}

pub fn seal_to(maker: &DeviceSecret, to: &[u8; 32], plain: &[u8], context: &[u8]) -> Result<([u8; 32], Vec<u8>), CryptoError> {
    let eph = x25519_dalek::StaticSecret::from(random_bytes::<32>()?);
    let eph_pub = x25519_dalek::PublicKey::from(&eph).to_bytes();
    let (mut a, mut b) = (agree_refusing_low_order_points(&eph, to)?, agree_refusing_low_order_points(&maker.secret(), to)?);
    let mut k = box_key(&a, &b, &eph_pub, to, &maker.public(), context);
    let sealed = seal_with(&k, plain, context);
    a.zeroize();
    b.zeroize();
    k.zeroize();
    Ok((eph_pub, sealed?))
}

pub fn open_from(me: &DeviceSecret, maker: &[u8; 32], eph: &[u8; 32], sealed: &[u8], context: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let s = me.secret();
    let (mut a, mut b) = (agree_refusing_low_order_points(&s, eph)?, agree_refusing_low_order_points(&s, maker)?);
    let mut k = box_key(&a, &b, eph, &me.public(), maker, context);
    let out = open_with(&k, sealed, context).map_err(without_a_passphrase);
    a.zeroize();
    b.zeroize();
    k.zeroize();
    out
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pins(pub BTreeMap<DeviceId, String>);

impl Pins {
    pub fn pin(&mut self, device: &DeviceId, key: &[u8; 32]) -> bool {
        let h = hex(key);
        self.0.entry(device.clone()).or_insert_with(|| h.clone()) == &h
    }

    pub fn get(&self, device: &DeviceId) -> Option<[u8; 32]> {
        unhex(self.0.get(device)?)?.as_slice().try_into().ok()
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRecord {
    pub format: u32,
    pub space: SpaceId,
    pub device: DeviceId,
    pub x25519: String,
    pub quire: String,
    #[serde(with = "hex_bytes")]
    pub name: Vec<u8>,
    pub epoch: u32,
    pub made: i64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub since: BTreeMap<String, LanePos>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bound: bool,
    #[serde(default)]
    pub mac: String,
}

const DEVICE_MAC: &str = "quire-sync/device-record/v1";

impl DeviceRecord {
    pub fn make(space: &SpaceId, device: &DeviceId, secret: &DeviceSecret, name: &str, keys: &KeySet) -> Result<Self, CryptoError> {
        Self::make_at(space, device, secret, name, keys, BTreeMap::new(), false)
    }

    pub fn make_at(
        space: &SpaceId,
        device: &DeviceId,
        secret: &DeviceSecret,
        name: &str,
        keys: &KeySet,
        since: BTreeMap<String, LanePos>,
        bound: bool,
    ) -> Result<Self, CryptoError> {
        let epoch = keys.current();
        let aad = format!("quire-sync/device-name/{space}/{device}");
        let name = keys.current_keys().seal(name.as_bytes(), aad.as_bytes())?;
        let mut r = Self {
            format: 1,
            space: space.clone(),
            device: device.clone(),
            x25519: hex(&secret.public()),
            quire: env!("CARGO_PKG_VERSION").to_string(),
            name,
            epoch,
            made: unix_now(),
            since,
            bound,
            mac: String::new(),
        };
        r.mac = hex(&keys.current_keys().mac(DEVICE_MAC, &r.body()));
        Ok(r)
    }

    fn body(&self) -> Vec<u8> {
        serde_json::to_vec(&Self { mac: String::new(), ..self.clone() }).unwrap_or_default()
    }

    pub fn verify(&self, keys: &KeySet, space: &SpaceId, device: &DeviceId) -> Option<([u8; 32], String)> {
        if self.space != *space || self.device != *device {
            return None;
        }
        let k = keys.get(self.epoch)?;
        if !k.verify_mac(DEVICE_MAC, &self.body(), &unhex(&self.mac)?) {
            return None;
        }
        let aad = format!("quire-sync/device-name/{space}/{device}");
        let name = k.open(&self.name, aad.as_bytes()).ok().and_then(|b| String::from_utf8(b).ok())?;
        let key: [u8; 32] = unhex(&self.x25519)?.as_slice().try_into().ok()?;
        Some((key, name))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removed {
    pub device: DeviceId,
    #[serde(default)]
    pub lanes: BTreeMap<String, LanePos>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub key: String,
    pub eph: String,
    #[serde(with = "hex_bytes")]
    pub sealed: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpochRecord {
    pub format: u32,
    pub space: SpaceId,
    pub epoch: u32,
    pub maker: DeviceId,
    pub maker_key: String,
    pub made: i64,
    pub removed: Vec<Removed>,
    pub members: BTreeMap<DeviceId, Member>,
    pub wrapped: WrappedKey,
    #[serde(with = "hex_bytes")]
    pub prev: Vec<u8>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub seen: BTreeMap<DeviceId, BTreeMap<String, LanePos>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snapshots: Vec<(String, String, String)>,
    #[serde(default)]
    pub check: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    #[error("this device was removed from the sync vault by another device")]
    Removed,
    #[error("this device doesn't have the vault's new key")]
    NotMember,
    #[error(
        "two devices changed the vault's key at the same moment and one removed the other ({0}); choose the one you trust: `quire-cli sync trust-key`"
    )]
    Conflict(String),
    #[error("a key change in the sync vault doesn't check out: {0}")]
    Invalid(String),
    #[error("wrong passphrase")]
    WrongPassphrase,
}

fn passphrase_error(e: &CryptoError) -> KeyError {
    if *e == CryptoError::WrongPassphrase { KeyError::WrongPassphrase } else { KeyError::Invalid(e.to_string()) }
}

const RECORD_MAC: &str = "quire-sync/epoch-record/v1";

impl EpochRecord {
    fn context(&self) -> Vec<u8> {
        let members: Vec<(&DeviceId, &str)> = self.members.iter().map(|(d, m)| (d, m.key.as_str())).collect();
        let head = serde_json::json!({
            "format": self.format, "space": self.space, "epoch": self.epoch, "maker": self.maker,
            "maker_key": self.maker_key, "made": self.made, "removed": self.removed, "members": members,
        });
        let mut ctx = b"quire-sync/epoch/v1\0".to_vec();
        ctx.extend_from_slice(&Sha256::digest(serde_json::to_vec(&head).unwrap_or_default()));
        ctx
    }

    fn body(&self) -> Vec<u8> {
        serde_json::to_vec(&Self { check: String::new(), ..self.clone() }).unwrap_or_default()
    }

    fn prev_aad(space: &SpaceId, epoch: u32) -> Vec<u8> {
        format!("quire-sync/epoch-prev/{space}/{epoch}").into_bytes()
    }

    pub fn make(
        space: &SpaceId,
        keys: &KeySet,
        maker: &DeviceId,
        maker_secret: &DeviceSecret,
        members: &[(DeviceId, [u8; 32])],
        removed: Vec<Removed>,
        passphrase: &str,
        kdf: KdfParams,
    ) -> Result<(Self, VaultKey), CryptoError> {
        let prev = keys.current_raw().ok_or_else(|| CryptoError::UnknownEpoch(keys.current()))?;
        let new = VaultKey::generate()?;
        let epoch = keys.current() + 1;
        let new_keys = new.keys();
        let prev_sealed = seal_with(&raw_bytes(&new), prev.as_bytes(), &Self::prev_aad(space, epoch))?;
        let mut r = Self {
            format: 1,
            space: space.clone(),
            epoch,
            maker: maker.clone(),
            maker_key: hex(&maker_secret.public()),
            made: unix_now(),
            removed,
            members: members.iter().map(|(d, k)| (d.clone(), Member { key: hex(k), eph: String::new(), sealed: Vec::new() })).collect(),
            wrapped: WrappedKey::wrap(&new, passphrase, kdf)?,
            prev: prev_sealed,
            seen: BTreeMap::new(),
            snapshots: Vec::new(),
            check: String::new(),
        };
        let ctx = r.context();
        for (d, k) in members {
            let (eph, sealed) = seal_to(maker_secret, k, new.as_bytes(), &ctx)?;
            if let Some(m) = r.members.get_mut(d) {
                m.eph = hex(&eph);
                m.sealed = sealed;
            }
        }
        r.check = hex(&new_keys.mac(RECORD_MAC, &r.body()));
        Ok((r, new))
    }

    #[must_use]
    pub fn with_context(
        mut self,
        key: &VaultKey,
        seen: BTreeMap<DeviceId, BTreeMap<String, LanePos>>,
        snapshots: Vec<(String, String, String)>,
    ) -> Self {
        self.seen = seen;
        self.snapshots = snapshots;
        self.check = hex(&key.keys().mac(RECORD_MAC, &self.body()));
        self
    }

    pub fn verify(&self, key: &VaultKey) -> bool {
        unhex(&self.check).is_some_and(|tag| key.keys().verify_mac(RECORD_MAC, &self.body(), &tag))
    }

    fn checked(&self, key: VaultKey) -> Result<VaultKey, KeyError> {
        if self.verify(&key) { Ok(key) } else { Err(KeyError::Invalid("its check doesn't match".into())) }
    }

    pub fn open_as(&self, me: &DeviceId, secret: &DeviceSecret, maker_key: &[u8; 32]) -> Result<VaultKey, KeyError> {
        if self.removed.iter().any(|r| r.device == *me) {
            return Err(KeyError::Removed);
        }
        let Some(m) = self.members.get(me) else { return Err(KeyError::NotMember) };
        if m.key != hex(&secret.public()) {
            return Err(KeyError::NotMember);
        }
        if self.maker_key != hex(maker_key) {
            return Err(KeyError::Invalid("its maker's key isn't the one this device knows".into()));
        }
        let eph: [u8; 32] = unhex(&m.eph).and_then(|e| e.as_slice().try_into().ok()).ok_or_else(|| KeyError::Invalid("bad key".into()))?;
        let mut bytes = open_from(secret, maker_key, &eph, &m.sealed, &self.context())
            .map_err(|e| KeyError::Invalid(format!("its key for this device doesn't open ({e})")))?;
        let arr: Option<[u8; 32]> = bytes.as_slice().try_into().ok();
        bytes.zeroize();
        self.checked(VaultKey::from_bytes(arr.ok_or_else(|| KeyError::Invalid("bad key".into()))?))
    }

    pub fn open_with_passphrase(&self, passphrase: &str) -> Result<VaultKey, KeyError> {
        let k = self.wrapped.unwrap(passphrase).map_err(|e| passphrase_error(&e))?;
        self.checked(k)
    }

    pub fn prev_key(&self, key: &VaultKey) -> Result<VaultKey, KeyError> {
        let mut bytes = open_with(&raw_bytes(key), &self.prev, &Self::prev_aad(&self.space, self.epoch))
            .map_err(|e| KeyError::Invalid(format!("the previous key doesn't open ({e})")))?;
        let arr: Option<[u8; 32]> = bytes.as_slice().try_into().ok();
        bytes.zeroize();
        Ok(VaultKey::from_bytes(arr.ok_or_else(|| KeyError::Invalid("bad key".into()))?))
    }

    pub fn removes(&self, d: &DeviceId) -> bool {
        self.removed.iter().any(|r| r.device == *d)
    }
}

fn raw_bytes(k: &VaultKey) -> [u8; 32] {
    *k.as_bytes()
}

pub fn ordered(cands: &[EpochRecord]) -> Vec<&EpochRecord> {
    let removed: BTreeSet<&DeviceId> = cands.iter().flat_map(|c| c.removed.iter().map(|r| &r.device)).collect();
    let mut v: Vec<&EpochRecord> = cands.iter().collect();
    v.sort_by(|a, b| (removed.contains(&a.maker), &a.maker, &a.check).cmp(&(removed.contains(&b.maker), &b.maker, &b.check)));
    v
}

#[derive(Debug, Clone)]
pub struct Resolved {
    pub keys: KeySet,
    pub records: BTreeMap<u32, EpochRecord>,
    pub removed: BTreeMap<DeviceId, Removed>,
    pub stuck: Option<(u32, KeyError)>,
    pub vouched: BTreeMap<DeviceId, VouchedLanes>,
}

impl Resolved {
    pub fn rules(&self, lane: &str) -> LaneRules {
        let says_where_lanes_stood = |r: &EpochRecord| !r.seen.is_empty();
        LaneRules {
            changes: self
                .records
                .iter()
                .filter(|(_, r)| says_where_lanes_stood(r))
                .map(|(e, r)| (*e, r.seen.iter().filter_map(|(d, l)| Some((d.clone(), *l.get(lane)?))).collect()))
                .collect(),
            vouched: self.vouched.iter().filter_map(|(d, v)| Some((d.clone(), v.in_lane(lane)?))).collect(),
            snapshots: self
                .records
                .values()
                .next_back()
                .map_or_default(|r| r.snapshots.iter().filter(|(l, _, _)| l == lane).map(|(_, n, h)| (n.clone(), h.clone())).collect()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VouchedLanes {
    pub epoch: u32,
    pub since: BTreeMap<String, LanePos>,
    pub binds_headers: bool,
}

impl VouchedLanes {
    fn in_lane(&self, lane: &str) -> Option<VouchedLane> {
        Some(VouchedLane { epoch: self.epoch, since: *self.since.get(lane)?, binds_headers: self.binds_headers })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VouchedLane {
    pub epoch: u32,
    pub since: LanePos,
    pub binds_headers: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaneRules {
    pub changes: Vec<(u32, BTreeMap<DeviceId, LanePos>)>,
    pub vouched: BTreeMap<DeviceId, VouchedLane>,
    pub snapshots: Vec<(String, String)>,
}

impl LaneRules {
    pub fn allows(&self, dev: &DeviceId, seg: u32, line: u64, n: u64, sealed: &[u8]) -> bool {
        let epoch = crate::crypto::sealed_epoch(sealed).unwrap_or(0);
        let header_is_bound = sealed.first() == Some(&crate::crypto::SEALED_V2);
        let vouched = self.vouched.get(dev);
        let newest_change = self.changes.iter().map(|c| c.0).max().unwrap_or(0);
        if let Some(v) = vouched
            && v.binds_headers
            && v.epoch >= newest_change
            && !header_is_bound
            && !v.since.covers(seg, line, n)
        {
            return false;
        }
        self.changes.iter().all(|(e, seen)| {
            epoch >= *e
                || seen.get(dev).is_some_and(|p| p.covers(seg, line, n))
                || vouched.is_some_and(|v| v.epoch >= *e && v.since.covers(seg, line, n))
        })
    }

    pub fn takes_snapshot(&self, current: u32, epoch: u32, name: &str, manifest_sha256: &str) -> bool {
        epoch == current || self.snapshots.iter().any(|(n, h)| n == name && h == manifest_sha256)
    }
}

pub fn resolve(keys: &KeySet, records: &[EpochRecord], me: &DeviceId, secret: Option<&DeviceSecret>, pins: &Pins) -> Resolved {
    resolve_trusting(keys, records, me, secret, pins, &BTreeMap::new())
}

pub fn resolve_trusting(
    keys: &KeySet,
    records: &[EpochRecord],
    me: &DeviceId,
    secret: Option<&DeviceSecret>,
    pins: &Pins,
    trust: &BTreeMap<u32, DeviceId>,
) -> Resolved {
    let mut by_epoch: BTreeMap<u32, Vec<EpochRecord>> = BTreeMap::new();
    for r in records {
        by_epoch.entry(r.epoch).or_default().push(r.clone());
    }
    let mut out = keys.clone();
    let mut taken: BTreeMap<u32, EpochRecord> = BTreeMap::new();
    for e in (1..=keys.current()).rev() {
        let Some(k) = out.raw(e).cloned() else { continue };
        if let Some(r) = by_epoch.get(&e).and_then(|c| c.iter().find(|r| r.verify(&k))) {
            if out.get(e - 1).is_none()
                && let Ok(p) = r.prev_key(&k)
            {
                out.insert(e - 1, p);
            }
            taken.insert(e, r.clone());
        }
    }
    let mut stuck = None;
    let mut e = out.current() + 1;
    while let Some(cands) = by_epoch.get(&e) {
        let members_before = taken.get(&(e - 1)).map(|r| &r.members);
        let eligible: Vec<&EpochRecord> = ordered(cands)
            .into_iter()
            .filter(|r| {
                let was_a_member = members_before.is_none_or(|m| m.contains_key(&r.maker));
                let was_removed = taken.values().any(|t| t.removes(&r.maker));
                let is_known_here_by_that_key = pins.get(&r.maker).is_some_and(|k| hex(&k) == r.maker_key);
                was_a_member && !was_removed && is_known_here_by_that_key
            })
            .collect();
        let chosen: Vec<&EpochRecord> = match (two_remove_each_other(&eligible), trust.get(&e)) {
            (false, _) => eligible,
            (true, Some(m)) => eligible.into_iter().filter(|r| r.maker == *m).collect(),
            (true, None) => {
                let mut makers: Vec<String> = eligible.iter().map(|r| r.maker.0.get(..8).unwrap_or(&r.maker.0).to_string()).collect();
                makers.sort();
                makers.dedup();
                stuck = Some((e, KeyError::Conflict(makers.join(", "))));
                break;
            }
        };
        let mut got = None;
        let mut why = KeyError::NotMember;
        for r in chosen {
            let Some(secret) = secret else { break };
            let Some(maker_key) = pins.get(&r.maker) else {
                why = KeyError::Invalid("its maker's device key isn't known here yet".into());
                continue;
            };
            match r.open_as(me, secret, &maker_key) {
                Ok(k) => {
                    let follows_the_key_here =
                        r.prev_key(&k).ok().as_ref().map(VaultKey::as_bytes) == out.raw(e - 1).map(VaultKey::as_bytes);
                    if follows_the_key_here {
                        got = Some((r.clone(), k));
                        break;
                    }
                    why = KeyError::Invalid("it doesn't follow the vault's key".into());
                }
                Err(KeyError::Removed) => why = KeyError::Removed,
                Err(err) if why != KeyError::Removed => why = err,
                Err(_) => {}
            }
        }
        let Some((r, k)) = got else {
            stuck = Some((e, why));
            break;
        };
        out.insert(e, k);
        taken.insert(e, r);
        e += 1;
    }
    let mut removed = BTreeMap::new();
    for r in taken.values() {
        for x in &r.removed {
            removed.insert(x.device.clone(), x.clone());
        }
    }
    Resolved { keys: out, records: taken, removed, stuck, vouched: BTreeMap::new() }
}

fn two_remove_each_other(records: &[&EpochRecord]) -> bool {
    records.iter().any(|a| records.iter().any(|b| a.maker != b.maker && a.removes(&b.maker) && b.removes(&a.maker)))
}

pub fn join_with_passphrase(epoch0: &WrappedKey, records: &[EpochRecord], passphrase: &str) -> Result<KeySet, KeyError> {
    let mut best: Option<(u32, VaultKey)> = None;
    for r in records {
        if best.as_ref().is_some_and(|(e, _)| *e >= r.epoch) {
            continue;
        }
        if let Ok(k) = r.open_with_passphrase(passphrase) {
            best = Some((r.epoch, k));
        }
    }
    let Some((epoch, key)) = best else {
        let key_was_changed = !records.is_empty();
        if key_was_changed {
            return Err(KeyError::WrongPassphrase);
        }
        return epoch0.unwrap(passphrase).map(|k| KeySet::new(&k)).map_err(|e| passphrase_error(&e));
    };
    Ok(walk_down(epoch, key, records))
}

pub fn join_with_key(key: &VaultKey, records: &[EpochRecord]) -> KeySet {
    match records.iter().filter(|r| r.verify(key)).max_by_key(|r| r.epoch) {
        Some(r) => walk_down(r.epoch, key.clone(), records),
        None => KeySet::new(key),
    }
}

fn walk_down(epoch: u32, key: VaultKey, records: &[EpochRecord]) -> KeySet {
    let mut set = KeySet { current: epoch, keys: BTreeMap::new(), raw: BTreeMap::new() };
    set.insert(epoch, key.clone());
    let mut cur = (epoch, key);
    while cur.0 > 0 {
        let Some(r) = records.iter().find(|r| r.epoch == cur.0 && r.verify(&cur.1)) else { break };
        let Ok(p) = r.prev_key(&cur.1) else { break };
        set.insert(cur.0 - 1, p.clone());
        cur = (cur.0 - 1, p);
    }
    set.current = epoch;
    set
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev() -> (DeviceId, DeviceSecret) {
        (DeviceId::random().unwrap(), DeviceSecret::generate().unwrap())
    }

    #[test]
    fn boxes_open_only_for_their_device_and_maker() {
        let (maker, other, to) = (DeviceSecret::generate().unwrap(), DeviceSecret::generate().unwrap(), DeviceSecret::generate().unwrap());
        let (eph, sealed) = seal_to(&maker, &to.public(), b"secret", b"ctx").unwrap();
        assert_eq!(open_from(&to, &maker.public(), &eph, &sealed, b"ctx").unwrap(), b"secret");
        assert!(open_from(&other, &maker.public(), &eph, &sealed, b"ctx").is_err(), "another device");
        assert!(open_from(&to, &other.public(), &eph, &sealed, b"ctx").is_err(), "another claimed maker");
        assert!(open_from(&to, &maker.public(), &eph, &sealed, b"other").is_err(), "another context");
        assert!(open_from(&to, &[0; 32], &eph, &sealed, b"ctx").is_err(), "a low-order point");
    }

    #[test]
    fn removing_a_device_gives_the_new_key_to_the_others_only() {
        let space = SpaceId::random().unwrap();
        let k0 = VaultKey::generate().unwrap();
        let keys = KeySet::new(&k0);
        let ((a, sa), (b, sb), (r, sr)) = (dev(), dev(), dev());
        let mut pins = Pins::default();
        for (d, s) in [(&a, &sa), (&b, &sb), (&r, &sr)] {
            assert!(pins.pin(d, &s.public()));
        }
        let removed = vec![Removed { device: r.clone(), lanes: BTreeMap::new() }];
        let (rec, k1) = EpochRecord::make(
            &space,
            &keys,
            &a,
            &sa,
            &[(a.clone(), sa.public()), (b.clone(), sb.public())],
            removed,
            "new pass",
            KdfParams::TEST,
        )
        .unwrap();
        let rb = resolve(&keys, std::slice::from_ref(&rec), &b, Some(&sb), &pins);
        assert_eq!(rb.keys.current(), 1);
        assert_eq!(rb.keys.raw(1).unwrap().as_bytes(), k1.as_bytes());
        assert!(rb.removed.contains_key(&r));
        let rr = resolve(&keys, std::slice::from_ref(&rec), &r, Some(&sr), &pins);
        assert_eq!(rr.keys.current(), 0);
        assert_eq!(rr.stuck.unwrap().1, KeyError::Removed);
        let wrapped0 = WrappedKey::wrap(&k0, "old pass", KdfParams::TEST).unwrap();
        let j = join_with_passphrase(&wrapped0, std::slice::from_ref(&rec), "new pass").unwrap();
        assert_eq!((j.current(), j.raw(0).unwrap().as_bytes()), (1, k0.as_bytes()));
        assert!(join_with_passphrase(&wrapped0, std::slice::from_ref(&rec), "old pass").is_err());
        let j = join_with_key(&k1, std::slice::from_ref(&rec));
        assert_eq!(j.raw(0).unwrap().as_bytes(), k0.as_bytes());
        let mut changed_on_the_way = rec;
        changed_on_the_way.removed.clear();
        assert_eq!(resolve(&keys, &[changed_on_the_way], &b, Some(&sb), &pins).keys.current(), 0);
    }

    #[test]
    fn a_removed_device_cant_win_a_race_with_its_own_record() {
        let space = SpaceId::random().unwrap();
        let keys = KeySet::new(&VaultKey::generate().unwrap());
        let ((a, sa), (b, sb), (r, sr)) = (dev(), dev(), dev());
        let mut pins = Pins::default();
        for (d, s) in [(&a, &sa), (&b, &sb), (&r, &sr)] {
            pins.pin(d, &s.public());
        }
        let all = |x: &[(&DeviceId, &DeviceSecret)]| x.iter().map(|(d, s)| ((*d).clone(), s.public())).collect::<Vec<_>>();
        let (real, k1) = EpochRecord::make(
            &space,
            &keys,
            &a,
            &sa,
            &all(&[(&a, &sa), (&b, &sb)]),
            vec![Removed { device: r.clone(), lanes: BTreeMap::new() }],
            "p",
            KdfParams::TEST,
        )
        .unwrap();
        let (made_by_the_removed_device, _) =
            EpochRecord::make(&space, &keys, &r, &sr, &all(&[(&a, &sa), (&b, &sb), (&r, &sr)]), vec![], "p", KdfParams::TEST).unwrap();
        for order in [vec![real.clone(), made_by_the_removed_device.clone()], vec![made_by_the_removed_device, real.clone()]] {
            let got = resolve(&keys, &order, &b, Some(&sb), &pins);
            assert_eq!(got.keys.raw(1).unwrap().as_bytes(), k1.as_bytes());
        }
        let (removes_its_remover, k_rogue) = EpochRecord::make(
            &space,
            &keys,
            &r,
            &sr,
            &all(&[(&b, &sb), (&r, &sr)]),
            vec![Removed { device: a.clone(), lanes: BTreeMap::new() }],
            "p",
            KdfParams::TEST,
        )
        .unwrap();
        for order in [vec![real.clone(), removes_its_remover.clone()], vec![removes_its_remover, real.clone()]] {
            let got = resolve(&keys, &order, &b, Some(&sb), &pins);
            assert_eq!(got.keys.current(), 0, "no rule can tell which is honest, so neither is taken until the person chooses");
            assert!(matches!(got.stuck, Some((1, KeyError::Conflict(_)))), "{:?}", got.stuck);
            let trust = BTreeMap::from([(1, a.clone())]);
            let got = resolve_trusting(&keys, &order, &b, Some(&sb), &pins, &trust);
            assert_eq!(got.keys.raw(1).unwrap().as_bytes(), k1.as_bytes());
            let trust = BTreeMap::from([(1, r.clone())]);
            let got = resolve_trusting(&keys, &order, &b, Some(&sb), &pins, &trust);
            assert_eq!(got.keys.raw(1).unwrap().as_bytes(), k_rogue.as_bytes(), "the person's choice, even a bad one");
        }
        let (m, sm) = dev();
        assert!(pins.get(&m).is_none());
        let (by_a_device_never_pinned, _) = EpochRecord::make(
            &space,
            &keys,
            &m,
            &sm,
            &all(&[(&b, &sb), (&m, &sm)]),
            vec![Removed { device: a.clone(), lanes: BTreeMap::new() }],
            "p",
            KdfParams::TEST,
        )
        .unwrap();
        for order in [vec![real.clone(), by_a_device_never_pinned.clone()], vec![by_a_device_never_pinned, real]] {
            let got = resolve(&keys, &order, &b, Some(&sb), &pins);
            assert_eq!(got.keys.raw(1).unwrap().as_bytes(), k1.as_bytes());
        }
    }

    #[test]
    fn device_records_are_authentic_or_ignored() {
        let space = SpaceId::random().unwrap();
        let keys = KeySet::new(&VaultKey::generate().unwrap());
        let (d, s) = dev();
        let rec = DeviceRecord::make(&space, &d, &s, "Asha's laptop", &keys).unwrap();
        assert_eq!(rec.verify(&keys, &space, &d), Some((s.public(), "Asha's laptop".to_string())));
        assert!(!serde_json::to_string(&rec).unwrap().contains("Asha"), "the name is sealed");
        assert!(rec.verify(&keys, &space, &DeviceId::random().unwrap()).is_none(), "found in another device's folder");
        let mut forged = rec;
        forged.x25519 = hex(&DeviceSecret::generate().unwrap().public());
        assert!(forged.verify(&keys, &space, &d).is_none());
    }
}
