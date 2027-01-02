// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MIN_PASSPHRASE: usize = 10;
const LOGIN_FORMAT: u32 = 1;

#[derive(Debug, Clone)]
pub struct LoginStore {
    path: PathBuf,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct LoginFile {
    format: u32,
    hash: String,
    changed: i64,
    #[serde(flatten)]
    other: toml::Table,
}

impl LoginStore {
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn default_store() -> Option<Self> {
        Some(Self::at(quire_app::settings::config_dir()?.join("serve").join("login.toml")))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn stored_format(&self) -> Option<i64> {
        let text = std::fs::read_to_string(&self.path).ok()?;
        text.parse::<toml::Table>().ok()?.get("format")?.as_integer()
    }

    fn load(&self) -> Option<LoginFile> {
        let text = std::fs::read_to_string(&self.path).ok()?;
        let f: LoginFile = toml::from_str(&text).ok()?;
        (f.format == LOGIN_FORMAT && !f.hash.is_empty()).then_some(f)
    }

    pub fn is_set(&self) -> bool {
        self.load().is_some()
    }

    pub fn changed(&self) -> Option<i64> {
        self.load().map(|f| f.changed)
    }

    pub fn set(&self, passphrase: &str, now_ms: i64) -> Result<(), String> {
        if passphrase.chars().count() < MIN_PASSPHRASE {
            return Err(format!("Use a passphrase of at least {MIN_PASSPHRASE} characters."));
        }
        if self.stored_format().is_some_and(|f| f > i64::from(LOGIN_FORMAT)) {
            return Err(format!("{} was written by a newer Quire. Update Quire, or delete the file to start again.", self.path.display()));
        }
        let salt: [u8; 16] = quire_base::rand::bytes().map_err(|e| e.to_string())?;
        let hash = argon2::Argon2::default().hash_password_with_salt(passphrase.as_bytes(), &salt).map_err(|e| e.to_string())?;
        let mut f = self.load().unwrap_or_default();
        f.format = LOGIN_FORMAT;
        f.hash = hash.to_string();
        f.changed = now_ms;
        let text = toml::to_string(&f).map_err(|e| e.to_string())?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        quire_base::fs::write_atomic(&self.path, text.as_bytes(), quire_base::fs::Options::SECRET).map_err(|e| e.to_string())
    }

    pub fn verify(&self, passphrase: &str) -> bool {
        self.load().is_some_and(|f| argon2::Argon2::default().verify_password(passphrase.as_bytes(), f.hash.as_str()).is_ok())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionLimits {
    pub idle_ms: i64,
    pub max_ms: i64,
}

impl Default for SessionLimits {
    fn default() -> Self {
        Self { idle_ms: 8 * 3_600_000, max_ms: 7 * 86_400_000 }
    }
}

pub const MAX_SESSIONS: usize = 32;

#[derive(Debug, Clone)]
pub struct Session {
    pub created: i64,
    pub last_seen: i64,
    pub csrf: String,
}

pub fn random_token() -> Option<String> {
    let b: [u8; 32] = quire_base::rand::bytes().ok()?;
    Some(URL_SAFE_NO_PAD.encode(b))
}

pub fn token_hash(token: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(token.as_bytes()))
}

pub fn same_in_constant_time(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Debug, Default)]
pub struct Sessions {
    by_token_hash: HashMap<String, Session>,
}

impl Sessions {
    pub fn create(&mut self, now: i64) -> Option<(String, String)> {
        let (token, csrf) = (random_token()?, random_token()?);
        if self.by_token_hash.len() >= MAX_SESSIONS
            && let Some(oldest) = self.by_token_hash.iter().min_by_key(|(_, s)| s.created).map(|(k, _)| k.clone())
        {
            self.by_token_hash.remove(&oldest);
        }
        self.by_token_hash.insert(token_hash(&token), Session { created: now, last_seen: now, csrf: csrf.clone() });
        Some((token, csrf))
    }

