// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fmt::Write as _;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const STATE_TTL_MS: i64 = 10 * 60 * 1000;
const AAD: &[u8] = b"quire-mcp/mrtr/v1";
const NONCE_BYTES: usize = 24;
const TAG_BYTES: usize = 16;
const MAX_DIFF_LINES_SHOWN: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatePayload {
    pub principal: String,
    pub exp: i64,
    pub method: String,
    pub args_digest: String,
    pub base_version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateError {
    Unreadable,
    WrongPrincipal,
    Expired,
    WrongRequest,
    Changed,
}

pub struct Sealer {
    key: [u8; 32],
}

impl std::fmt::Debug for Sealer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sealer")
    }
}

pub fn args_digest(tool: &str, args: &Value) -> String {
    fn canonical(v: &Value) -> Value {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                Value::Object(keys.into_iter().map(|k| (k.clone(), canonical(&m[k]))).collect())
            }
            Value::Array(a) => Value::Array(a.iter().map(canonical).collect()),
            other => other.clone(),
        }
    }
    let c = canonical(&json!({ "tool": tool, "arguments": args }));
    quire_base::enc::sha256_hex(c.to_string().as_bytes())
}

impl Sealer {
    pub fn ephemeral() -> Self {
        let mut key = [0u8; 32];
        if quire_base::rand::fill(&mut key).is_err() {
            let unique_to_this_run = format!("{:?}{:p}", std::time::SystemTime::now(), &key);
            key.copy_from_slice(&Sha256::digest(unique_to_this_run.as_bytes()));
        }
        Self { key }
    }

    pub fn load_or_create(path: &Path) -> Self {
        if let Ok(bytes) = std::fs::read(path)
            && let Ok(key) = <[u8; 32]>::try_from(bytes.as_slice())
        {
            return Self { key };
        }
        let s = Self::ephemeral();
        if let Some(dir) = path.parent() {
            #[expect(clippy::let_underscore_must_use, reason = "without the folder, writing the key fails too, and that is allowed")]
            let _ = std::fs::create_dir_all(dir);
        }
        #[expect(
            clippy::let_underscore_must_use,
            reason = "states sealed with a key that was not kept don't open after a restart, and the client asks again"
        )]
        let _ = quire_app::atomic::write(path, &s.key, true);
        s
    }

    pub fn seal(&self, p: &StatePayload) -> Result<String, quire_base::rand::NoRandomness> {
        let nonce: [u8; NONCE_BYTES] = quire_base::rand::bytes()?;
        let plain = serde_json::to_vec(p).unwrap_or_default();
        let cipher = XChaCha20Poly1305::new((&self.key).into());
        let ct = cipher.encrypt(&XNonce::from(nonce), Payload { msg: &plain, aad: AAD }).unwrap_or_default();
        let mut out = nonce.to_vec();
        out.extend_from_slice(&ct);
        Ok(URL_SAFE_NO_PAD.encode(out))
    }

    #[expect(clippy::map_err_ignore, reason = "every way a state fails to open is `Unreadable`: the client learns nothing more")]
    pub fn open(&self, state: &str, principal: &str, method: &str, digest: &str, now_ms: i64) -> Result<StatePayload, StateError> {
        let bytes = URL_SAFE_NO_PAD.decode(state.trim()).map_err(|_| StateError::Unreadable)?;
        if bytes.len() < NONCE_BYTES + TAG_BYTES {
            return Err(StateError::Unreadable);
        }
        let (nonce, ct) = bytes.split_at(NONCE_BYTES);
        let nonce = XNonce::try_from(nonce).map_err(|_| StateError::Unreadable)?;
        let cipher = XChaCha20Poly1305::new((&self.key).into());
        let plain = cipher.decrypt(&nonce, Payload { msg: ct, aad: AAD }).map_err(|_| StateError::Unreadable)?;
        let p: StatePayload = serde_json::from_slice(&plain).map_err(|_| StateError::Unreadable)?;
        if p.principal != principal {
            return Err(StateError::WrongPrincipal);
        }
        if now_ms > p.exp {
            return Err(StateError::Expired);
        }
        if p.method != method || p.args_digest != digest {
            return Err(StateError::WrongRequest);
        }
        Ok(p)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Apply,
    Propose,
    Cancel,
}

pub const APPROVE_KEY: &str = "approve";

