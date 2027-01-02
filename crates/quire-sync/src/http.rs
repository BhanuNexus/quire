// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::crypto::WrappedKey;
use crate::keyring::{DeviceRecord, EpochRecord};
use crate::protocol::{
    API_ROOT, BatchResponse, DeviceId, LanePos, PROTOCOL, PROTOCOL_HEADER, ProtocolRange, PushOutcome, Revision, ServerInfo, SpaceId,
    WireOutcome,
};
use crate::transport::{BATCH_BYTES, BATCH_REVISIONS, BatchOutcome, BatchReply, Transport, TransportError, request_len};

#[derive(Clone)]
pub struct HttpTransport {
    base: String,
    space: SpaceId,
    token: String,
    agent: ureq::Agent,
    removed: Arc<Mutex<BTreeMap<DeviceId, LanePos>>>,
    batch_cap: Arc<AtomicUsize>,
    refused_cap: Arc<AtomicUsize>,
    cut_in_pass: Arc<AtomicBool>,
}

const UPDATE_QUIRE: &str = "This sync server needs a newer Quire; update Quire on this device.";
const NOT_A_SYNC_SERVER: &str =
    "There is no Quire Sync server this Quire can use at that address. Check the address, and update both Quire and the sync server.";
const UPDATE_THE_SERVER: &str = "This sync server is too old for this Quire; update the sync server first.";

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
}

impl std::fmt::Debug for HttpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpTransport").field("base", &self.base).field("space", &self.space).finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DeviceRow {
    pub device: String,
    pub enrolled: bool,
    pub removed: bool,
    pub last_seq: u64,
    pub record: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Enrolled {
    token: String,
}

#[derive(Deserialize)]
struct Changes {
    revisions: Vec<Revision>,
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

#[derive(Deserialize)]
struct ProtocolRefused {
    protocol: ProtocolRange,
}

fn speaks_our_protocol(server: ProtocolRange) -> Result<(), TransportError> {
    let refused = |why: &str| Err(TransportError::Refused(why.into()));
    if server.min > PROTOCOL {
        return refused(UPDATE_QUIRE);
    }
    if server.max < PROTOCOL {
        return refused(UPDATE_THE_SERVER);
    }
    Ok(())
}

const PAGE: u32 = 1000;
const REQUEST_TIMEOUT: Duration = Duration::from_mins(1);
const NEGOTIATE_TIMEOUT: Duration = Duration::from_secs(20);
const LONG_POLL_GRACE_SECS: u64 = 15;
const REDIRECTS_FOLLOWED: u32 = 10;

fn agent(timeout: Duration) -> ureq::Agent {
    quire_base::net::agent("", quire_base::net::Timeouts::total(timeout), quire_base::net::Redirects::Follow(REDIRECTS_FOLLOWED))
}

impl HttpTransport {
    pub fn new(base: &str, space: SpaceId, token: &str) -> Self {
        Self {
            base: base.trim_end_matches('/').to_string(),
            space,
            token: token.to_string(),
            agent: agent(REQUEST_TIMEOUT),
            removed: Arc::new(Mutex::new(BTreeMap::new())),
            batch_cap: Arc::new(AtomicUsize::new(BATCH_BYTES)),
            refused_cap: Arc::new(AtomicUsize::new(BATCH_BYTES)),
            cut_in_pass: Arc::new(AtomicBool::new(false)),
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
            .header(PROTOCOL_HEADER, &PROTOCOL.to_string())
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
            _ => Err(Self::fail(status, &text)),
        }
    }

    fn send(&self, method: &str, url: &str, body: Option<&str>) -> Result<(u16, String), TransportError> {
        let auth = self.auth();
        let proto = PROTOCOL.to_string();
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

    pub fn check_protocol(base: &str) -> Result<(), TransportError> {
        let mut res = agent(NEGOTIATE_TIMEOUT)
            .get(format!("{}{API_ROOT}/info", base.trim_end_matches('/')))
            .call()
            .map_err(|e| TransportError::Offline(e.to_string()))?;
        let status = res.status().as_u16();
        let body =
            res.body_mut().with_config().limit(MAX_INFO_REPLY).read_to_string().map_err(|e| TransportError::Offline(e.to_string()))?;
        match status {
            200 => {
                let info: ServerInfo =
                    serde_json::from_str(&body).map_err(|e| TransportError::Refused(format!("unexpected reply: {e}")))?;
                speaks_our_protocol(info.protocol)
            }
            404 => Err(TransportError::Refused(NOT_A_SYNC_SERVER.into())),
            _ => Err(Self::fail(status, &body)),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{API_ROOT}/spaces/{}{path}", self.base, self.space)
    }

    fn auth(&self) -> String {
        format!("Bearer {}", self.token)
    }

    fn fail(status: u16, body: &str) -> TransportError {
        let said = serde_json::from_str::<ErrorBody>(body).ok().map(|e| e.error);
        match status {
            401 => TransportError::Refused("the server token is wrong".into()),
            404 if said.is_none() => TransportError::Refused(NOT_A_SYNC_SERVER.into()),
            404 => TransportError::Refused("this vault isn't on the server".into()),
            426 => serde_json::from_str::<ProtocolRefused>(body)
                .ok()
                .and_then(|r| speaks_our_protocol(r.protocol).err())
                .unwrap_or_else(|| TransportError::Refused(UPDATE_QUIRE.into())),
            _ => TransportError::Refused(said.unwrap_or_else(|| format!("HTTP {status}"))),
        }
    }

    fn get_json<T: for<'de> Deserialize<'de>>(&self, agent: &ureq::Agent, url: &str) -> Result<T, TransportError> {
        let mut res = agent
            .get(url)
            .header("Authorization", &self.auth())
            .header(PROTOCOL_HEADER, &PROTOCOL.to_string())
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
        t.get_json(&t.agent, &format!("{}{API_ROOT}/spaces", t.base))
    }

    pub fn create_space(&self, key: &WrappedKey) -> Result<(), TransportError> {
        let body = serde_json::to_string(&CreateSpace { space: &self.space, wrapped_key: key }).unwrap_or_default();
        let (status, text) = self.send("POST", &format!("{}{API_ROOT}/spaces", self.base), Some(&body))?;
        if status == 201 { Ok(()) } else { Err(Self::fail(status, &text)) }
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
    fn history(&self, file: &crate::protocol::FileId) -> Result<Vec<Revision>, TransportError> {
        self.get_json::<Changes>(&self.agent, &self.url(&format!("/files/{file}"))).map(|c| c.revisions)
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
        let mut out = BatchReply::default();
        let mut at = 0;
        while at < revs.len() {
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
                Ok(Sent::TooLarge) => {
                    let alone = BatchReply::one_by_one(self, &revs[at..end]);
                    out.outcomes.extend(alone.outcomes);
                    if alone.error.is_some() {
                        out.error = alone.error;
                        return out;
                    }
                    at = end;
                }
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
        let (status, text) = self.send("POST", &self.url("/revisions"), Some(&body))?;
        match status {
            200 | 409 => serde_json::from_str(&text).map_err(|e| TransportError::Refused(format!("unexpected reply: {e}"))),
            _ => Err(Self::fail(status, &text)),
        }
    }
}
