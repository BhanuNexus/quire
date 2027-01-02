// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const CONSENT_FORMAT: u32 = 1;
pub const CONSENT_TTL_MS: i64 = 10 * 60 * 1000;
pub const MAX_PENDING: usize = 10;
const KEPT_AFTER_EXPIRY_MS: i64 = 24 * 60 * 60 * 1000;
const MAX_CLIENT_NAME_CHARS: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Pending,
    Approved,
    Denied,
    Used,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub format: u32,
    pub id: String,
    pub created: i64,
    pub expires: i64,
    pub client_id: String,
    pub client_name: String,
    pub client_host: String,
    pub redirect_uri: String,
    pub scopes: Vec<String>,
    pub state: State,
    #[serde(default)]
    pub decided_at: Option<i64>,
    #[serde(default)]
    pub resource: String,
    #[serde(flatten)]
    pub other: serde_json::Map<String, serde_json::Value>,
}

impl Request {
    pub fn scopes(&self) -> crate::tokens::Scopes {
        crate::tokens::Scopes::parse(&self.scopes.join(",")).unwrap_or_default()
    }

    pub fn verify_code(&self) -> &str {
        self.other.get("verify_code").and_then(serde_json::Value::as_str).unwrap_or_default()
    }
}

pub fn verify_code() -> Result<String, quire_base::rand::NoRandomness> {
    const HARD_TO_CONFUSE: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
    let b: [u8; 8] = quire_base::rand::bytes()?;
    let c: String = b.iter().map(|x| char::from(HARD_TO_CONFUSE[usize::from(*x) % HARD_TO_CONFUSE.len()])).collect();
    Ok(format!("{}-{}", &c[..4], &c[4..]))
}

#[derive(Debug, Clone)]
pub struct ConsentStore {
    dir: PathBuf,
}

fn random_id() -> Result<String, quire_base::rand::NoRandomness> {
    use base64::Engine as _;
    let b: [u8; 12] = quire_base::rand::bytes()?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b).replace(['-', '_'], "x"))
}

impl ConsentStore {
    pub fn in_dir(dir: &Path) -> Self {
        Self { dir: dir.to_path_buf() }
    }

    pub fn default_store() -> Option<Self> {
        Some(Self::in_dir(&quire_app::settings::config_dir()?.join("mcp").join("consent")))
    }

    fn file(&self, id: &str) -> Option<PathBuf> {
        id.chars().all(|c| c.is_ascii_alphanumeric()).then(|| self.dir.join(format!("{id}.json")))
    }