pub fn approval_request(path: &str, diff: &str) -> Value {
    let lines: Vec<&str> = diff.lines().collect();
    let mut shown = lines.iter().take(MAX_DIFF_LINES_SHOWN).copied().collect::<Vec<_>>().join("\n");
    if lines.len() > MAX_DIFF_LINES_SHOWN {
        write!(shown, "\n… {} more lines; review the rest in Quire", lines.len() - MAX_DIFF_LINES_SHOWN).expect("a String takes any text");
    }
    json!({
        APPROVE_KEY: {
            "method": "elicitation/create",
            "params": {
                "mode": "form",
                "message": format!("Apply this change to {path}?\n{shown}"),
                "requestedSchema": {
                    "type": "object",
                    "properties": {
                        "decision": {
                            "type": "string",
                            "title": "Decision",
                            "enum": ["apply", "propose", "cancel"],
                            "enumNames": ["Apply now", "Send to Quire for review", "Cancel"],
                        },
                    },
                    "required": ["decision"],
                },
            },
        },
    })
}

pub fn decision(responses: &Value) -> Option<Decision> {
    let r = responses.get(APPROVE_KEY)?;
    match r.get("action").and_then(Value::as_str) {
        Some("accept") => match r.get("content").and_then(|c| c.get("decision")).and_then(Value::as_str) {
            Some("apply") => Some(Decision::Apply),
            Some("propose") => Some(Decision::Propose),
            Some("cancel") => Some(Decision::Cancel),
            _ => None,
        },
        Some("decline" | "cancel") => Some(Decision::Cancel),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload() -> StatePayload {
        StatePayload {
            principal: "mcp:claude-code".into(),
            exp: 1_000,
            method: "tools/call".into(),
            args_digest: args_digest("append", &json!({"path": "A.md", "text": "x"})),
            base_version: "sha256:1".into(),
        }
    }

    #[test]
    fn states_bind_principal_request_and_time() {
        let s = Sealer::ephemeral();
        let p = payload();
        let state = s.seal(&p).unwrap();
        assert_eq!(s.open(&state, &p.principal, "tools/call", &p.args_digest, 500), Ok(p.clone()));
        assert_eq!(s.open(&state, "mcp:other", "tools/call", &p.args_digest, 500), Err(StateError::WrongPrincipal));
        assert_eq!(s.open(&state, &p.principal, "tools/call", &p.args_digest, 2_000), Err(StateError::Expired));
        let other = args_digest("append", &json!({"path": "B.md", "text": "x"}));
        assert_eq!(s.open(&state, &p.principal, "tools/call", &other, 500), Err(StateError::WrongRequest));
        let mut tampered = URL_SAFE_NO_PAD.decode(&state).unwrap();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert_eq!(s.open(&URL_SAFE_NO_PAD.encode(tampered), &p.principal, "tools/call", &p.args_digest, 500), Err(StateError::Unreadable));
        assert_eq!(Sealer::ephemeral().open(&state, &p.principal, "tools/call", &p.args_digest, 500), Err(StateError::Unreadable));
        assert_eq!(s.open("short", &p.principal, "tools/call", &p.args_digest, 500), Err(StateError::Unreadable));
    }

    #[test]
    fn no_state_is_sealed_without_random_numbers() {
        let s = Sealer::ephemeral();
        let p = payload();
        assert_eq!(quire_base::rand::failing(|| s.seal(&p)), Err(quire_base::rand::NoRandomness));
    }

    #[test]
    fn two_states_of_one_payload_never_share_a_nonce() {
        let s = Sealer::ephemeral();
        let p = payload();
        let (a, b) = (URL_SAFE_NO_PAD.decode(s.seal(&p).unwrap()).unwrap(), URL_SAFE_NO_PAD.decode(s.seal(&p).unwrap()).unwrap());
        assert_ne!(a[..24], b[..24]);
    }

    #[test]
    fn digests_ignore_key_order() {
        assert_eq!(
            args_digest("t", &json!({"a": 1, "b": [2, {"y": 1, "x": 2}]})),
            args_digest("t", &json!({"b": [2, {"x": 2, "y": 1}], "a": 1}))
        );
        assert_ne!(args_digest("t", &json!({"a": 1})), args_digest("u", &json!({"a": 1})));
    }

    #[test]
    fn decisions() {
        let r = |v: Value| decision(&json!({ APPROVE_KEY: v }));
        assert_eq!(r(json!({"action": "accept", "content": {"decision": "apply"}})), Some(Decision::Apply));
        assert_eq!(r(json!({"action": "accept", "content": {"decision": "propose"}})), Some(Decision::Propose));
        assert_eq!(r(json!({"action": "decline"})), Some(Decision::Cancel));
        assert_eq!(r(json!({"action": "accept", "content": {}})), None);
        assert_eq!(decision(&json!({})), None);
        let req = approval_request("A.md", &"+x\n".repeat(50));
        assert!(req[APPROVE_KEY]["params"]["message"].as_str().unwrap().contains("10 more lines"));
    }
}
