// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::crypto::WrappedKey;
use crate::keyring::{DeviceRecord, EpochRecord};
use crate::protocol::{
    BATCH_FEATURE, BatchResponse, DeviceId, HARDENED_PROTOCOL, LanePos, MIN_PROTOCOL, PROTOCOL, PROTOCOL_HEADER, PushOutcome, Revision,
    Sealing, ServerInfo, SpaceId, WireOutcome,
};
use crate::transport::{BATCH_BYTES, BATCH_REVISIONS, BatchOutcome, BatchReply, Transport, TransportError, request_len};

#[derive(Clone)]
pub struct HttpTransport {
    base: String,
    space: SpaceId,
    token: String,
    agent: ureq::Agent,
    protocol: u32,
    min: Arc<AtomicU32>,
    removed: Arc<Mutex<BTreeMap<DeviceId, LanePos>>>,
    batches: Arc<AtomicU8>,
    batch_cap: Arc<AtomicUsize>,
    refused_cap: Arc<AtomicUsize>,
    cut_in_pass: Arc<AtomicBool>,
}

const MIN_PROTOCOL_NOT_READ: u32 = 0;
const PROTOCOL_BEFORE_MIN_PROTOCOL: u32 = 1;
const PROTOCOL_OF_A_0_8_SERVER: u32 = 1;
const FIRST_PROTOCOL_SHARING_SETTINGS: u32 = 2;
const FIRST_PROTOCOL_OF_0_9: u32 = 2;

const BATCH_UNKNOWN: u8 = 0;
const BATCH_ON: u8 = 1;
const BATCH_OFF: u8 = 2;

fn is_connection_cut(e: &ureq::Error) -> bool {
    use std::io::ErrorKind;
    match e {
        ureq::Error::Io(io) => {
            matches!(
                io.kind(),
                ErrorKind::ConnectionReset | ErrorKind::BrokenPipe | ErrorKind::ConnectionAborted | ErrorKind::UnexpectedEof
            )
        }
        _ => false,
    }
}

enum Sent {
    Done(BatchResponse),
    TooLarge,
    Cut,
    NoRoute,
}

