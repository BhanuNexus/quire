// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Downloading models (`docs/design/0.9.md` §D.2).
//!
//! One file at a time into `<models>/<id>/<file>.part`, hashed while it streams, resumed with
//! `Range` after a pause or a dropped connection, checked against the
//! catalog's SHA-256, synced and renamed into place. A mirror keeps the path
//! and the hash. "Install from file…" copies a file someone downloaded
//! elsewhere, after the same check.
//!
//! `<models>/installed.toml` records what was verified and when
//! (docs/formats/model-catalog.md). Nothing here starts on its own: the app
//! calls [`Downloader::fetch`] when the person presses Download.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use quire_base::enc::hex;
use quire_base::net::{Redirects, Timeouts};
use quire_base::time::now_ms;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::catalog::{BINARY_SHA256, Catalog, CatalogEntry, CatalogFile, ENGINE_ID, Purpose};
use crate::engine::ENGINE_BIN;

/// Pause, resume or cancel a download from another thread.
#[derive(Debug, Clone, Default)]
pub struct Control(Arc<AtomicU8>);

const PAUSE: u8 = 1;
const CANCEL: u8 = 2;

impl Control {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stop, keeping what arrived so far (Download resumes it).
    pub fn pause(&self) {
        self.0.store(PAUSE, Ordering::Release);
    }

    /// Stop and delete what arrived.
    pub fn cancel(&self) {
        self.0.store(CANCEL, Ordering::Release);
    }

