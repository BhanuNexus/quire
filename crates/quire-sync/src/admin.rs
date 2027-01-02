// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, BTreeSet};

use crate::crypto::{CryptoError, KdfParams, VaultKey};
use crate::keyring::{
    DeviceRecord, DeviceSecret, EpochRecord, KeyError, KeySet, LaneRules, Pins, Removed, Resolved, VouchedLane, resolve, resolve_trusting,
};
use crate::protocol::{DeviceId, LanePos, SpaceId};
use crate::transport::TransportError;

pub trait SpaceAdmin {
    fn check_format(&self) -> Result<(), TransportError> {
        Ok(())
    }
    fn key_records(&self) -> Result<Vec<EpochRecord>, TransportError>;
    fn put_key_record(&self, r: &EpochRecord) -> Result<(), TransportError>;
    fn device_records(&self) -> Result<Vec<DeviceRecord>, TransportError>;
    fn put_device_record(&self, r: &DeviceRecord) -> Result<(), TransportError>;
    fn writers(&self) -> Result<Vec<DeviceId>, TransportError>;
    fn lane_ends(&self) -> Result<BTreeMap<DeviceId, LanePos>, TransportError>;
    fn set_removed(&self, removed: BTreeMap<DeviceId, LanePos>);
    fn set_keys(&self, keys: &KeySet);
    fn set_rules(&self, rules: LaneRules);
    fn own_end(&self) -> Result<LanePos, TransportError> {
        Ok(LanePos::default())
    }
    fn snapshots(&self) -> Vec<(String, String)> {
        Vec::new()
    }
    fn trouble(&self) -> Option<String> {
        None
    }
    fn shut_out(&self, device: &DeviceId) -> Result<(), TransportError> {
        let _ = device;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: DeviceId,
    pub name: Option<String>,
    pub quire: Option<String>,
    pub this: bool,
    pub removed: bool,
    pub has_key: bool,
}

impl DeviceInfo {
    pub fn label(&self) -> String {
        let short = self.id.0.get(..8).unwrap_or(&self.id.0);
        match &self.name {
            Some(n) if !n.trim().is_empty() => format!("{} ({short})", n.trim()),
            _ => format!("device {short}"),
        }
    }
}

struct VerifiedDevice {
    id: DeviceId,
    key: [u8; 32],
    name: String,
    quire: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NeverSeenDevices {
    Pin,
    Ignore,
}

impl NeverSeenDevices {
    fn unless_a_key_change_waits(records: &[EpochRecord], keys: &KeySet) -> Self {
        if records.iter().any(|r| r.epoch > keys.current()) { Self::Ignore } else { Self::Pin }
    }
}

fn pin_verified(
    space: &SpaceId,
    keys: &KeySet,
    records: &[DeviceRecord],
    pins: &mut Pins,
    latest: Option<&EpochRecord>,
    never_seen: NeverSeenDevices,
) -> Vec<VerifiedDevice> {
    let mut out = Vec::new();
    for r in records {
        let Some((key, name)) = r.verify(keys, space, &r.device) else { continue };
        let still_trusted = latest.is_none_or(|change| {
            let names_this_key = change.members.get(&r.device).is_some_and(|m| m.key == crate::crypto::hex(&key));
            r.epoch >= change.epoch || names_this_key
        });
        let may_be_pinned = pins.get(&r.device).is_some() || never_seen == NeverSeenDevices::Pin;
        if still_trusted && may_be_pinned && pins.pin(&r.device, &key) {
            out.push(VerifiedDevice { id: r.device.clone(), key, name, quire: r.quire.clone() });
        }
    }
    out
}

fn vouched(space: &SpaceId, keys: &KeySet, records: &[DeviceRecord], pins: &Pins) -> BTreeMap<DeviceId, VouchedLane> {
    records
        .iter()
        .filter(|r| r.verify(keys, space, &r.device).is_some_and(|(k, _)| pins.get(&r.device) == Some(k)))
        .map(|r| (r.device.clone(), VouchedLane { epoch: r.epoch, since: r.since }))
        .collect()
}

pub fn publish_self(
    admin: &dyn SpaceAdmin,
    space: &SpaceId,
    me: &DeviceId,
    secret: &DeviceSecret,
    name: &str,
    keys: &KeySet,
) -> Result<(), TransportError> {
    admin.check_format()?;
    let records = admin.device_records()?;
    let mine = records.iter().find(|r| r.device == *me && r.verify(keys, space, me).is_some_and(|(k, _)| k == secret.public()));
    let still_valid = mine.filter(|r| r.epoch == keys.current());
    let up_to_date =
        still_valid.is_some_and(|r| r.quire == env!("CARGO_PKG_VERSION") && r.verify(keys, space, me).is_some_and(|(_, n)| n == name));
    if up_to_date {
        return Ok(());
    }
    let since = if let Some(r) = still_valid {
        r.since
    } else {
        let own_end = admin.own_end()?;
        if let Some(why) = admin.trouble() {
            return Err(TransportError::Refused(why));
        }
        own_end
    };
    let rec = DeviceRecord::make(space, me, secret, name, keys, since).map_err(|e| TransportError::Refused(e.to_string()))?;
    admin.put_device_record(&rec)
}

pub fn refresh_keys(
    admin: &dyn SpaceAdmin,
    space: &SpaceId,
    me: &DeviceId,
    secret: Option<&DeviceSecret>,
    keys: &KeySet,
    pins: &mut Pins,
) -> Result<Resolved, TransportError> {
    refresh_keys_trusting(admin, space, me, secret, keys, pins, &BTreeMap::new())
}

pub fn refresh_keys_trusting(
    admin: &dyn SpaceAdmin,
    space: &SpaceId,
    me: &DeviceId,
    secret: Option<&DeviceSecret>,
    keys: &KeySet,
    pins: &mut Pins,
    trust: &BTreeMap<u32, DeviceId>,
) -> Result<Resolved, TransportError> {
    let records = admin.key_records()?;
    let devs = admin.device_records()?;
    let before = resolve(keys, &records, me, None, pins);
    pin_verified(
        space,
        keys,
        &devs,
        pins,
        before.records.values().next_back(),
        NeverSeenDevices::unless_a_key_change_waits(&records, keys),
    );
    let mut r = resolve_trusting(keys, &records, me, secret, pins, trust);
    if r.keys.current() > keys.current() {
        let never_seen = NeverSeenDevices::unless_a_key_change_waits(&records, &r.keys);
        pin_verified(space, &r.keys, &devs, pins, r.records.values().next_back(), never_seen);
        admin.check_format()?;
    }
    r.vouched = vouched(space, &r.keys, &devs, pins);
    admin.set_keys(&r.keys);
    Ok(r)
}

pub fn devices(
    admin: &dyn SpaceAdmin,
    space: &SpaceId,
    me: &DeviceId,
    keys: &KeySet,
    pins: &mut Pins,
    removed: &BTreeSet<DeviceId>,
) -> Result<Vec<DeviceInfo>, TransportError> {
    let records = admin.device_records()?;
    let key_records = admin.key_records()?;
    let never_seen = NeverSeenDevices::unless_a_key_change_waits(&key_records, keys);
    let latest = resolve(keys, &key_records, me, None, pins).records.into_values().next_back();
    let good = pin_verified(space, keys, &records, pins, latest.as_ref(), never_seen);
    let mut ids: BTreeSet<DeviceId> = admin.writers()?.into_iter().collect();
    ids.extend(good.iter().map(|g| g.id.clone()));
    ids.insert(me.clone());
    let mut out: Vec<DeviceInfo> = ids
        .into_iter()
        .map(|id| {
            let g = good.iter().find(|g| g.id == id);
            let name_of_a_removed_device = || {
                let r = records.iter().find(|r| r.device == id && removed.contains(&id))?;
                r.verify(keys, space, &id).map(|(_, name)| (name, r.quire.clone()))
            };
            let shown = g.map(|g| (g.name.clone(), g.quire.clone())).or_else(name_of_a_removed_device);
            DeviceInfo {
                this: id == *me,
                removed: removed.contains(&id),
                name: shown.as_ref().map(|s| s.0.clone()),
                quire: shown.map(|s| s.1),
                has_key: g.is_some(),
                id,
            }
        })
        .collect();
    out.sort_by_key(|d| (!d.this, d.removed, d.label()));
    Ok(out)
}

pub struct Removal<'a> {
    pub space: &'a SpaceId,
    pub me: &'a DeviceId,
    pub secret: &'a DeviceSecret,
    pub keys: &'a KeySet,
    pub target: &'a DeviceId,
    pub passphrase: &'a str,
    pub kdf: KdfParams,
    pub removed: &'a BTreeSet<DeviceId>,
}

impl std::fmt::Debug for Removal<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Removal").field("space", self.space).field("me", self.me).field("target", self.target).finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub struct Removed1 {
    pub record: EpochRecord,
    pub key: VaultKey,
    pub members: Vec<DeviceId>,
    pub left_out: Vec<DeviceId>,
}

