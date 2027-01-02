use super::{
    Arc, Deserialize, DeviceId, Instant, KdfParams, ObjectStore, PARTIAL_DEVICE, Path, PathBuf, REMOTE_DEVICE, Serialize, SpaceId,
    VaultKey, folder, remote, secrets, sync_list,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncConfig {
    #[serde(default)]
    pub server: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
    pub space: SpaceId,
    pub device: DeviceId,
    pub device_name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared_state: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub only: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteProfile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum RemoteProfile {
    S3 {
        endpoint: String,
        region: String,
        bucket: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        prefix: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        virtual_hosted: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        allow_http: bool,
    },
    Webdav {
        url: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        allow_http: bool,
    },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum RemoteSecret {
    S3 {
        access_key: String,
        secret_key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_token: Option<String>,
    },
    Webdav {
        user: String,
        password: String,
    },
}

impl std::fmt::Debug for RemoteSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::S3 { access_key, .. } => f.debug_struct("S3").field("access_key", access_key).finish_non_exhaustive(),
            Self::Webdav { user, .. } => f.debug_struct("Webdav").field("user", user).finish_non_exhaustive(),
        }
    }
}

fn without_userinfo(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    match rest[..end].rfind('@') {
        Some(at) => format!("{scheme}://{}", &rest[at + 1..]),
        None => url.to_string(),
    }
}

impl RemoteProfile {
    pub fn describe(&self) -> String {
        match self {
            Self::S3 { endpoint, bucket, prefix, .. } => {
                let p = if prefix.trim_matches('/').is_empty() { String::new() } else { format!("/{}", prefix.trim_matches('/')) };
                format!("S3 bucket {bucket}{p} at {endpoint}")
            }
            Self::Webdav { url, .. } => format!("WebDAV folder {}", without_userinfo(url)),
        }
    }

    pub fn open(&self, secret: &RemoteSecret) -> Result<Arc<dyn ObjectStore>, String> {
        use quire_sync::remote::Zeroizing;
        match (self, secret) {
            (
                Self::S3 { endpoint, region, bucket, prefix, virtual_hosted, allow_http },
                RemoteSecret::S3 { access_key, secret_key, session_token },
            ) => {
                let cfg = remote::S3Config {
                    endpoint: endpoint.clone(),
                    region: region.clone(),
                    bucket: bucket.clone(),
                    prefix: prefix.clone(),
                    virtual_hosted: *virtual_hosted,
                    allow_http: *allow_http,
                };
                let creds = remote::S3Credentials {
                    access_key: access_key.trim().to_string(),
                    secret_key: Zeroizing::new(secret_key.trim().to_string()),
                    session_token: session_token.as_ref().filter(|t| !t.trim().is_empty()).map(|t| Zeroizing::new(t.trim().to_string())),
                };
                Ok(Arc::new(remote::S3Store::new(cfg, creds).map_err(|e| e.to_string())?))
            }
            (Self::Webdav { url, allow_http }, RemoteSecret::Webdav { user, password }) => {
                let cfg = remote::WebDavConfig { url: url.clone(), allow_http: *allow_http };
                let creds = remote::WebDavCredentials { user: user.trim().to_string(), password: Zeroizing::new(password.clone()) };
                Ok(Arc::new(remote::WebDavStore::new(&cfg, &creds).map_err(|e| e.to_string())?))
            }
            _ => Err("The saved credentials are for another kind of storage; enter them again.".into()),
        }
    }
}

impl RemoteSecret {
    pub(super) fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub(super) fn from_json(s: &str) -> Result<Self, String> {
        #[expect(clippy::map_err_ignore, reason = "the error can quote the credentials")]
        serde_json::from_str(s).map_err(|_| "The storage credentials on this device are unreadable; enter them again.".to_string())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    pub only: Vec<String>,
    pub exclude: Vec<String>,
}

const NO_FOLDER: &str = "\u{0}/";

pub(super) fn check_passphrase(passphrase: &str) -> Result<(), String> {
    if passphrase.chars().count() < 8 { Err("Use a passphrase of at least 8 characters".into()) } else { Ok(()) }
}

fn norm_folder(f: &String) -> Result<String, String> {
    let t = f.trim().trim_start_matches("./").trim_matches('/');
    if !quire_base::path::Rule::VaultFolder.accepts(t) {
        return Err(format!("“{f}” isn't a folder in the vault (a relative path, not hidden, without `..`)"));
    }
    Ok(format!("{t}/"))
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v.dedup();
    v
}

impl Selection {
    pub fn new(only: &[String], exclude: &[String]) -> Result<Self, String> {
        let list = |v: &[String]| -> Result<Vec<String>, String> { Ok(sorted(v.iter().map(norm_folder).collect::<Result<Vec<_>, _>>()?)) };
        Ok(Self { only: list(only)?, exclude: list(exclude)? })
    }