impl std::fmt::Debug for HttpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpTransport")
            .field("base", &self.base)
            .field("space", &self.space)
            .field("protocol", &self.protocol)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DeviceRow {
    pub device: String,
    #[serde(default)]
    pub enrolled: bool,
    #[serde(default)]
    pub removed: bool,
    #[serde(default)]
    pub last_seq: u64,
    #[serde(default)]
    pub record: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Enrolled {
    token: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Negotiated {
    Version(u32),
    TooOld { min: u32 },
}

impl Negotiated {
    pub fn notice(self) -> Option<String> {
        match self {
            Self::Version(v) if v < FIRST_PROTOCOL_SHARING_SETTINGS => {
                Some("This sync server is older; some features (sharing vault settings across devices) are off until it's updated.".into())
            }
            Self::Version(_) => None,
            Self::TooOld { min } => Some(format!("This sync server needs a newer Quire (protocol {min}); update Quire on this device.")),
        }
    }
}

#[derive(Deserialize)]
struct Changes {
    revisions: Vec<Revision>,
    #[serde(default)]
    latest: u64,
}

const MAX_REPLY: u64 = 96 * 1024 * 1024;
const MAX_INFO_REPLY: u64 = 64 * 1024;

#[derive(Deserialize)]
struct Latest {
    latest: u64,
}

#[derive(Serialize)]
struct CreateSpace<'a> {
    space: &'a SpaceId,
    wrapped_key: &'a WrappedKey,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SpaceInfo {
    pub space: SpaceId,
    pub created: i64,
    pub revisions: u64,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: String,
}

const PAGE: u32 = 1000;
const REQUEST_TIMEOUT: Duration = Duration::from_mins(1);
const NEGOTIATE_TIMEOUT: Duration = Duration::from_secs(20);
const LONG_POLL_GRACE_SECS: u64 = 15;
const REDIRECTS_FOLLOWED: u32 = 10;

fn agent(timeout: Duration) -> ureq::Agent {
    quire_base::net::agent("", quire_base::net::Timeouts::total(timeout), quire_base::net::Redirects::Follow(REDIRECTS_FOLLOWED))
}

fn names_no_vault(reply: &str) -> bool {
    !reply.contains("vault")
}

impl HttpTransport {
    pub fn new(base: &str, space: SpaceId, token: &str) -> Self {
        Self {
            base: base.trim_end_matches('/').to_string(),
            space,
            token: token.to_string(),
            agent: agent(REQUEST_TIMEOUT),
            protocol: PROTOCOL,
            min: Arc::new(AtomicU32::new(MIN_PROTOCOL_NOT_READ)),
            removed: Arc::new(Mutex::new(BTreeMap::new())),
            batches: Arc::new(AtomicU8::new(BATCH_UNKNOWN)),
            batch_cap: Arc::new(AtomicUsize::new(BATCH_BYTES)),
            refused_cap: Arc::new(AtomicUsize::new(BATCH_BYTES)),
            cut_in_pass: Arc::new(AtomicBool::new(false)),
        }
    }

    #[must_use]
    pub fn without_batches(self) -> Self {
        self.batches.store(BATCH_OFF, Ordering::Relaxed);
        self
    }

    pub fn sends_batches(&self) -> bool {
        match self.batches.load(Ordering::Relaxed) {
            BATCH_ON => true,
            BATCH_OFF => false,
            _ => {
                let Ok(info) = self.info() else { return false };
                let on = info.features.iter().any(|f| f == BATCH_FEATURE);
                self.batches.store(if on { BATCH_ON } else { BATCH_OFF }, Ordering::Relaxed);
                on
            }
        }
    }

    pub fn batch_cap(&self) -> usize {
        self.batch_cap.load(Ordering::Relaxed)
    }

    fn next_batch(&self, revs: &[Revision]) -> (usize, usize) {
        let cap = self.batch_cap();
        let (mut count, mut bytes) = (0, 0);
        for r in revs.iter().take(BATCH_REVISIONS) {
            let size = request_len(r);
            if count > 0 && bytes + size > cap {
                break;
            }
            bytes += size;
            count += 1;
        }
        (count, bytes)
    }

    fn halve_cap_for_the_session(&self, refused_bytes: usize) {
        let half = (refused_bytes / 2).max(1);
        self.batch_cap.store(half, Ordering::Relaxed);
        self.refused_cap.fetch_min(half, Ordering::Relaxed);
    }

    fn halve_cap_for_this_pass(&self, cut_bytes: usize) {
        self.batch_cap.store((cut_bytes / 2).max(1), Ordering::Relaxed);
        self.cut_in_pass.store(true, Ordering::Relaxed);
    }

    fn info(&self) -> Result<ServerInfo, TransportError> {
        let mut res = self.agent.get(format!("{}/v1/info", self.base)).call().map_err(|e| TransportError::Offline(e.to_string()))?;
        let status = res.status().as_u16();
        let body =
            res.body_mut().with_config().limit(MAX_INFO_REPLY).read_to_string().map_err(|e| TransportError::Offline(e.to_string()))?;
        if status != 200 {
            return Err(Self::fail(status, &body));
        }
        serde_json::from_str(&body).map_err(|e| TransportError::Refused(format!("unexpected reply: {e}")))
    }

    fn post_batch(&self, revs: &[Revision]) -> Result<Sent, TransportError> {
        #[derive(Serialize)]
        struct BorrowedBatchRequest<'a> {
            revisions: &'a [Revision],
        }
        let body = serde_json::to_string(&BorrowedBatchRequest { revisions: revs }).map_err(|e| TransportError::Refused(e.to_string()))?;
        let res = self
            .agent
            .post(self.url("/revisions/batch"))
            .header("Authorization", &self.auth())
            .header(PROTOCOL_HEADER, &self.protocol.to_string())
            .header("Content-Type", "application/json")
            .send(body.as_str());
        let mut res = match res {
            Ok(r) => r,
            Err(e) if is_connection_cut(&e) => return Ok(Sent::Cut),
            Err(e) => return Err(TransportError::Offline(e.to_string())),
        };
        let status = res.status().as_u16();
        let text = res.body_mut().with_config().limit(MAX_REPLY).read_to_string().map_err(|e| TransportError::Offline(e.to_string()))?;
        match status {
            200 => serde_json::from_str(&text).map(Sent::Done).map_err(|e| TransportError::Refused(format!("unexpected reply: {e}"))),
            413 => Ok(Sent::TooLarge),
            404 | 405 if names_no_vault(&text) => Ok(Sent::NoRoute),
            _ => Err(Self::fail(status, &text)),
        }
    }

    pub fn enroll(base: &str, space: &SpaceId, server_token: &str, device: &DeviceId) -> Result<String, TransportError> {
        let t = Self::new(base, space.clone(), server_token);
        let body = serde_json::json!({ "device": device }).to_string();
        let (status, text) = t.send("POST", &t.url("/devices"), Some(&body))?;
        match status {
            200 => serde_json::from_str::<Enrolled>(&text)
                .map(|e| e.token)
                .map_err(|e| TransportError::Refused(format!("unexpected reply: {e}"))),
            404 | 405 if names_no_vault(&text) => Err(TransportError::Refused("Update your sync server first.".into())),
            _ => Err(Self::fail(status, &text)),
        }
    }

    fn send(&self, method: &str, url: &str, body: Option<&str>) -> Result<(u16, String), TransportError> {
        let auth = self.auth();
        let proto = self.protocol.to_string();
        let res = match (method, body) {
            ("PUT", Some(b)) => self
                .agent
                .put(url)
                .header("Authorization", &auth)
                .header(PROTOCOL_HEADER, &proto)
                .header("Content-Type", "application/json")
                .send(b),
            ("POST", Some(b)) => self
                .agent
                .post(url)
                .header("Authorization", &auth)
                .header(PROTOCOL_HEADER, &proto)
                .header("Content-Type", "application/json")
                .send(b),
            ("DELETE", _) => self.agent.delete(url).header("Authorization", &auth).header(PROTOCOL_HEADER, &proto).call(),
            _ => self.agent.get(url).header("Authorization", &auth).header(PROTOCOL_HEADER, &proto).call(),
        };
        let mut res = res.map_err(|e| TransportError::Offline(e.to_string()))?;
        let status = res.status().as_u16();
        let text = res.body_mut().with_config().limit(MAX_REPLY).read_to_string().map_err(|e| TransportError::Offline(e.to_string()))?;
        Ok((status, text))
    }

    pub fn min_protocol(&self) -> Result<u32, TransportError> {
        let (status, text) = self.send("GET", &self.url("/min_protocol"), None)?;
        let min = match status {
            200 => serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| v.get("min")?.as_u64())
                .map_or(PROTOCOL_BEFORE_MIN_PROTOCOL, |m| u32::try_from(m).unwrap_or(PROTOCOL_BEFORE_MIN_PROTOCOL)),
            404 | 405 if names_no_vault(&text) => PROTOCOL_BEFORE_MIN_PROTOCOL,
            _ => return Err(Self::fail(status, &text)),
        };
        let was_lowered = min < self.min.load(Ordering::Relaxed);
        if was_lowered {
            return Err(TransportError::Refused(crate::folder::LOWERED.into()));
        }
        self.min.store(min, Ordering::Relaxed);
        Ok(min)
    }

    pub fn key_records(&self) -> Result<Vec<EpochRecord>, TransportError> {
        let v: Vec<serde_json::Value> = self.get_json(&self.agent, &self.url("/keys"))?;
        Ok(v.into_iter().filter_map(|r| serde_json::from_value::<EpochRecord>(r).ok()).filter(|r| r.space == self.space).collect())
    }

    pub fn put_key_record(&self, r: &EpochRecord) -> Result<(), TransportError> {
        let body = serde_json::to_string(r).unwrap_or_default();
        let (status, text) = self.send("PUT", &self.url(&format!("/keys/{}", r.epoch)), Some(&body))?;
        match status {
            200 | 201 | 204 => Ok(()),
            409 => Err(TransportError::Refused("Another device changed the vault's key at the same moment; try again.".into())),
            _ => Err(Self::fail(status, &text)),
        }
    }

    pub fn device_rows(&self) -> Result<Vec<DeviceRow>, TransportError> {
        self.get_json(&self.agent, &self.url("/devices"))
    }

    pub fn put_device_record(&self, r: &DeviceRecord) -> Result<(), TransportError> {
        let body = serde_json::to_string(r).unwrap_or_default();
        let (status, text) = self.send("PUT", &self.url(&format!("/devices/{}/record", r.device)), Some(&body))?;
        if matches!(status, 200 | 204) { Ok(()) } else { Err(Self::fail(status, &text)) }
    }

    pub fn remove_device(&self, device: &DeviceId) -> Result<(), TransportError> {
        let (status, text) = self.send("DELETE", &self.url(&format!("/devices/{device}")), None)?;
        if matches!(status, 200 | 204) { Ok(()) } else { Err(Self::fail(status, &text)) }
    }

    pub fn set_removed(&self, removed: BTreeMap<DeviceId, LanePos>) {
        *self.removed.lock().unwrap_or_else(PoisonError::into_inner) = removed;
    }

    #[must_use]
    pub const fn with_protocol(mut self, v: u32) -> Self {
        self.protocol = v;
        self
    }

    pub fn negotiate(base: &str) -> Result<Negotiated, TransportError> {
        let a = agent(NEGOTIATE_TIMEOUT);
        let mut res =
            a.get(format!("{}/v1/info", base.trim_end_matches('/'))).call().map_err(|e| TransportError::Offline(e.to_string()))?;
        let status = res.status().as_u16();
        let body =
            res.body_mut().with_config().limit(MAX_INFO_REPLY).read_to_string().map_err(|e| TransportError::Offline(e.to_string()))?;
        if status == 404 {
            return Ok(Negotiated::Version(PROTOCOL_OF_A_0_8_SERVER));
        }
        if status != 200 {
            return Err(Self::fail(status, &body));
        }
        let info: ServerInfo = serde_json::from_str(&body).map_err(|e| TransportError::Refused(format!("unexpected reply: {e}")))?;
        if info.protocol.min > PROTOCOL {
            return Ok(Negotiated::TooOld { min: info.protocol.min });
        }
        Ok(Negotiated::Version(info.protocol.max.clamp(MIN_PROTOCOL, PROTOCOL)))
    }

    pub fn set_min_protocol(&self, min: u32) -> Result<(), TransportError> {
        let body = serde_json::json!({ "min": min }).to_string();
        let mut res = self
            .agent
            .put(self.url("/min_protocol"))
            .header("Authorization", &self.auth())
            .header(PROTOCOL_HEADER, &self.protocol.to_string())
            .header("Content-Type", "application/json")
            .send(body.as_str())
            .map_err(|e| TransportError::Offline(e.to_string()))?;
        let status = res.status().as_u16();
        let text = res.body_mut().read_to_string().unwrap_or_default();
        match status {
            200 | 204 => Ok(()),
            404 if names_no_vault(&text) => Err(TransportError::Refused("Update your sync server first.".into())),
            _ => Err(Self::fail(status, &text)),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}/v1/spaces/{}{path}", self.base, self.space)
    }

    fn auth(&self) -> String {
        format!("Bearer {}", self.token)
    }

    fn fail(status: u16, body: &str) -> TransportError {
        let msg = serde_json::from_str::<ErrorBody>(body).map_or_else(|_| format!("HTTP {status}"), |e| e.error);
        match status {
            401 => TransportError::Refused("the server token is wrong".into()),
            404 => TransportError::Refused("this vault isn't on the server".into()),
            426 => {
                let min = serde_json::from_str::<serde_json::Value>(body).ok().and_then(|v| v.get("min")?.as_u64()).unwrap_or(0);
                TransportError::Refused(if min >= u64::from(HARDENED_PROTOCOL) {
                    "This vault now needs Quire 0.13 or later on every device; update Quire.".into()
                } else if min >= u64::from(FIRST_PROTOCOL_OF_0_9) {
                    "This vault now needs Quire 0.9 or later on every device; update Quire.".into()
                } else {
                    format!("This server needs a newer Quire: {msg}")
                })
            }
            _ => TransportError::Refused(msg),
        }
    }

    fn get_json<T: for<'de> Deserialize<'de>>(&self, agent: &ureq::Agent, url: &str) -> Result<T, TransportError> {
        let mut res = agent
            .get(url)
            .header("Authorization", &self.auth())
            .header(PROTOCOL_HEADER, &self.protocol.to_string())
            .call()
            .map_err(|e| TransportError::Offline(e.to_string()))?;
        let status = res.status().as_u16();
        let body = res.body_mut().with_config().limit(MAX_REPLY).read_to_string().map_err(|e| TransportError::Offline(e.to_string()))?;
        if status != 200 {
            return Err(Self::fail(status, &body));
        }
        serde_json::from_str(&body).map_err(|e| TransportError::Refused(format!("unexpected reply: {e}")))
    }

    pub fn list_spaces(base: &str, token: &str) -> Result<Vec<SpaceInfo>, TransportError> {
        let t = Self::new(base, SpaceId(String::new()), token);
        t.get_json(&t.agent, &format!("{}/v1/spaces", t.base))
    }

    pub fn create_space(&self, key: &WrappedKey) -> Result<(), TransportError> {
        let body = serde_json::to_string(&CreateSpace { space: &self.space, wrapped_key: key }).unwrap_or_default();
        let mut res = self
            .agent
            .post(format!("{}/v1/spaces", self.base))
            .header("Authorization", &self.auth())
            .header(PROTOCOL_HEADER, &self.protocol.to_string())
            .header("Content-Type", "application/json")
            .send(body.as_str())
            .map_err(|e| TransportError::Offline(e.to_string()))?;
        let status = res.status().as_u16();
        if status == 201 {
            return Ok(());
        }
        let text = res.body_mut().read_to_string().unwrap_or_default();
        Err(Self::fail(status, &text))
    }

    pub fn wrapped_key(&self) -> Result<WrappedKey, TransportError> {
        self.get_json(&self.agent, &self.url("/key"))
    }

    pub fn wait(&self, after: u64, secs: u64) -> Result<u64, TransportError> {
        let long = agent(Duration::from_secs(secs + LONG_POLL_GRACE_SECS));
        let l: Latest = self.get_json(&long, &self.url(&format!("/wait?after={after}&timeout={secs}")))?;
        Ok(l.latest)
    }
}