pub fn remove_device(admin: &dyn SpaceAdmin, r: &Removal<'_>, pins: &mut Pins) -> Result<Removed1, TransportError> {
    admin.check_format()?;
    if r.target == r.me {
        return Err(TransportError::Refused("To remove this device, turn sync off here (or remove it from another device).".into()));
    }
    let fresh = refresh_keys(admin, r.space, r.me, Some(r.secret), r.keys, pins)?;
    if let Some((e, why)) = &fresh.stuck {
        return Err(TransportError::Refused(format!("This device can't take the vault's key {e}: {why}")));
    }
    let keys = fresh.keys;
    let records = admin.device_records()?;
    let good = pin_verified(r.space, &keys, &records, pins, fresh.records.values().next_back(), NeverSeenDevices::Pin);
    let mut members: Vec<(DeviceId, [u8; 32])> = good
        .iter()
        .filter(|g| g.id != *r.target && !r.removed.contains(&g.id) && !fresh.removed.contains_key(&g.id))
        .map(|g| (g.id.clone(), g.key))
        .collect();
    if !members.iter().any(|(d, _)| d == r.me) {
        members.push((r.me.clone(), r.secret.public()));
    }
    let writers = admin.writers()?;
    let left_out: Vec<DeviceId> = writers
        .into_iter()
        .filter(|w| w != r.target && !r.removed.contains(w) && !fresh.removed.contains_key(w) && !members.iter().any(|(d, _)| d == w))
        .collect();
    let seen = admin.lane_ends()?;
    let removed = vec![Removed { device: r.target.clone(), end: seen.get(r.target).copied().unwrap_or_default() }];
    let (record, key) = EpochRecord::make(r.space, &keys, r.me, r.secret, &members, removed, r.passphrase, r.kdf)
        .map_err(|e: CryptoError| TransportError::Refused(e.to_string()))?;
    let record = record.with_context(&key, seen, admin.snapshots());
    admin.put_key_record(&record)?;
    admin.shut_out(r.target)?;
    Ok(Removed1 { record, key, members: members.into_iter().map(|(d, _)| d).collect(), left_out })
}