    pub fn lenient(only: &[String], exclude: &[String]) -> (Self, Vec<String>) {
        let mut warnings = Vec::new();
        let mut keep = |v: &[String], what: &str| {
            let mut ok = Vec::new();
            for f in v {
                match norm_folder(f) {
                    Ok(n) => ok.push(n),
                    Err(e) => warnings.push(format!("Sync ignores “{f}” in its {what} list: {e}.")),
                }
            }
            sorted(ok)
        };
        let mut sel = Self { only: keep(only, "only"), exclude: keep(exclude, "exclude") };
        if sel.only.is_empty() && !only.is_empty() {
            sel.only = vec![NO_FOLDER.into()];
            warnings.push("Sync has no usable folder in its only list, so this device syncs nothing until it is fixed.".into());
        }
        (sel, warnings)
    }

    pub const fn is_everything(&self) -> bool {
        self.only.is_empty() && self.exclude.is_empty()
    }

    pub fn includes(&self, path: &str) -> bool {
        if path.starts_with(SHARED_PREFIX) {
            return true;
        }
        (self.only.is_empty() || self.only.iter().any(|o| path.starts_with(o.as_str())))
            && !self.exclude.iter().any(|e| path.starts_with(e.as_str()))
    }

    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if !self.only.is_empty() {
            parts.push(format!("only {}", self.only.join(", ")));
        }
        if !self.exclude.is_empty() {
            parts.push(format!("not {}", self.exclude.join(", ")));
        }
        if parts.is_empty() { "everything".into() } else { parts.join("; ") }
    }
}

pub const SHARED_PREFIX: &str = ".quire/shared/";
pub(super) const MAX_SHARED_BYTES: u64 = 10 * 1024 * 1024;
pub(super) const SHARED_REVIEW_PREFIX: &str = ".quire/shared/agent/";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SyncStatus {
    #[default]
    Off,
    Syncing,
    Synced(Instant),
    Offline(String),
    Waiting(String),
    Error(String),
    Elsewhere(String),
}

impl SyncStatus {
    pub fn label(&self) -> String {
        match self {
            Self::Off => "Sync off".into(),
            Self::Syncing => "Syncing…".into(),
            Self::Synced(_) => "Synced".into(),
            Self::Offline(_) => "Offline".into(),
            Self::Waiting(_) => "Waiting for files".into(),
            Self::Error(_) => "Sync needs attention".into(),
            Self::Elsewhere(_) => "Synced by another Quire".into(),
        }
    }
}

pub(super) fn sync_dir(root: &Path) -> PathBuf {
    root.join(".quire").join("sync")
}

pub(super) const KDF: KdfParams = if cfg!(test) { KdfParams::TEST } else { KdfParams::DEFAULT };

pub(super) fn token_name(space: &SpaceId) -> String {
    format!("sync-token-{space}")
}

pub(super) fn key_name(space: &SpaceId) -> String {
    format!("sync-key-{space}")
}

pub(super) fn parse_key(s: &str) -> Option<(u32, VaultKey)> {
    let (epoch, recovery_key) = match s.strip_prefix('e').and_then(|r| r.split_once(':')) {
        Some((epoch, recovery_key)) => (epoch.parse().ok()?, recovery_key),
        None => (0, s),
    };
    VaultKey::from_recovery_key(recovery_key).ok().map(|key| (epoch, key))
}

pub(super) fn read_key(space: &SpaceId) -> Option<VaultKey> {
    secrets::store().get(&key_name(space)).and_then(|k| parse_key(&k)).map(|(_, k)| k)
}

#[derive(Clone, PartialEq, Eq)]
pub enum SyncTarget {
    Folder(PathBuf),
    Server { url: String, token: String },
    Remote { profile: RemoteProfile, secret: RemoteSecret },
}

impl std::fmt::Debug for SyncTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Folder(p) => f.debug_tuple("Folder").field(p).finish(),
            Self::Server { url, .. } => f.debug_struct("Server").field("url", url).finish_non_exhaustive(),
            Self::Remote { profile, secret } => f.debug_struct("Remote").field("profile", profile).field("secret", secret).finish(),
        }
    }
}

impl SyncTarget {
    pub(super) fn store(&self) -> Result<Option<Arc<dyn ObjectStore>>, String> {
        match self {
            Self::Remote { profile, secret } => profile.open(secret).map(Some),
            _ => Ok(None),
        }
    }
}

pub fn s3_virtual_hosted_default(endpoint: &str, bucket: &str) -> bool {
    remote::S3Config::default_virtual_hosted(endpoint, bucket)
}

pub fn sync_target_of(cfg: &SyncConfig) -> Result<SyncTarget, String> {
    let token = secrets::store().get(&token_name(&cfg.space));
    match (&cfg.remote, &cfg.folder) {
        (Some(profile), _) => Ok(SyncTarget::Remote {
            profile: profile.clone(),
            secret: RemoteSecret::from_json(&token.ok_or("This device is missing the storage credentials.")?)?,
        }),
        (None, Some(dir)) => Ok(SyncTarget::Folder(dir.clone())),
        (None, None) => Ok(SyncTarget::Server { url: cfg.server.clone(), token: token.ok_or("This device is missing the sync token.")? }),
    }
}