    fn state(&self) -> u8 {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    /// Bytes of the whole model so far, its total, and the recent rate.
    Bytes { done: u64, total: u64, bytes_per_s: f64 },
    /// Checking the last file.
    Verifying,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadError {
    /// The catalog has no hash for a file, so it can't be checked.
    NotPinned,
    Paused,
    Cancelled,
    /// The file arrived twice and was wrong both times: what the source
    /// serves is no longer the pinned file.
    Checksum {
        model: String,
        file: String,
    },
    /// The source answered 404 or 410: the pinned file is gone. Not retried;
    /// a point release with a new pin is the remedy
    /// (`docs/design/0.14-local-ai.md` §3.3).
    Gone {
        model: String,
        file: String,
    },
    Http(String),
    Io(String),
    /// Not done, and why: no room on the disk, or the caller refused it.
    Refused(String),
}

impl std::fmt::Display for DownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotPinned => f.write_str("this model isn't available in this build of Quire"),
            Self::Paused => f.write_str("paused"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Checksum { model, .. } | Self::Gone { model, .. } => {
                write!(f, "Quire can't download {model}: the file at its source changed or was removed. An update of Quire will fix this.")
            }
            Self::Http(e) => write!(f, "download failed: {e}"),
            Self::Io(e) => write!(f, "couldn't save the download: {e}"),
            Self::Refused(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for DownloadError {}

impl From<std::io::Error> for DownloadError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

// ------------------------------------------------------------------ manifest

/// A file's size and modification time (Unix ms), as recorded at its check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Stamp {
    pub size: u64,
    pub mtime_ms: i64,
}

/// `path`'s stamp now, if it can be read.
pub fn stamp_of(path: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(path).ok()?;
    let mtime_ms =
        m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok().map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    Some(Stamp { size: m.len(), mtime_ms })
}

/// Checks a model's files before it loads ("after the rename, the file is
/// checked again before use", `docs/design/0.14-local-ai.md` §3.8).
///
/// Each file must be recorded in the manifest with the hash this build pins.
/// When its size and modification time are those recorded at its last check,
/// that is enough (a load costs a `stat`); otherwise the file is hashed again
/// (seconds for a few GB): a match records the new stamp, a mismatch refuses
/// the model with a message saying to download it again.
pub fn verify_for_load(models: &Path, entry: &CatalogEntry) -> Result<(), String> {
    let name = entry.display_name();
    let changed = || {
        format!("The files of {name} changed on this computer since they were checked. Delete it and download it again in Settings → AI.")
    };
    let mut manifest = Manifest::load(models);
    let Some(rec) = manifest.models.get(&entry.id) else { return Err(format!("{name} isn't installed on this computer.")) };
    let mut fresh = Vec::new();
    for f in &entry.files {
        if !f.is_pinned() || rec.files.get(&f.name) != Some(&f.sha256) {
            return Err(changed());
        }
        let path = installed_path(models, entry, f);
        let Some(now) = stamp_of(&path) else { return Err(changed()) };
        if rec.stamps.get(&f.name) == Some(&now) {
            continue;
        }
        match sha256_file(&path) {
            Ok(h) if h == f.sha256 => fresh.push((f.name.clone(), now)),
            _ => return Err(changed()),
        }
    }
    if !fresh.is_empty() {
        if let Some(rec) = manifest.models.get_mut(&entry.id) {
            rec.stamps.extend(fresh);
            rec.verified = now_ms();
        }
        // Losing the stamp only costs a hash at the next load.
        let _ = manifest.save(models);
    }
    Ok(())
}

pub const MANIFEST_FORMAT: u32 = 1;

/// `<models>/installed.toml`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(default)]
    pub format: u32,
    #[serde(default)]
    pub models: BTreeMap<String, Installed>,
    #[serde(flatten)]
    pub other: toml::Table,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Installed {
    /// File name → SHA-256 it was verified against.
    pub files: BTreeMap<String, String>,
    /// Unix ms of the last check.
    pub verified: i64,
    /// File name → its size and modification time when its hash was last
    /// checked (0.14): a load compares them and hashes the file again only
    /// when either changed ([`verify_for_load`]). Older versions keep the key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stamps: BTreeMap<String, Stamp>,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl Manifest {
    pub fn path(models: &Path) -> PathBuf {
        models.join("installed.toml")
    }

    pub fn load(models: &Path) -> Self {
        std::fs::read_to_string(Self::path(models)).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
    }

    /// Written whole to a temporary file and renamed. A manifest from a newer
    /// Quire is left alone.
    pub fn save(&mut self, models: &Path) -> std::io::Result<()> {
        if self.format > MANIFEST_FORMAT {
            return Ok(());
        }
        self.format = MANIFEST_FORMAT;
        let text = toml::to_string(self).map_err(std::io::Error::other)?;
        quire_base::fs::write_atomic(&Self::path(models), text.as_bytes(), quire_base::fs::Options::STATE)
    }

    /// Every file of `entry` is on disk and was verified against the hash
    /// this build pins.
    pub fn is_installed(&self, models: &Path, entry: &CatalogEntry) -> bool {
        let Some(m) = self.models.get(&entry.id) else { return false };
        entry
            .files
            .iter()
            .all(|f| m.files.get(&f.name).is_some_and(|h| f.is_pinned() && *h == f.sha256) && installed_path(models, entry, f).is_file())
    }
}

/// Where a catalog file lives once installed. The engine is unpacked to
/// `<models>/engine/quire-ai-engine`.
pub fn installed_path(models: &Path, entry: &CatalogEntry, file: &CatalogFile) -> PathBuf {
    if entry.purpose == Purpose::Engine { models.join(ENGINE_ID).join(ENGINE_BIN) } else { models.join(&entry.id).join(&file.name) }
}

/// Lowercase hex SHA-256 of a file.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

/// `url` with its scheme and host replaced by `mirror`'s (`""`: unchanged).
pub fn mirrored(url: &str, mirror: &str) -> String {
    let mirror = mirror.trim().trim_end_matches('/');
    if mirror.is_empty() {
        return url.to_string();
    }
    let path = url.split_once("://").and_then(|(_, rest)| rest.find('/').map(|i| &rest[i..])).unwrap_or("/");
    format!("{mirror}{path}")
}

// ------------------------------------------------------------------ downloader

pub struct Downloader {
    agent: ureq::Agent,
    mirror: String,
    /// How long one request may take in all: [`time_allowed`].
    min_rate: u64,
    grace: Duration,
}

/// The slowest average a download may keep up (bytes a second), and the time
/// every request gets on top: a server that trickles a byte now and then
/// (never quiet for `per_read`) is given up on too. What arrived is kept, so
/// Download resumes from there.
const MIN_RATE: u64 = 32 * 1024;
const GRACE: Duration = Duration::from_mins(10);

/// Redirects followed for a server on this computer ([`Downloader::call`]).
const LOCAL_REDIRECTS: usize = 10;

/// Where a redirect from `from` to `location` goes: an absolute address, or a
/// path on the same server. `None` for anything else.
fn redirect_target(from: &str, location: &str) -> Option<String> {
    let lower = location.get(..8).unwrap_or(location).to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(location.to_string());
    }
    if !location.starts_with('/') || location.starts_with("//") {
        return None;
    }
    let (scheme, rest) = from.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    Some(format!("{scheme}://{authority}{location}"))
}

/// `url` is plain http to this computer: the one place a model download may
/// use http ([`Downloader::get`]).
fn local_http(url: &str) -> bool {
    let Some(rest) = url.get(..7).filter(|s| s.eq_ignore_ascii_case("http://")).map(|_| &url[7..]) else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return false;
    }
    let host = if authority.starts_with('[') {
        match authority.find(']') {
            Some(i) if authority[i + 1..].is_empty() || authority[i + 1..].starts_with(':') => &authority[..=i],
            _ => return false,
        }
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    host == "127.0.0.1" || host == "[::1]" || host.eq_ignore_ascii_case("localhost")
}

/// The total time a request for `bytes` more may take.
fn time_allowed(bytes: u64, min_rate: u64, grace: Duration) -> Duration {
    grace.saturating_add(Duration::from_secs(bytes / min_rate.max(1)))
}

impl Downloader {
    pub fn new(mirror: &str) -> Self {
        // The whole request is limited by the file's size ([`time_allowed`]);
        // a server that goes quiet is given up on sooner. Mirrors may
        // redirect to a CDN, over https only ([`Self::get`]).
        let timeouts = Timeouts {
            connect: Some(Duration::from_secs(20)),
            reply: Some(Duration::from_mins(1)),
            per_read: Some(Duration::from_secs(45)),
            total: None,
        };
        let agent = quire_base::net::agent("models", timeouts, Redirects::Follow(10));
        Self { agent, mirror: mirror.to_string(), min_rate: MIN_RATE, grace: GRACE }
    }

    /// A GET of `url`, https only: the first request and every redirect
    /// (ureq checks each hop), so a mirror or a redirect can't move a model
    /// download into the clear. The pinned hash already protects the bytes;
    /// this keeps what is fetched private too. The one exception is a server
    /// on this computer (`127.0.0.1`, `[::1]`, `localhost`), which the tests
    /// start: ureq follows none of its redirects, [`Self::call`] does, each
    /// through here again, so a hop away from this computer must be https.
    fn get(&self, url: &str) -> ureq::RequestBuilder<ureq::typestate::WithoutBody> {
        let req = self.agent.get(url);
        if local_http(url) { req.config().max_redirects(0).build() } else { req.config().https_only(true).build() }
    }

    /// The reply to a GET of `url` from byte `have` on, and the address that
    /// gave it (after the redirects of a server on this computer).
    fn call(&self, url: &str, have: u64) -> Result<(ureq::http::Response<ureq::Body>, String), DownloadError> {
        let mut url = url.to_string();
        for _ in 0..=LOCAL_REDIRECTS {
            let mut req = self.get(&url);
            if have > 0 {
                req = req.header("range", &format!("bytes={have}-"));
            }
            let resp = req.call().map_err(|e| match e {
                ureq::Error::RequireHttpsOnly(to) => {
                    DownloadError::Http(format!("{} isn't https: models download over https only", host_of(&to)))
                }
                e => DownloadError::Http(e.to_string()),
            })?;
            if !(local_http(&url) && resp.status().is_redirection()) {
                return Ok((resp, url));
            }
            let to = resp.headers().get("location").and_then(|v| v.to_str().ok()).unwrap_or_default();
            url = redirect_target(&url, to).ok_or_else(|| DownloadError::Http(format!("a redirect from {} to {to:?}", host_of(&url))))?;
        }
        Err(DownloadError::Http(format!("too many redirects from {}", host_of(&url))))
    }

    /// Download every file of `entry` that isn't installed yet, then record
    /// it in the manifest. Resumes `.part` files left by a pause or a
    /// dropped connection.
    pub fn fetch(
        &self,
        entry: &CatalogEntry,
        models: &Path,
        ctl: &Control,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<(), DownloadError> {
        if !entry.is_pinned() {
            return Err(DownloadError::NotPinned);
        }
        let mut manifest = Manifest::load(models);
        let total = entry.size();
        let mut base = 0;
        let mut meter = Meter::new();
        for f in &entry.files {
            let done_already = manifest.models.get(&entry.id).and_then(|m| m.files.get(&f.name)).is_some_and(|h| *h == f.sha256)
                && installed_path(models, entry, f).is_file();
            if !done_already {
                self.fetch_file(entry, f, models, ctl, &mut |n| {
                    let rate = meter.add(base + n);
                    progress(Progress::Bytes { done: base + n, total, bytes_per_s: rate });
                })?;
                progress(Progress::Verifying);
                let installed = manifest.models.entry(entry.id.clone()).or_default();
                installed.files.insert(f.name.clone(), f.sha256.clone());
                if let Some(s) = stamp_of(&installed_path(models, entry, f)) {
                    installed.stamps.insert(f.name.clone(), s);
                }
                installed.verified = now_ms();
                manifest.save(models)?;
            }
            base += f.size;
            progress(Progress::Bytes { done: base, total, bytes_per_s: meter.rate });
        }
        Ok(())
    }

    fn fetch_file(
        &self,
        entry: &CatalogEntry,
        f: &CatalogFile,
        models: &Path,
        ctl: &Control,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), DownloadError> {
        let dir = models.join(&entry.id);
        std::fs::create_dir_all(&dir)?;
        let part = dir.join(format!("{}.part", f.name));
        for attempt in 0..2 {
            match self.stream_to(&part, f, ctl, progress) {
                Ok(()) => {}
                Err(DownloadError::Gone { .. }) => {
                    // Nothing half installed: the part goes, nothing is recorded.
                    let _ = std::fs::remove_file(&part);
                    return Err(DownloadError::Gone { model: entry.display_name().to_string(), file: f.name.clone() });
                }
                Err(DownloadError::Cancelled) => {
                    let _ = std::fs::remove_file(&part);
                    return Err(DownloadError::Cancelled);
                }
                Err(e) => return Err(e),
            }
            if sha256_file(&part)? == f.sha256 {
                return place(entry, f, &part, models);
            }
            // Wrong bytes (a bad mirror, a changed upstream file): start over once.
            let _ = std::fs::remove_file(&part);
            if attempt == 1 {
                return Err(DownloadError::Checksum { model: entry.display_name().to_string(), file: f.name.clone() });
            }
        }
        Err(DownloadError::Checksum { model: entry.display_name().to_string(), file: f.name.clone() })
    }

    /// Bring `part` up to `f.size` bytes, resuming when the server allows.
    fn stream_to(&self, part: &Path, f: &CatalogFile, ctl: &Control, progress: &mut dyn FnMut(u64)) -> Result<(), DownloadError> {
        let mut have = std::fs::metadata(part).map_or(0, |m| m.len());
        if have > f.size {
            std::fs::remove_file(part)?;
            have = 0;
        }
        if have == f.size {
            return Ok(());
        }
        let url = mirrored(&f.url, &self.mirror);
        let deadline = Instant::now() + time_allowed(f.size - have, self.min_rate, self.grace);
        let (resp, url) = self.call(&url, have)?;
        let status = resp.status().as_u16();
        #[expect(
            clippy::disallowed_methods,
            reason = "a model is downloaded into its .part file, resumed by appending, and renamed into place once verified"
        )]
        let mut out = match status {
            206 => OpenOptions::new().append(true).open(part)?,
            200 => {
                have = 0;
                File::create(part)?
            }
            416 => {
                // The server thinks we have it all; the hash check decides.
                return Ok(());
            }
            404 | 410 => return Err(DownloadError::Gone { model: String::new(), file: f.name.clone() }),
            _ => return Err(DownloadError::Http(format!("HTTP {status} from {}", host_of(&url)))),
        };
        progress(have);
        let mut body = resp.into_body().into_with_config().limit(f.size.saturating_sub(have) + 1).reader();
        let mut buf = vec![0; 1 << 16];
        loop {
            match ctl.state() {
                PAUSE => {
                    out.flush()?;
                    return Err(DownloadError::Paused);
                }
                CANCEL => return Err(DownloadError::Cancelled),
                _ => {}
            }
            let n = match body.read(&mut buf) {
                Ok(n) => n,
                Err(e) => {
                    // Keep what arrived; Download resumes from here.
                    out.flush()?;
                    return Err(DownloadError::Http(format!("the connection dropped ({e}); what arrived is kept")));
                }
            };
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            have += n as u64;
            progress(have);
            if have < f.size && Instant::now() > deadline {
                out.flush()?;
                return Err(DownloadError::Http(format!("{} is too slow; what arrived is kept", host_of(&url))));
            }
        }
        out.sync_all()?;
        if have < f.size {
            return Err(DownloadError::Http("the connection dropped; what arrived is kept".into()));
        }
        Ok(())
    }
}

fn host_of(url: &str) -> &str {
    url.split_once("://").map_or(url, |(_, r)| r.split('/').next().unwrap_or(r))
}

/// Move a verified file into place (the engine is unpacked and made
/// executable, and checked again against its binary hash when one is pinned).
fn place(entry: &CatalogEntry, f: &CatalogFile, part: &Path, models: &Path) -> Result<(), DownloadError> {
    let dest = installed_path(models, entry, f);
    if let Some(d) = dest.parent() {
        std::fs::create_dir_all(d)?;
    }
    if entry.purpose == Purpose::Engine && Path::new(&f.name).extension().is_some_and(|e| e.eq_ignore_ascii_case("gz")) {
        let tmp = dest.with_extension("tmp");
        #[expect(
            clippy::disallowed_methods,
            reason = "the engine (tens of MiB) is unpacked as a stream into a temporary file, checked and made executable before its rename"
        )]
        {
            let mut gz = flate2::read::GzDecoder::new(File::open(part)?);
            let mut out = File::create(&tmp)?;
            std::io::copy(&mut gz, &mut out)?;
            out.sync_all()?;
        }
        if let Some(want) = entry.other.get(BINARY_SHA256).and_then(toml::Value::as_str)
            && sha256_file(&tmp)? != want
        {
            let _ = std::fs::remove_file(&tmp);
            return Err(DownloadError::Checksum { model: "the AI engine".into(), file: ENGINE_BIN.into() });
        }
        make_executable(&tmp)?;
        #[expect(clippy::disallowed_methods, reason = "the checked, executable engine replaces the old one")]
        std::fs::rename(&tmp, &dest)?;
        let _ = std::fs::remove_file(part);
    } else {
        // Windows only flushes a handle opened for writing.
        OpenOptions::new().write(true).open(part)?.sync_all()?;
        #[expect(clippy::disallowed_methods, reason = "a verified .part download becomes the model file")]
        std::fs::rename(part, &dest)?;
    }
    Ok(())
}