pub fn stuck_notice(why: &KeyError) -> String {
    match why {
        KeyError::Removed => {
            "This device was removed from the sync vault on another device. It keeps the notes it has; to sync again, turn sync off and join the vault again with its passphrase.".into()
        }
        KeyError::NotMember => {
            "The vault's key changed and this device wasn't given the new one (it hadn't synced yet). Turn sync off and join again with the passphrase.".into()
        }
        KeyError::Conflict(makers) => format!(
            "Two devices ({makers}) removed each other from the sync vault at the same time; one of them may be a removed device. Sync stopped here until you choose the one you trust: `quire-cli sync trust-key`."
        ),
        other => format!("Sync stopped: {other}."),
    }
}

impl SpaceAdmin for crate::folder::FolderTransport {
    fn check_format(&self) -> Result<(), TransportError> {
        Self::check_format(self)
    }
    fn key_records(&self) -> Result<Vec<EpochRecord>, TransportError> {
        Ok(Self::key_records(self))
    }
    fn put_key_record(&self, r: &EpochRecord) -> Result<(), TransportError> {
        Self::put_key_record(self, r)
    }
    fn device_records(&self) -> Result<Vec<DeviceRecord>, TransportError> {
        Ok(Self::device_records(self))
    }
    fn put_device_record(&self, r: &DeviceRecord) -> Result<(), TransportError> {
        Self::put_device_record(self, r)
    }
    fn writers(&self) -> Result<Vec<DeviceId>, TransportError> {
        Ok(Self::writers(self))
    }
    fn lane_ends(&self) -> Result<BTreeMap<DeviceId, LanePos>, TransportError> {
        Self::lane_ends(self)
    }
    fn set_removed(&self, removed: BTreeMap<DeviceId, LanePos>) {
        Self::set_removed(self, removed);
    }
    fn set_keys(&self, keys: &KeySet) {
        Self::set_keys(self, keys.clone());
    }
    fn set_rules(&self, rules: LaneRules) {
        Self::set_rules(self, rules);
    }
    fn own_end(&self) -> Result<LanePos, TransportError> {
        Self::own_end(self)
    }
    fn trouble(&self) -> Option<String> {
        self.problem()
    }
    fn snapshots(&self) -> Vec<(String, String)> {
        self.snapshots_taken()
    }
}