    fn save(&self, r: &Request) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let path = self.file(&r.id).ok_or("bad id")?;
        quire_app::atomic::write(&path, &serde_json::to_vec_pretty(r).map_err(|e| e.to_string())?, true).map_err(|e| e.to_string())
    }

    pub fn create(
        &self,
        client_id: &str,
        client_name: &str,
        client_host: &str,
        redirect_uri: &str,
        scopes: &[&str],
        resource: &str,
        now: i64,
    ) -> Result<String, String> {
        if self.pending(now).len() >= MAX_PENDING {
            return Err("too many connection requests are waiting; deny some in Quire first".into());
        }
        let id = random_id().map_err(|e| e.to_string())?;
        let r = Request {
            format: CONSENT_FORMAT,
            id: id.clone(),
            created: now,
            expires: now + CONSENT_TTL_MS,
            client_id: client_id.into(),
            client_name: client_name.chars().take(MAX_CLIENT_NAME_CHARS).collect(),
            client_host: client_host.into(),
            redirect_uri: redirect_uri.into(),
            scopes: scopes.iter().map(|s| (*s).to_string()).collect(),
            state: State::Pending,
            decided_at: None,
            resource: resource.into(),
            other: serde_json::Map::new(),
        };
        self.save(&r)?;
        self.prune(now);
        Ok(id)
    }

    pub fn get(&self, id: &str) -> Option<Request> {
        let b = std::fs::read(self.file(id)?).ok()?;
        let r: Request = serde_json::from_slice(&b).ok()?;
        (r.format <= CONSENT_FORMAT).then_some(r)
    }

    pub fn pending(&self, now: i64) -> Vec<Request> {
        let Ok(dir) = std::fs::read_dir(&self.dir) else { return Vec::new() };
        let mut v: Vec<Request> = dir
            .flatten()
            .filter_map(|e| e.path().file_stem().and_then(|s| s.to_str()).and_then(|id| self.get(id)))
            .filter(|r| r.state == State::Pending && r.expires > now)
            .collect();
        v.sort_by_key(|r| r.created);
        v
    }

    pub fn decide(&self, id: &str, approve: bool, now: i64) -> Result<Request, String> {
        let mut r = self.get(id).ok_or_else(|| format!("no request {id}"))?;
        if r.expires <= now {
            return Err(format!("request {id} expired; ask the app to connect again"));
        }
        if r.state != State::Pending {
            return Err(format!("request {id} was already decided"));
        }
        r.state = if approve { State::Approved } else { State::Denied };
        r.decided_at = Some(now);
        self.save(&r)?;
        Ok(r)
    }

    pub fn annotate(&self, id: &str, pairs: &[(&str, &str)]) -> Result<(), String> {
        let mut r = self.get(id).ok_or_else(|| format!("no request {id}"))?;
        for (k, v) in pairs {
            r.other.insert((*k).to_string(), (*v).into());
        }
        self.save(&r)
    }

    pub fn mark_used(&self, id: &str) -> bool {
        let Some(mut r) = self.get(id) else { return false };
        if r.state != State::Approved {
            return false;
        }
        let Some(marker) = self.file(id).map(|f| f.with_extension("used")) else { return false };
        if std::fs::OpenOptions::new().write(true).create_new(true).open(&marker).is_err() {
            return false;
        }
        r.state = State::Used;
        self.save(&r).is_ok()
    }

    pub fn prune(&self, now: i64) {
        let Ok(dir) = std::fs::read_dir(&self.dir) else { return };
        for e in dir.flatten() {
            let stale = e
                .path()
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|id| self.get(id))
                .is_none_or(|r| r.expires + KEPT_AFTER_EXPIRY_MS < now);
            if stale && e.path().extension().is_some_and(|x| x == "json" || x == "used") {
                #[expect(clippy::let_underscore_must_use, reason = "an expired request, pruned again next time")]
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_decided_once() {
        let dir = tempfile::tempdir().unwrap();
        let st = ConsentStore::in_dir(dir.path());
        let id = st.create("https://a.example/c.json", "App", "a.example", "http://127.0.0.1:5/cb", &["notes:read"], "r", 0).unwrap();
        assert_eq!(st.pending(1).len(), 1);
        assert!(st.decide("nope", true, 1).is_err());
        assert!(st.decide("../../etc", true, 1).is_err());
        assert!(!st.mark_used(&id), "not approved yet");
        assert_eq!(st.decide(&id, true, 1).unwrap().state, State::Approved);
        assert!(st.decide(&id, false, 2).is_err(), "decided once");
        assert_eq!(st.pending(2), []);
        assert!(st.mark_used(&id));
        assert!(!st.mark_used(&id), "one code per approval");
        let late = st.create("c", "n", "h", "r", &["notes:read"], "r", 0).unwrap();
        assert!(st.decide(&late, true, CONSENT_TTL_MS).is_err(), "expired");
        let waiting_besides_late = 1..MAX_PENDING;
        for _ in waiting_besides_late {
            st.create("c", "n", "h", "r", &["notes:read"], "r", 5).unwrap();
        }
        assert!(st.create("c", "n", "h", "r", &["notes:read"], "r", 5).is_err(), "no flood");
    }

    #[test]
    #[expect(clippy::needless_collect, reason = "every thread starts before any is joined")]
    fn one_code_per_approval_under_a_race() {
        let dir = tempfile::tempdir().unwrap();
        let st = ConsentStore::in_dir(dir.path());
        for round in 0..5 {
            let id = st.create("c", "n", "h", "r", &["notes:read"], "r", 0).unwrap();
            st.decide(&id, true, 1).unwrap();
            let wins: usize = std::thread::scope(|s| {
                let handles: Vec<_> = (0..8).map(|_| s.spawn(|| st.mark_used(&id))).collect();
                handles.into_iter().map(|h| usize::from(h.join().unwrap())).sum()
            });
            assert_eq!(wins, 1, "round {round}");
            assert_eq!(st.get(&id).unwrap().state, State::Used);
        }
    }

    #[test]
    fn no_code_and_no_request_without_random_numbers() {
        let dir = tempfile::tempdir().unwrap();
        let st = ConsentStore::in_dir(dir.path());
        assert!(quire_base::rand::failing(verify_code).is_err());
        assert!(quire_base::rand::failing(|| st.create("c", "n", "h", "r", &["notes:read"], "r", 0)).is_err());
        assert_eq!(st.pending(0), []);
    }

    #[test]
    fn verification_codes_are_two_groups_of_capitals_and_digits() {
        let code = verify_code().unwrap();
        assert_eq!((code.len(), code.find('-')), (9, Some(4)));
        assert!(code.chars().all(|c| c == '-' || c.is_ascii_uppercase() || c.is_ascii_digit()));
    }
}