#[cfg(unix)]
fn make_executable(p: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn make_executable(_p: &Path) -> std::io::Result<()> {
    Ok(())
}

/// A transfer rate over the last few seconds.
struct Meter {
    start: Instant,
    last: (Instant, u64),
    rate: f64,
}

impl Meter {
    fn new() -> Self {
        let now = Instant::now();
        Self { start: now, last: (now, 0), rate: 0.0 }
    }

    fn add(&mut self, done: u64) -> f64 {
        let now = Instant::now();
        let dt = now.duration_since(self.last.0).as_secs_f64();
        if dt >= 0.5 {
            let r = done.saturating_sub(self.last.1) as f64 / dt;
            // Smooth, but follow changes within a few seconds.
            self.rate =
                if now.duration_since(self.start).as_secs_f64() < 1.5 || self.rate == 0.0 { r } else { 0.6f64.mul_add(self.rate, 0.4 * r) };
            self.last = (now, done);
        }
        self.rate
    }
}

// ------------------------------------------------------------------ install from file, delete

/// What happened to one picked file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installed1 {
    /// It is file `file` of model `id`.
    Ok {
        id: String,
        file: String,
    },
    /// Its hash matches nothing in the catalog.
    Unknown {
        path: PathBuf,
    },
    Failed {
        path: PathBuf,
        error: String,
    },
}