    pub fn check(&mut self, token: &str, now: i64, limits: SessionLimits, login_changed: Option<i64>) -> Option<Session> {
        let key = token_hash(token);
        let s = self.by_token_hash.get_mut(&key)?;
        let passphrase_changed_since = login_changed.is_none_or(|c| c > s.created);
        let clock_went_back = now < s.created;
        let expired = now - s.last_seen > limits.idle_ms || now - s.created > limits.max_ms;
        if expired || passphrase_changed_since || clock_went_back {
            self.by_token_hash.remove(&key);
            return None;
        }
        s.last_seen = now;
        Some(s.clone())
    }

    pub fn end(&mut self, token: &str) {
        self.by_token_hash.remove(&token_hash(token));
    }

    pub fn len(&self) -> usize {
        self.by_token_hash.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_token_hash.is_empty()
    }
}

pub const FREE_TRIES: u32 = 5;
pub const FIRST_WAIT_MS: i64 = 1000;
pub const MAX_WAIT_MS: i64 = 15 * 60_000;
pub const FORGET_GUESSES_AFTER_MS: i64 = MAX_WAIT_MS * 2;
const MAX_DOUBLINGS: u32 = 20;

pub const MAX_VERIFYING: u32 = 2;
pub const BUSY_WAIT_MS: i64 = 1000;

#[derive(Debug, Default)]
pub struct Limiter {
    failures: u32,
    last_failure: i64,
    verifying: u32,
}

impl Limiter {
    pub fn check(&mut self, now: i64) -> Result<(), i64> {
        if now - self.last_failure > FORGET_GUESSES_AFTER_MS {
            self.failures = 0;
        }
        if self.failures < FREE_TRIES {
            return Ok(());
        }
        let wait = (FIRST_WAIT_MS << (self.failures - FREE_TRIES).min(MAX_DOUBLINGS)).min(MAX_WAIT_MS);
        let until = self.last_failure + wait;
        if now < until { Err(until - now) } else { Ok(()) }
    }

    pub fn begin(&mut self, now: i64) -> Result<(), i64> {
        self.check(now)?;
        if self.verifying >= MAX_VERIFYING {
            return Err(BUSY_WAIT_MS);
        }
        self.verifying += 1;
        self.failed(now);
        Ok(())
    }

    pub fn end(&mut self, now: i64, right: bool) {
        self.verifying = self.verifying.saturating_sub(1);
        if right {
            self.succeeded();
        } else {
            self.last_failure = self.last_failure.max(now);
        }
    }

    pub const fn verifying(&self) -> u32 {
        self.verifying
    }

    pub fn failed(&mut self, now: i64) {
        self.failures = self.failures.saturating_add(1);
        self.last_failure = now;
    }

    pub fn succeeded(&mut self) {
        self.failures = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_file_of_a_newer_quire_is_no_login_and_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let store = LoginStore::at(dir.path().join("login.toml"));
        let newer = "format = 2\nkey = \"x\"\n";
        std::fs::write(store.path(), newer).unwrap();
        assert!(!store.is_set());
        assert!(store.set("a long passphrase", 1).unwrap_err().contains("newer Quire"));
        assert_eq!(std::fs::read_to_string(store.path()).unwrap(), newer);
    }

