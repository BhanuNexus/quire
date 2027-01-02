// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use quire_intel::anchor::Anchor;
use quire_vault::{ContentHash, NotePath};
use serde::{Deserialize, Serialize};
use serde_json::Map;

use crate::ids::{ProposalId, RunId};

pub type Other = Map<String, serde_json::Value>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActorKind {
    Human,
    Agent,
    Job,
    Import,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientInfo {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub self_reported: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Via {
    McpStdio,
    McpHttp,
    Panel,
    Acp,
    Cli,
    App,
    ClientApproval,
    Sync,
    Web,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Actor {
    pub kind: ActorKind,
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<ClientInfo>,
    pub via: Via,
    #[serde(default)]
    pub device: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unverified: bool,
    #[serde(flatten)]
    pub other: Other,
}

impl Actor {
    fn new(kind: ActorKind, id: impl Into<String>, label: impl Into<String>, via: Via, device: &str) -> Self {
        Self {
            kind,
            id: id.into(),
            label: label.into(),
            client: None,
            via,
            device: device.to_string(),
            model: None,
            trace: None,
            unverified: false,
            other: Other::new(),
        }
    }

    pub fn human(device: &str) -> Self {
        Self::new(ActorKind::Human, "human", "You", Via::App, device)
    }

    pub fn command_line(device: &str) -> Self {
        let mut a = Self::new(ActorKind::Human, "human?", "Command line", Via::Cli, device);
        a.unverified = true;
        a
    }

    pub fn agent(id: impl Into<String>, label: impl Into<String>, via: Via, device: &str) -> Self {
        Self::new(ActorKind::Agent, id, label, via, device)
    }

    pub fn job(name: &str, device: &str) -> Self {
        Self::new(ActorKind::Job, format!("job:{name}"), name, Via::App, device)
    }

    pub fn import(source: &str, device: &str) -> Self {
        Self::new(ActorKind::Import, format!("import:{source}"), source, Via::App, device)
    }

    pub fn unknown(device: &str) -> Self {
        Self::new(ActorKind::Unknown, "unknown", "Outside Quire", Via::App, device)
    }

    pub fn is_human(&self) -> bool {
        self.kind == ActorKind::Human
    }

    pub fn unverified_agent(id: &str, label: impl Into<String>, via: Via, device: &str) -> Self {
        let mut a = Self::new(ActorKind::Agent, format!("{}?", id.trim_end_matches('?')), label, via, device);
        a.unverified = true;
        a
    }

    pub fn policy_key(&self) -> &str {
        if self.unverified { self.id.strip_suffix('?').unwrap_or(&self.id) } else { &self.id }
    }
}

const DEVICE_ID_RANDOM_CHARS: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
}

impl DeviceInfo {
    pub fn generate(name: impl Into<String>) -> Self {
        Self { id: crate::ids::random_id("d_", DEVICE_ID_RANDOM_CHARS), name: name.into() }
    }
}

pub(crate) const MINUTE_MS: i64 = 60_000;
pub(crate) const HOUR_MS: i64 = 60 * MINUTE_MS;
pub(crate) const DAY_MS: i64 = 24 * HOUR_MS;

pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        quire_base::time::now_ms()
    }
}

#[derive(Debug, Default)]
pub struct FixedClock(AtomicI64);

impl FixedClock {
    pub fn new(ms: i64) -> Arc<Self> {
        Arc::new(Self(AtomicI64::new(ms)))
    }

    pub fn set(&self, ms: i64) {
        self.0.store(ms, Ordering::Release);
    }

    pub fn advance(&self, ms: i64) {
        self.0.fetch_add(ms, Ordering::AcqRel);
    }
}

impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Trust {
    #[default]
    Trusted,
    Untrusted,
}

impl Trust {
    #[expect(clippy::trivially_copy_pass_by_ref, reason = "the signature serde's skip_serializing_if calls")]
    pub const fn is_trusted(&self) -> bool {
        matches!(self, Self::Trusted)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    Write,
    Create,
    Rename,
    Delete,
    Propose,
    Accept,
    Reject,
    Revert,
    Read,
    Batch,
    Observe,
    Carry,
    Check,
    Retract,
    Session,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRef {
    pub uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<Anchor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<ContentHash>,
    #[serde(default, skip_serializing_if = "Trust::is_trusted")]
    pub trust: Trust,
    #[serde(rename = "for", default, skip_serializing_if = "Option::is_none")]
    pub supports: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    #[serde(flatten)]
    pub other: Other,
}

impl SourceRef {
    pub fn uri(uri: impl Into<String>) -> Self {
        Self { uri: uri.into(), anchor: None, version: None, trust: Trust::Trusted, supports: None, quote: None, other: Other::new() }
    }

    pub fn note(path: &NotePath) -> Self {
        Self::uri(format!("quire://note/{}", quire_base::enc::percent_encode(path.as_str(), b"/")))
    }

    pub fn note_path(&self) -> Option<NotePath> {
        self.uri.trim().strip_prefix("quire://note/").map(|p| NotePath::new(crate::store::percent_decode(p)))
    }

    #[must_use]
    pub fn seen_reading(mut self) -> Self {
        self.other.insert("read".into(), true.into());
        self
    }

    pub fn was_read(&self) -> bool {
        self.other.get("read").and_then(serde_json::Value::as_bool) == Some(true)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    pub format: u32,
    pub hash: ContentHash,
    pub actor: Actor,
    pub op: Op,
    pub at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<ProposalId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_from: Option<Actor>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SourceRef>,
    #[serde(default)]
    pub trust: Trust,
    #[serde(flatten)]
    pub other: Other,
}

pub const PROVENANCE_FORMAT: u32 = 1;

impl Provenance {
    pub fn new(actor: Actor, op: Op, text: &str, at_ms: i64) -> Self {
        Self {
            format: PROVENANCE_FORMAT,
            hash: ContentHash::of(text),
            trust: if actor.kind == ActorKind::Import { Trust::Untrusted } else { Trust::Trusted },
            actor,
            op,
            at_ms,
            run: None,
            proposal: None,
            accepted_from: None,
            sources: Vec::new(),
            other: Other::new(),
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }

    pub fn from_json(v: &serde_json::Value) -> Option<Self> {
        let p: Self = serde_json::from_value(v.clone()).ok()?;
        (p.format <= PROVENANCE_FORMAT).then_some(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provenance_round_trips_and_keeps_unknown_fields() {
        let json = serde_json::json!({
            "format": 1, "hash": ContentHash::of("x"), "op": "write", "at_ms": 5,
            "actor": {"kind": "agent", "id": "mcp:claude-code", "label": "Claude Code", "via": "mcp-stdio", "device": "d_1", "future": 1},
            "accepted_from": null, "trust": "trusted", "newer_field": [1, 2]
        });
        let p = Provenance::from_json(&json).unwrap();
        assert_eq!(p.actor.via, Via::McpStdio);
        let back = p.to_json();
        assert_eq!(back["newer_field"], serde_json::json!([1, 2]));
        assert_eq!(back["actor"]["future"], 1);
        let mut newer = json;
        newer["format"] = 2.into();
        assert!(Provenance::from_json(&newer).is_none());
        assert_eq!(Provenance::new(Actor::import("url", "d"), Op::Create, "t", 1).trust, Trust::Untrusted);
    }

    #[test]
    fn device_ids_are_random() {
        let (a, b) = (DeviceInfo::generate("A"), DeviceInfo::generate("B"));
        assert!(a.id.starts_with("d_") && a.id.len() == 14);
        assert_ne!(a.id, b.id);
    }
}