/// Copy files someone downloaded elsewhere (an offline computer): each is
/// matched to a catalog file by its SHA-256, copied in and recorded.
pub fn install_from_files(catalog: &Catalog, paths: &[PathBuf], models: &Path) -> Vec<Installed1> {
    install_from_files_if(catalog, paths, models, &mut |_| Ok(()))
}

/// [`install_from_files`], asking `accept` about each matched model first.
///
/// `accept` runs before anything is copied: a refusal leaves nothing behind
/// and is reported as that file's failure (the CLI refuses a voice model
/// without the experimental switch this way).
pub fn install_from_files_if(
    catalog: &Catalog,
    paths: &[PathBuf],
    models: &Path,
    accept: &mut dyn FnMut(&CatalogEntry) -> Result<(), String>,
) -> Vec<Installed1> {
    let mut manifest = Manifest::load(models);
    let mut out = Vec::new();
    for p in paths {
        let r = (|| -> Result<Option<(String, String)>, DownloadError> {
            let hash = sha256_file(p)?;
            let found = catalog.models.iter().find_map(|e| {
                e.files.iter().find(|f| f.is_pinned() && f.sha256 == hash).map(|f| (e, f)).or_else(|| {
                    // The unpacked engine binary is accepted too.
                    (e.purpose == Purpose::Engine && e.other.get(BINARY_SHA256).and_then(toml::Value::as_str) == Some(hash.as_str()))
                        .then(|| e.files.first().map(|f| (e, f)))
                        .flatten()
                })
            });
            let Some((entry, f)) = found else { return Ok(None) };
            accept(entry).map_err(DownloadError::Refused)?;
            let dir = models.join(&entry.id);
            std::fs::create_dir_all(&dir)?;
            if entry.purpose == Purpose::Engine && !hash.eq_ignore_ascii_case(&f.sha256) {
                let dest = installed_path(models, entry, f);
                if let Some(d) = dest.parent() {
                    std::fs::create_dir_all(d)?;
                }
                let tmp = dest.with_extension("tmp");
                std::fs::copy(p, &tmp)?;
                make_executable(&tmp)?;
                #[expect(clippy::disallowed_methods, reason = "a copied engine, made executable, replaces the old one")]
                std::fs::rename(tmp, dest)?;
            } else {
                let part = dir.join(format!("{}.part", f.name));
                std::fs::copy(p, &part)?;
                place(entry, f, &part, models)?;
            }
            let m = manifest.models.entry(entry.id.clone()).or_default();
            m.files.insert(f.name.clone(), f.sha256.clone());
            if let Some(s) = stamp_of(&installed_path(models, entry, f)) {
                m.stamps.insert(f.name.clone(), s);
            }
            m.verified = now_ms();
            Ok(Some((entry.id.clone(), f.name.clone())))
        })();
        out.push(match r {
            Ok(Some((id, file))) => Installed1::Ok { id, file },
            Ok(None) => Installed1::Unknown { path: p.clone() },
            Err(e) => Installed1::Failed { path: p.clone(), error: e.to_string() },
        });
    }
    let _ = manifest.save(models);
    out
}