    #[test]
    fn a_parallel_burst_of_guesses_is_counted_and_capped() {
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::sync::{Arc, Barrier, Mutex};
        let limiter = Arc::new(Mutex::new(Limiter::default()));
        let checked = Arc::new(AtomicU32::new(0));
        let most = Arc::new(AtomicU32::new(0));
        let start = Arc::new(Barrier::new(40));
        let threads: Vec<_> = (0..40)
            .map(|_| {
                let (limiter, checked, most, start) = (Arc::clone(&limiter), Arc::clone(&checked), Arc::clone(&most), Arc::clone(&start));
                std::thread::spawn(move || {
                    start.wait();
                    let began = {
                        let mut l = limiter.lock().unwrap();
                        let r = l.begin(1_000);
                        most.fetch_max(l.verifying(), Ordering::SeqCst);
                        r
                    };
                    if began.is_ok() {
                        checked.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(30));
                        limiter.lock().unwrap().end(1_030, false);
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert!(checked.load(Ordering::SeqCst) <= FREE_TRIES, "{} tries were checked", checked.load(Ordering::SeqCst));
        assert!(most.load(Ordering::SeqCst) <= MAX_VERIFYING);
        let mut l = limiter.lock().unwrap();
        assert_eq!(l.verifying(), 0);
        while l.begin(1_100).is_ok() {
            l.end(1_100, false);
        }
        assert!(l.begin(1_100).is_err(), "the free tries are used up");
        let wait = l.begin(1_100).unwrap_err();
        assert!(l.begin(1_100 + wait).is_ok(), "after the wait, one more try");
        l.end(1_100 + wait, true);
        assert!(l.begin(1_100 + wait).is_ok(), "a right passphrase clears the count");
        l.end(1_100 + wait, true);
    }

    #[test]
    fn passphrases_are_hashed_and_checked() {
        let dir = tempfile::tempdir().unwrap();
        let store = LoginStore::at(dir.path().join("serve/login.toml"));
        assert!(!store.is_set() && !store.verify("anything at all"));
        assert!(store.set("short", 1).is_err());
        store.set("correct horse battery", 5).unwrap();
        let text = std::fs::read_to_string(store.path()).unwrap();
        assert!(text.contains("$argon2id$") && !text.contains("correct horse"), "{text}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(store.path()).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert!(store.verify("correct horse battery"));
        assert!(!store.verify("correct horse batter"));
        assert_eq!(store.changed(), Some(5));
    }

    #[test]
    fn sessions_end_when_idle_too_old_or_the_passphrase_changes() {
        let limits = SessionLimits { idle_ms: 100, max_ms: 1000 };
        let mut s = Sessions::default();
        let (t, csrf) = s.create(10).unwrap();
        assert_eq!(s.check(&t, 50, limits, Some(0)).unwrap().csrf, csrf);
        assert!(s.check("not a token", 50, limits, Some(0)).is_none());
        assert!(s.check(&t, 200, limits, Some(0)).is_none(), "idle");
        assert!(s.check(&t, 60, limits, Some(0)).is_none(), "gone for good");
        let (t, _) = s.create(0).unwrap();
        let mut now = 0;
        while now < 1000 {
            now += 90;
            assert!(s.check(&t, now, limits, Some(0)).is_some() || now > 1000);
        }
        assert!(s.check(&t, 1090, limits, Some(0)).is_none(), "absolute limit");
        let (t, _) = s.create(0).unwrap();
        assert!(s.check(&t, 1, limits, Some(5)).is_none(), "passphrase changed since");
        let (t, _) = s.create(0).unwrap();
        s.end(&t);
        assert!(s.check(&t, 1, limits, Some(0)).is_none());
        for i in 0..40 {
            s.create(i).unwrap();
        }
        assert_eq!(s.len(), MAX_SESSIONS);
    }

    #[test]
    fn wrong_guesses_slow_down() {
        let mut l = Limiter::default();
        for i in 0..FREE_TRIES {
            assert!(l.check(i64::from(i)).is_ok());
            l.failed(i64::from(i));
        }
        assert_eq!(l.check(10), Err(1000 - 6));
        assert!(l.check(1004).is_ok());
        l.failed(1004);
        assert_eq!(l.check(1005), Err(1999));
        l.succeeded();
        assert!(l.check(1006).is_ok());
        assert!(same_in_constant_time("abc", "abc"));
        assert!(!same_in_constant_time("abc", "abx") && !same_in_constant_time("abc", "ab"));
    }
}