#[cfg(feature = "remote")]
impl SpaceAdmin for crate::remote::RemoteTransport {
    fn check_format(&self) -> Result<(), TransportError> {
        Self::check_format(self)
    }
    fn key_records(&self) -> Result<Vec<EpochRecord>, TransportError> {
        Self::key_records(self)
    }
    fn put_key_record(&self, r: &EpochRecord) -> Result<(), TransportError> {
        Self::put_key_record(self, r)
    }
    fn device_records(&self) -> Result<Vec<DeviceRecord>, TransportError> {
        Self::device_records(self)
    }
    fn put_device_record(&self, r: &DeviceRecord) -> Result<(), TransportError> {
        Self::put_device_record(self, r)
    }
    fn writers(&self) -> Result<Vec<DeviceId>, TransportError> {
        Self::writers(self)
    }
    fn lane_ends(&self) -> Result<BTreeMap<DeviceId, LanePos>, TransportError> {
        Self::lane_ends(self)
    }
    fn set_removed(&self, removed: BTreeMap<DeviceId, LanePos>) {
        Self::set_removed(self, removed);
    }
    fn set_keys(&self, keys: &KeySet) {
        Self::set_keys(self, keys.clone());
    }
    fn set_rules(&self, rules: LaneRules) {
        Self::set_rules(self, rules);
    }
    fn own_end(&self) -> Result<LanePos, TransportError> {
        Self::own_end(self)
    }
    fn trouble(&self) -> Option<String> {
        self.problem()
    }
    fn snapshots(&self) -> Vec<(String, String)> {
        self.snapshots_taken()
    }
}

#[cfg(feature = "http")]
impl SpaceAdmin for crate::http::HttpTransport {
    fn key_records(&self) -> Result<Vec<EpochRecord>, TransportError> {
        Self::key_records(self)
    }
    fn put_key_record(&self, r: &EpochRecord) -> Result<(), TransportError> {
        Self::put_key_record(self, r)
    }
    fn device_records(&self) -> Result<Vec<DeviceRecord>, TransportError> {
        Ok(self
            .device_rows()?
            .into_iter()
            .filter_map(|row| {
                let r: DeviceRecord = serde_json::from_value(row.record?).ok()?;
                (r.device.0 == row.device).then_some(r)
            })
            .collect())
    }
    fn put_device_record(&self, r: &DeviceRecord) -> Result<(), TransportError> {
        Self::put_device_record(self, r)
    }
    fn writers(&self) -> Result<Vec<DeviceId>, TransportError> {
        Ok(self
            .device_rows()?
            .into_iter()
            .filter(|r| r.last_seq > 0 && crate::folder::is_device_name(&r.device))
            .map(|r| DeviceId(r.device))
            .collect())
    }
    fn lane_ends(&self) -> Result<BTreeMap<DeviceId, LanePos>, TransportError> {
        Ok(self.device_rows()?.into_iter().map(|r| (DeviceId(r.device), LanePos { n: r.last_seq, ..LanePos::default() })).collect())
    }
    fn set_removed(&self, removed: BTreeMap<DeviceId, LanePos>) {
        Self::set_removed(self, removed);
    }
    fn set_keys(&self, _keys: &KeySet) {}
    fn set_rules(&self, _rules: LaneRules) {}
    fn shut_out(&self, device: &DeviceId) -> Result<(), TransportError> {
        self.remove_device(device)
    }
}