impl Transport for HttpTransport {
    fn sealing(&self) -> Sealing {
        let mut min = self.min.load(Ordering::Relaxed);
        if min == MIN_PROTOCOL_NOT_READ {
            min = self.min_protocol().unwrap_or(PROTOCOL_BEFORE_MIN_PROTOCOL);
        }
        if min >= HARDENED_PROTOCOL { Sealing::Epoch } else { Sealing::Plain }
    }

    fn history(&self, file: &crate::protocol::FileId) -> Result<Vec<Revision>, TransportError> {
        let server_has_no_such_route = |why: &str| why.contains("isn't on the server") || why.contains("HTTP 404");
        match self.get_json::<Changes>(&self.agent, &self.url(&format!("/files/{file}"))) {
            Ok(c) => Ok(c.revisions),
            Err(TransportError::Refused(why)) if server_has_no_such_route(&why) => {
                Err(TransportError::Refused("this sync server is too old to show history; update it".into()))
            }
            Err(e) => Err(e),
        }
    }

    fn pull(&self, after: u64) -> Result<Vec<Revision>, TransportError> {
        let mut out = Vec::new();
        let mut cursor = after;
        loop {
            let page: Changes = self.get_json(&self.agent, &self.url(&format!("/changes?after={cursor}&limit={PAGE}")))?;
            let page_is_empty = page.revisions.is_empty();
            if let Some(last) = page.revisions.last() {
                cursor = last.seq;
            }
            let removed = self.removed.lock().unwrap_or_else(PoisonError::into_inner).clone();
            out.extend(page.revisions.into_iter().filter(|r| removed.get(&r.device).is_none_or(|p| r.seq <= p.n)));
            if page_is_empty || cursor >= page.latest {
                return Ok(out);
            }
        }
    }

