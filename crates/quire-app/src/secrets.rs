// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! API keys: the OS keychain when available, otherwise a private file.
//! Keys never go in `settings.toml`.

use std::collections::BTreeMap;
use std::path::PathBuf;

pub trait SecretStore {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&self, key: &str, value: &str) -> Result<(), String>;
    fn delete(&self, key: &str) -> Result<(), String>;
    /// Human description, shown in settings ("macOS Keychain", "private file").
    fn kind(&self) -> String;
}

struct Keychain;

impl SecretStore for Keychain {
    fn get(&self, key: &str) -> Option<String> {
        keyring::Entry::new("Quire", key).ok()?.get_password().ok()
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        keyring::Entry::new("Quire", key).and_then(|e| e.set_password(value)).map_err(|e| e.to_string())
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        match keyring::Entry::new("Quire", key).and_then(|e| e.delete_credential()) {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
    fn kind(&self) -> String {
        "system keychain".into()
    }
}

/// Fallback: a TOML map in the config dir, readable only by the user.
pub struct FileSecrets {
    path: PathBuf,
}

impl FileSecrets {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The secrets in the file. An unreadable file is an error, never "no
    /// secrets" (a save would then replace them all with one key), unless a
    /// copy of it was kept.
    fn load(&self) -> Result<BTreeMap<String, String>, String> {
        let bytes = match std::fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(e) => return Err(format!("couldn't read {}: {e}", self.path.display())),
        };
        if let Some(m) = std::str::from_utf8(&bytes).ok().and_then(|t| toml::from_str(t).ok()) {
            return Ok(m);
        }
        // The parse error isn't shown: it can quote a key.
        match crate::atomic::keep_unreadable(&self.path) {
            Some(_) => Ok(BTreeMap::new()),
            None => Err(format!("{} is damaged and no copy of it could be made, so nothing was saved over it", self.path.display())),
        }
    }

    fn store(&self, m: &BTreeMap<String, String>) -> Result<(), String> {
        let s = toml::to_string(m).map_err(|e| e.to_string())?;
        // Owner-only from the moment the file exists (it holds API keys).
        crate::atomic::write(&self.path, s.as_bytes(), true).map_err(|e| e.to_string())
    }
}

/// Held while the file is read and rewritten, so two threads saving
/// secrets at once (two vaults setting up sync) don't drop each other's.
static FILE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl SecretStore for FileSecrets {
    fn get(&self, key: &str) -> Option<String> {
        self.load().ok()?.remove(key)
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        let _held = FILE_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut m = self.load()?;
        m.insert(key.to_string(), value.to_string());
        self.store(&m)
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        let _held = FILE_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut m = self.load()?;
        m.remove(key);
        self.store(&m)
    }
    fn kind(&self) -> String {
        format!("private file ({})", self.path.display())
    }
}

/// The best store on this machine.
pub fn store() -> Box<dyn SecretStore> {
    // Tests never touch the real keychain or the user's secrets file.
    if cfg!(test) {
        return Box::new(FileSecrets::new(std::env::temp_dir().join(format!("quire-test-secrets-{}.toml", std::process::id()))));
    }
    if let Some(p) = std::env::var_os("QUIRE_SECRETS_FILE") {
        return Box::new(FileSecrets::new(p));
    }
    if keychain_usable() {
        return Box::new(Keychain);
    }
    let dir = crate::settings::config_dir().unwrap_or_else(std::env::temp_dir);
    Box::new(FileSecrets::new(dir.join("secrets.toml")))
}

/// Whether the OS keychain works here, decided once per process.
fn keychain_usable() -> bool {
    static USABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *USABLE.get_or_init(|| {
        if keyring::Entry::store_status().is_err() {
            return false;
        }
        // Some Linux sessions advertise a Secret Service that then fails, so
        // try a write there. macOS and Windows keychains are always present,
        // and a write can block on a locked keychain, so they skip the probe.
        if !cfg!(target_os = "linux") {
            return true;
        }
        keyring::Entry::new("Quire", "__probe__")
            .and_then(|e| {
                e.set_password("ok")?;
                #[expect(clippy::let_underscore_must_use, reason = "the probe holds no secret, and the next one replaces it")]
                let _ = e.delete_credential();
                Ok(())
            })
            .is_ok()
    })
}

fn env_name(provider: &str) -> Option<&'static str> {
    match provider {
        "anthropic" => Some("ANTHROPIC_API_KEY"),
        "openai" => Some("OPENAI_API_KEY"),
        _ => None,
    }
}

/// Key for a provider: stored secret first, then the conventional env var.
pub fn api_key(store: &dyn SecretStore, provider: &str) -> Option<String> {
    store
        .get(&format!("{provider}-api-key"))
        .filter(|k| !k.is_empty())
        .or_else(|| env_name(provider).and_then(|n| std::env::var(n).ok()).filter(|k| !k.is_empty()))
}

pub fn set_api_key(store: &dyn SecretStore, provider: &str, key: &str) -> Result<(), String> {
    let name = format!("{provider}-api-key");
    if key.is_empty() { store.delete(&name) } else { store.set(&name, key) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_store_round_trips_privately() {
        let dir = tempfile::tempdir().unwrap();
        let s = FileSecrets::new(dir.path().join("s.toml"));
        set_api_key(&s, "openai", "sk-1").unwrap();
        assert_eq!(api_key(&s, "openai").as_deref(), Some("sk-1"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.path().join("s.toml")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        set_api_key(&s, "openai", "").unwrap();
        assert!(s.get("openai-api-key").is_none());
    }

    #[test]
    fn a_secrets_file_that_cant_be_read_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.toml");
        let old = b"sync-key = \"abc\" # \xff\n";
        std::fs::write(&p, old).unwrap();
        let s = FileSecrets::new(&p);
        // No copy can be made (a folder has its name): the file stays as it is.
        let copy = dir.path().join("s.toml.unreadable");
        std::fs::create_dir_all(&copy).unwrap();
        assert!(s.set("openai-api-key", "sk-1").is_err() && s.delete("other").is_err());
        assert_eq!(std::fs::read(&p).unwrap(), old);
        std::fs::remove_dir(&copy).unwrap();
        s.set("openai-api-key", "sk-1").unwrap();
        assert_eq!(s.get("openai-api-key").as_deref(), Some("sk-1"));
        assert_eq!(std::fs::read(&copy).unwrap(), old);
    }
}