pub fn sync_test(target: &SyncTarget) -> Result<String, String> {
    match target {
        SyncTarget::Remote { profile, secret } => {
            let store = profile.open(secret)?;
            remote::probe(&*store).map(|p| p.summary()).map_err(|e| e.to_string())
        }
        SyncTarget::Folder(_) | SyncTarget::Server { .. } => {
            let n = sync_list(target)?.len();
            Ok(format!("Connected: {n} Quire vault(s) there."))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncVaultInfo {
    pub space: SpaceId,
    pub created: i64,
    pub detail: String,
}

pub fn suggested_sync_folders() -> Vec<(String, PathBuf)> {
    let Some(home) = directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf()) else { return Vec::new() };
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    let mut add = |label: &str, p: PathBuf| {
        if p.is_dir() && !out.iter().any(|(l, q)| l == label || *q == p) {
            out.push((label.to_string(), p));
        }
    };
    add("iCloud Drive", home.join("Library/Mobile Documents/com~apple~CloudDocs"));
    if let Ok(entries) = std::fs::read_dir(home.join("Library/CloudStorage")) {
        let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            let name = p.file_name().map_or_default(|n| n.to_string_lossy().into_owned());
            if name.starts_with("Dropbox") {
                add("Dropbox", p);
            } else if name.starts_with("GoogleDrive") {
                add("Google Drive", p.join("My Drive"));
            } else if name.starts_with("OneDrive") {
                add("OneDrive", p);
            }
        }
    }
    add("Dropbox", home.join("Dropbox"));
    add("iCloud Drive", home.join("iCloudDrive"));
    add("OneDrive", home.join("OneDrive"));
    add("Google Drive", home.join("Google Drive"));
    add("Syncthing", home.join("Sync"));
    out
}

fn canonical_even_if_missing(p: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut cur = p;
    loop {
        if let Ok(c) = std::fs::canonicalize(cur) {
            return rest.iter().rev().fold(c, |acc, part| acc.join(part));
        }
        match (cur.parent(), cur.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                cur = parent;
            }
            _ => return p.to_path_buf(),
        }
    }
}

pub(super) fn sync_folder_root(chosen: &Path, vault_root: &Path) -> Result<PathBuf, String> {
    if !chosen.is_dir() {
        return Err(format!("{} isn't a folder on this computer", chosen.display()));
    }
    let root = folder::sync_root(chosen);
    let (sync, vault) = (canonical_even_if_missing(&root), canonical_even_if_missing(vault_root));
    if sync.starts_with(&vault) {
        return Err("Pick a folder outside this notes folder".into());
    }
    if vault.starts_with(&sync) {
        return Err("This notes folder is inside that sync folder; pick another one".into());
    }
    Ok(root)
}

impl SyncConfig {
    pub fn transport_label(&self) -> String {
        match (&self.remote, &self.folder) {
            (Some(r), _) => r.describe(),
            (None, Some(f)) => format!("folder {}", f.display()),
            (None, None) => format!("server {}", self.server),
        }
    }

    pub fn selection(&self) -> Selection {
        self.selection_with_warnings().0
    }

    pub fn selection_with_warnings(&self) -> (Selection, Vec<String>) {
        Selection::lenient(&self.only, &self.exclude)
    }

    pub fn load(root: &Path) -> Option<Self> {
        let s = std::fs::read_to_string(sync_dir(root).join(super::CONFIG_FILE)).ok()?;
        let mut v: serde_json::Value = serde_json::from_str(&s).ok()?;
        for alias in [PARTIAL_DEVICE, REMOTE_DEVICE] {
            if let Some(o) = v.as_object_mut()
                && !o.contains_key("device")
                && let Some(d) = o.remove(alias)
            {
                o.insert("device".into(), d);
            }
        }
        serde_json::from_value(v).ok()
    }

    pub(super) fn save(&self, root: &Path) -> Result<(), String> {
        let mut v = serde_json::to_value(self).map_err(|e| e.to_string())?;
        if !self.selection().is_everything()
            && let Some(o) = v.as_object_mut()
            && let Some(d) = o.remove("device")
        {
            o.insert(PARTIAL_DEVICE.into(), d);
        }
        if self.remote.is_some()
            && let Some(o) = v.as_object_mut()
            && let Some(d) = o.remove("device").or_else(|| o.remove(PARTIAL_DEVICE))
        {
            o.insert(REMOTE_DEVICE.into(), d);
        }
        let text = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
        crate::atomic::write(&sync_dir(root).join(super::CONFIG_FILE), text.as_bytes(), false).map_err(|e| e.to_string())
    }
}