    fn push_batch(&self, revs: &[Revision]) -> BatchReply {
        if !self.sends_batches() {
            return BatchReply::one_by_one(self, revs);
        }
        let mut out = BatchReply::default();
        let mut at = 0;
        while at < revs.len() {
            if self.batches.load(Ordering::Relaxed) == BATCH_OFF {
                let rest = BatchReply::one_by_one(self, &revs[at..]);
                out.outcomes.extend(rest.outcomes);
                out.error = rest.error;
                return out;
            }
            let (count, bytes) = self.next_batch(&revs[at..]);
            let end = at + count;
            match self.post_batch(&revs[at..end]) {
                Ok(Sent::Done(reply)) => {
                    let handled = reply.outcomes.len().min(count);
                    out.outcomes.extend(reply.outcomes.into_iter().take(handled).map(|o| match o {
                        WireOutcome::Accepted { seq } => BatchOutcome::Accepted { seq },
                        WireOutcome::Conflict {} => BatchOutcome::Conflict,
                        WireOutcome::LostParent {} => BatchOutcome::LostParent,
                    }));
                    if handled < count {
                        out.error = Some(TransportError::Refused("the server answered fewer revisions than it was sent".into()));
                        return out;
                    }
                    at = end;
                }
                Ok(Sent::TooLarge) if count > 1 => self.halve_cap_for_the_session(bytes),
                Ok(Sent::Cut) if count > 1 => self.halve_cap_for_this_pass(bytes),
                Ok(Sent::Cut) => {
                    self.cut_in_pass.store(true, Ordering::Relaxed);
                    out.error = Some(TransportError::Offline("the connection was cut while sending".into()));
                    return out;
                }
                Ok(Sent::TooLarge | Sent::NoRoute) => self.batches.store(BATCH_OFF, Ordering::Relaxed),
                Err(e) => {
                    out.error = Some(e);
                    return out;
                }
            }
        }
        out
    }

    fn own_seqs_skippable(&self) -> bool {
        true
    }

    fn begin_pass(&self) {
        if !self.cut_in_pass.swap(false, Ordering::Relaxed) {
            self.batch_cap.store(self.refused_cap.load(Ordering::Relaxed), Ordering::Relaxed);
        }
    }

    fn push(&self, rev: &Revision) -> Result<PushOutcome, TransportError> {
        let body = serde_json::to_string(rev).unwrap_or_default();
        let mut res = self
            .agent
            .post(self.url("/revisions"))
            .header("Authorization", &self.auth())
            .header(PROTOCOL_HEADER, &self.protocol.to_string())
            .header("Content-Type", "application/json")
            .send(body.as_str())
            .map_err(|e| TransportError::Offline(e.to_string()))?;
        let status = res.status().as_u16();
        let text = res.body_mut().with_config().limit(MAX_REPLY).read_to_string().map_err(|e| TransportError::Offline(e.to_string()))?;
        match status {
            200 | 409 => serde_json::from_str(&text).map_err(|e| TransportError::Refused(format!("unexpected reply: {e}"))),
            _ => Err(Self::fail(status, &text)),
        }
    }
}