/// Delete a model's files (and any partial download) and forget it.
pub fn delete(models: &Path, id: &str) -> std::io::Result<()> {
    let dir = models.join(id);
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    let mut m = Manifest::load(models);
    if m.models.remove(id).is_some() {
        m.save(models)?;
    }
    Ok(())
}

/// Bytes of a partial download of `entry`, for "Paused at 42%".
pub fn partial_bytes(models: &Path, entry: &CatalogEntry) -> u64 {
    let m = Manifest::load(models);
    entry
        .files
        .iter()
        .map(|f| {
            let done = m.models.get(&entry.id).is_some_and(|i| i.files.get(&f.name) == Some(&f.sha256));
            if done { f.size } else { std::fs::metadata(models.join(&entry.id).join(format!("{}.part", f.name))).map_or(0, |x| x.len()) }
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirrors_keep_the_path() {
        let u = "https://huggingface.co/BAAI/bge-small-en-v1.5/resolve/abc/model.safetensors";
        assert_eq!(mirrored(u, ""), u);
        assert_eq!(
            mirrored(u, "https://models.example.org/"),
            "https://models.example.org/BAAI/bge-small-en-v1.5/resolve/abc/model.safetensors"
        );
        assert_eq!(host_of(u), "huggingface.co");
    }

    /// Model downloads are https
    /// only, redirects included (ureq checks `https_only` on every hop it
    /// follows); only a server on this computer may use http.
    #[test]
    fn model_downloads_are_https_only_except_on_this_computer() {
        for url in ["http://127.0.0.1:8080/m", "http://localhost/m", "HTTP://LOCALHOST:1/m", "http://[::1]:9/m"] {
            assert!(local_http(url), "{url}");
        }
        for url in [
            "https://huggingface.co/x",
            "http://mirror.lan/x",
            "http://127.0.0.1.example.org/x",
            "http://localhost.example.org/x",
            "http://127.0.0.1@evil.example/x",
            "http://[::1].evil/x",
            "http",
        ] {
            assert!(!local_http(url), "{url}");
        }
        // An http mirror elsewhere is refused before anything connects, with a
        // plain reason (`.invalid` never resolves; nothing is contacted).
        let d = Downloader::new("http://models.invalid");
        let dir = tempfile::tempdir().unwrap();
        let f = CatalogFile { name: "m".into(), url: "https://huggingface.co/a/b/resolve/c/m".into(), sha256: "a".repeat(64), size: 10 };
        let err = d.stream_to(&dir.path().join("m.part"), &f, &Control::new(), &mut |_| {}).unwrap_err();
        assert!(err.to_string().contains("https only"), "{err}");
        // The same rule refuses a redirect from https to http: ureq applies it
        // to each hop, as here to the first.
        let err = d.get("http://example.invalid/x").call().unwrap_err();
        assert!(matches!(err, ureq::Error::RequireHttpsOnly(_)), "{err}");
    }

    /// A server on this computer may redirect within this computer over
    /// http, but a redirect away from it must be https: one to plain http
    /// elsewhere is refused before anything connects.
    #[test]
    fn a_local_servers_redirect_away_must_be_https() {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::Builder::new()
            .name("quire-test-redirect".into())
            .spawn(move || {
                for reply in [
                    "HTTP/1.1 302 Found\r\nlocation: /moved\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_string(),
                    "HTTP/1.1 302 Found\r\nlocation: http://models.invalid/m\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_string(),
                ] {
                    let (mut s, _) = listener.accept().unwrap();
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut line = String::new();
                    while r.read_line(&mut line).is_ok_and(|n| n > 2) {
                        line.clear();
                    }
                    s.write_all(reply.as_bytes()).unwrap();
                }
            })
            .unwrap();
        let d = Downloader::new("");
        let err = d.call(&format!("http://127.0.0.1:{port}/m"), 0).unwrap_err();
        server.join().unwrap();
        assert!(err.to_string().contains("models.invalid isn't https"), "{err}");
        assert_eq!(redirect_target("http://127.0.0.1:8/a/b", "/c?d"), Some("http://127.0.0.1:8/c?d".into()));
        assert_eq!(redirect_target("http://127.0.0.1:8/a", "HTTPS://x/y"), Some("HTTPS://x/y".into()));
        assert_eq!(redirect_target("http://127.0.0.1:8/a", "//evil/x"), None);
        assert_eq!(redirect_target("http://127.0.0.1:8/a", "rel"), None);
    }

    /// A server that trickles bytes (never quiet long enough for
    /// the per-read limit) is given up on once the request has taken longer
    /// than its size allows; what arrived is kept for the next try.
    #[test]
    fn a_trickling_server_is_given_up_on_and_the_part_is_kept() {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::Builder::new()
            .name("quire-test-trickle".into())
            .spawn(move || {
                let (mut s, _) = listener.accept().unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                while r.read_line(&mut line).is_ok_and(|n| n > 2) {
                    line.clear();
                }
                s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 1000\r\n\r\n").unwrap();
                for _ in 0..20 {
                    if s.write_all(b"x").and_then(|()| s.flush()).is_err() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            })
            .unwrap();
        let mut d = Downloader::new("");
        // Nothing allowed beyond the bytes at 1 MB/s: 1,000 bytes may take 0 s.
        d.min_rate = 1 << 20;
        d.grace = Duration::ZERO;
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("m.part");
        let f = CatalogFile { name: "m".into(), url: format!("http://127.0.0.1:{port}/m"), sha256: "a".repeat(64), size: 1000 };
        let err = d.stream_to(&part, &f, &Control::new(), &mut |_| {}).unwrap_err();
        assert!(err.to_string().contains("too slow"), "{err}");
        let kept = std::fs::metadata(&part).unwrap().len();
        assert!((1..1000).contains(&kept), "kept {kept} bytes");
        server.join().unwrap();
        assert_eq!(time_allowed(1 << 30, MIN_RATE, GRACE), GRACE + Duration::from_secs(32 * 1024));
    }

    #[test]
    fn manifest_round_trips_and_keeps_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            Manifest::path(dir.path()),
            "format = 1\nfuture = true\n[models.x]\nverified = 5\nnote = \"kept\"\n[models.x.files]\na = \"00\"\n",
        )
        .unwrap();
        let mut m = Manifest::load(dir.path());
        assert_eq!(m.models["x"].verified, 5);
        m.save(dir.path()).unwrap();
        let text = std::fs::read_to_string(Manifest::path(dir.path())).unwrap();
        assert!(text.contains("future = true") && text.contains("note = \"kept\""), "{text}");
        std::fs::write(Manifest::path(dir.path()), "format = 9\n").unwrap();
        let mut newer = Manifest::load(dir.path());
        newer.models.insert("y".into(), Installed::default());
        newer.save(dir.path()).unwrap();
        assert_eq!(std::fs::read_to_string(Manifest::path(dir.path())).unwrap(), "format = 9\n", "a newer manifest is never rewritten");
    }
}
