// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![expect(
    clippy::disallowed_methods,
    reason = "Storage is the one place that renames notes, moves them to the trash and puts a written file in place"
)]
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime};

use quire_base::fs::{Options, Prepared, REPLACE_PATIENCE, is_busy, is_leftover, is_read_busy, retry_busy};
use quire_base::path::Rule;

use crate::changes::FileHash;
use crate::{NotePath, Result, VaultError, io_err};

#[cfg(unix)]
const NEW_NOTE_MODE: u32 = 0o644;
const TRASH: &str = ".trash";
const MOST_NAMES_TRIED_IN_THE_TRASH: usize = 10_000;
const LONGEST_FILE_NAME: usize = 255;
const FIRST_RETRY_WAIT: Duration = Duration::from_millis(5);
const LONGEST_RETRY_WAIT: Duration = Duration::from_millis(50);
const PREFIX_OF_WRITES_BY_OLDER_VERSIONS: &str = ".tmp";
const PRIVATE_UNTIL_ITS_MODE_IS_SET: Options = Options { owner_only: true, ..Options::EXISTING_FOLDER };
const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
pub(crate) const UNKNOWN_MTIME: u64 = 0;

pub(crate) fn without_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(UTF8_BOM).unwrap_or(bytes)
}

pub(crate) fn is_hidden(path: &str) -> bool {
    path.split('/').any(|seg| seg.starts_with('.') || seg == "node_modules")
}

pub(crate) fn is_write_in_flight(name: &str) -> bool {
    name.starts_with(PREFIX_OF_WRITES_BY_OLDER_VERSIONS) || is_leftover(name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStat {
    pub size: u64,
    pub mtime_ns: u64,
}

impl FileStat {
    pub fn nanos(t: SystemTime) -> u64 {
        t.duration_since(SystemTime::UNIX_EPOCH).map_or(UNKNOWN_MTIME, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
    }
}

pub trait Storage: Send + Sync {
    fn list(&self) -> Result<Vec<NotePath>>;
    fn list_stat(&self) -> Result<Vec<(NotePath, Option<FileStat>)>> {
        Ok(self.list()?.into_iter().map(|p| (p, None)).collect())
    }
    fn read_bytes(&self, path: &NotePath) -> Result<Vec<u8>>;
    fn hash_file(&self, path: &NotePath) -> Result<(FileHash, u64)> {
        let bytes = self.read_bytes(path)?;
        Ok((FileHash::of(&bytes), bytes.len() as u64))
    }
    fn write_bytes_atomic(&self, path: &NotePath, bytes: &[u8]) -> Result<()>;
    fn read(&self, path: &NotePath) -> Result<String> {
        Ok(decode(&self.read_bytes(path)?).into_owned())
    }
    fn write_atomic(&self, path: &NotePath, contents: &str) -> Result<()> {
        self.write_bytes_atomic(path, contents.as_bytes())
    }
    fn rename(&self, from: &NotePath, to: &NotePath) -> Result<()>;
    fn trash(&self, path: &NotePath) -> Result<()>;
    fn exists(&self, path: &NotePath) -> bool;
    fn modified(&self, path: &NotePath) -> Result<SystemTime>;
    fn absolute(&self, path: &NotePath) -> Option<PathBuf>;
    fn is_symlink(&self, path: &NotePath) -> bool {
        self.absolute(path).is_some_and(|abs| std::fs::symlink_metadata(abs).is_ok_and(|m| m.file_type().is_symlink()))
    }
    fn list_under(&self, folder: &str) -> Result<Vec<NotePath>>;
    fn remove(&self, path: &NotePath) -> Result<()>;
    fn append_line(&self, path: &NotePath, line: &str) -> Result<()> {
        let mut bytes = match self.read_bytes(path) {
            Ok(b) => b,
            Err(VaultError::NotFound(_)) => Vec::new(),
            Err(e) => return Err(e),
        };
        if !bytes.is_empty() && !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
        self.write_bytes_atomic(path, &bytes)
    }
    fn write_bytes_if(&self, path: &NotePath, still: &dyn Fn(Option<&[u8]>) -> bool, bytes: &[u8]) -> Result<bool> {
        if !still(read_if_exists(self, path)?.as_deref()) {
            return Ok(false);
        }
        self.write_bytes_atomic(path, bytes)?;
        Ok(true)
    }
    fn take_listing_notice(&self) -> Option<String> {
        None
    }
    fn has_folders_no_listing_can_open(&self) -> bool {
        false
    }
    fn set_locked_folders(&self, _folders: &[String]) {}
    fn trash_if(&self, path: &NotePath, still: &dyn Fn(Option<&[u8]>) -> bool) -> Result<bool> {
        if !still(read_if_exists(self, path)?.as_deref()) {
            return Ok(false);
        }
        self.trash(path)?;
        Ok(true)
    }
}

fn read_if_exists(s: &(impl Storage + ?Sized), path: &NotePath) -> Result<Option<Vec<u8>>> {
    match s.read_bytes(path) {
        Ok(b) => Ok(Some(b)),
        Err(VaultError::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) fn decode(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(without_bom(bytes))
}

static WRITES: Mutex<()> = Mutex::new(());

fn one_write_at_a_time() -> MutexGuard<'static, ()> {
    WRITES.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Default)]
struct Unopenable {
    told: std::collections::HashSet<String>,
    notice: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Walk {
    PathsOnly,
    WithSizeAndTime,
}

#[derive(Debug, Clone)]
pub struct LocalFs {
    root: PathBuf,
    locked: std::sync::Arc<RwLock<Vec<String>>>,
    unopenable: std::sync::Arc<Mutex<Unopenable>>,
}

impl LocalFs {
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        std::fs::create_dir_all(&root).map_err(io_err(root.display().to_string()))?;
        let root = root.canonicalize().map_err(io_err(root.display().to_string()))?;
        Ok(Self { root, locked: std::sync::Arc::default(), unopenable: std::sync::Arc::default() })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn abs(&self, p: &NotePath) -> Result<PathBuf> {
        if !Rule::InsideRoot.accepts(p.as_str()) {
            return Err(VaultError::InvalidName(p.to_string()));
        }
        Ok(self.root.join(p.as_str()))
    }

    fn walk(&self, dir: &Path, out: &mut Vec<NotePath>, vanished: &mut Vec<String>) -> Result<()> {
        let mut found = Vec::new();
        self.walk_stat(dir, Walk::PathsOnly, &mut found, vanished)?;
        out.extend(found.into_iter().map(|(p, _)| p));
        Ok(())
    }

    fn walk_stat(&self, dir: &Path, walk: Walk, out: &mut Vec<(NotePath, Option<FileStat>)>, vanished: &mut Vec<String>) -> Result<()> {
        let rel_of = |p: &Path| p.strip_prefix(&self.root).map_or_default(|r| r.to_string_lossy().replace('\\', "/"));
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) if dir != self.root && e.kind() == std::io::ErrorKind::NotFound => {
                vanished.push(rel_of(dir));
                return Ok(());
            }
            Err(e) => return Err(io_err(dir.display().to_string())(e)),
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(rel) = path.strip_prefix(&self.root) else {
                continue;
            };
            let rel = rel.to_string_lossy().replace('\\', "/");
            if is_hidden(&rel) {
                continue;
            }
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    vanished.push(rel);
                    continue;
                }
                Err(e) => return Err(io_err(rel)(e)),
            };
            #[expect(
                clippy::filetype_is_file,
                reason = "a symlinked note or folder is skipped, as the watcher and sync skip it: it could point outside the vault"
            )]
            if ft.is_dir() {
                self.walk_stat(&path, walk, out, vanished)?;
            } else if ft.is_file() {
                let st = if walk == Walk::WithSizeAndTime {
                    match entry.metadata() {
                        Ok(m) => Some(FileStat { size: m.len(), mtime_ns: m.modified().map_or(UNKNOWN_MTIME, FileStat::nanos) }),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            vanished.push(rel);
                            continue;
                        }
                        Err(e) => return Err(io_err(rel)(e)),
                    }
                } else {
                    None
                };
                out.push((NotePath::new(rel), st));
            }
        }
        Ok(())
    }

    fn prepare(&self, path: &NotePath, contents: &[u8]) -> Result<(PathBuf, Prepared)> {
        let abs = self.abs(path)?;
        self.no_plain_into_locked(path)?;
        let dir = abs.parent().unwrap_or(&self.root);
        std::fs::create_dir_all(dir).map_err(io_err(path.to_string()))?;
        let pending = Prepared::new(&abs, contents, PRIVATE_UNTIL_ITS_MODE_IS_SET).map_err(io_err(path.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&abs).map_or(NEW_NOTE_MODE, |m| m.permissions().mode());
            #[expect(
                clippy::let_underscore_must_use,
                reason = "best effort: the text is written either way, only with the temporary file's mode"
            )]
            let _ = std::fs::set_permissions(pending.path(), std::fs::Permissions::from_mode(mode));
        }
        Ok((abs, pending))
    }

    fn place(&self, path: &NotePath, abs: &Path, mut pending: Prepared, still: Option<&Still<'_>>) -> Result<bool> {
        retry_unlocked(|| {
            if let Some(still) = still {
                let now = match std::fs::read(abs) {
                    Ok(b) => Some(b),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                    Err(e) if is_read_busy(&e) => return Ok(Step::Busy(io_err(path.to_string())(e))),
                    Err(e) => return Err(io_err(path.to_string())(e)),
                };
                if !still(now.as_deref()) {
                    return Ok(Step::Done(false));
                }
            }
            self.no_plain_into_locked(path)?;
            match pending.try_place(abs) {
                Ok(()) => Ok(Step::Done(true)),
                Err(e) if is_busy(&e) => Ok(Step::Busy(io_err(path.to_string())(e))),
                Err(e) => Err(io_err(path.to_string())(e)),
            }
        })
    }

    fn tell_unopenable(&self, folders: &[String]) {
        let mut st = self.unopenable.lock().unwrap_or_else(PoisonError::into_inner);
        let new: Vec<&String> = folders.iter().filter(|f| !st.told.contains(*f)).collect();
        if !new.is_empty() {
            let names = new.iter().map(|f| format!("{f}/")).collect::<Vec<_>>().join(", ");
            st.notice = Some(format!(
                "Quire can't open {names} in this vault (a name this system can't use, such as one ending in a space or a dot, \
                 or a drive that isn't there), so the notes in it are left out. Rename it with another program, or move it out of the vault."
            ));
            st.told.extend(new.into_iter().cloned());
        }
    }

    fn no_plain_into_locked(&self, path: &NotePath) -> Result<()> {
        let known = self.locked.read().unwrap_or_else(PoisonError::into_inner);
        match crate::lock::refuses_plain(path.as_str(), |p| self.root.join(p).exists(), &known) {
            Some(f) => Err(VaultError::Locked(f.path)),
            None => Ok(()),
        }
    }

    fn move_to_trash(&self, path: &NotePath) -> Result<Step<()>> {
        let stamp = quire_base::dates::now_fmt("%Y%m%d-%H%M%S");
        match self.move_to_trash_stamped(path, &stamp) {
            Ok(()) => Ok(Step::Done(())),
            Err(e) if is_busy(&e) => Ok(Step::Busy(io_err(path.to_string())(e))),
            Err(e) => Err(io_err(path.to_string())(e)),
        }
    }

    fn move_to_trash_stamped(&self, path: &NotePath, stamp: &str) -> std::io::Result<()> {
        let src = self.abs(path).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e.to_string()))?;
        let dir = self.root.join(TRASH);
        std::fs::create_dir_all(&dir)?;
        let mut n = 1;
        let claimed = loop {
            let dest = dir.join(trash_name(stamp, path.file_name(), n));
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&dest) {
                Ok(_) => break dest,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < MOST_NAMES_TRIED_IN_THE_TRASH => n += 1,
                Err(e) => return Err(e),
            }
        };
        let r = std::fs::rename(&src, &claimed);
        if r.is_err() {
            #[expect(clippy::let_underscore_must_use, reason = "cleanup after a failed rename; the rename's error is returned")]
            let _ = std::fs::remove_file(&claimed);
        }
        r
    }

    fn case_only_rename(from: &Path, to: &Path) -> bool {
        let (Some(fd), Some(td), Some(fname), Some(tname)) = (from.parent(), to.parent(), from.file_name(), to.file_name()) else {
            return false;
        };
        let (fname, tname) = (fname.to_string_lossy(), tname.to_string_lossy());
        if fd != td || fname == tname || fname.to_lowercase() != tname.to_lowercase() {
            return false;
        }
        let Ok(entries) = std::fs::read_dir(td) else { return false };
        let names: Vec<String> = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.iter().any(|n| *n == fname) && !names.iter().any(|n| *n == tname)
    }
}

const LIST_TRIES: usize = 3;

fn stable_listing<T: Listed>(
    mut walk: impl FnMut(&mut Vec<String>) -> Result<Vec<T>>,
    mut unopenable: impl FnMut(&[String]),
) -> Result<Vec<T>> {
    let mut last: Option<(Vec<T>, Vec<String>)> = None;
    for _ in 0..LIST_TRIES {
        let mut vanished = Vec::new();
        let out = walk(&mut vanished)?;
        if vanished.is_empty() {
            return Ok(out);
        }
        vanished.sort();
        let can_never_be_opened = last.as_ref().is_some_and(|(o, v)| same_paths(o, &out) && *v == vanished);
        if can_never_be_opened {
            unopenable(&vanished);
            return Ok(out);
        }
        last = Some((out, vanished));
    }
    let names = last.map_or_default(|(_, v)| v.join(", "));
    Err(VaultError::Io {
        path: names.clone(),
        source: std::io::Error::other(format!(
            "folders kept being moved or deleted while the vault was listed ({names}); try again in a moment"
        )),
    })
}

trait Listed {
    fn path(&self) -> &NotePath;
}

impl Listed for NotePath {
    fn path(&self) -> &NotePath {
        self
    }
}

impl Listed for (NotePath, Option<FileStat>) {
    fn path(&self) -> &NotePath {
        &self.0
    }
}

fn same_paths<T: Listed>(a: &[T], b: &[T]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.path() == y.path())
}

fn trash_name(stamp: &str, name: &str, n: usize) -> String {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    let suffix = if n <= 1 { String::new() } else { format!(" ({n})") };
    let room = LONGEST_FILE_NAME.saturating_sub(stamp.len() + 1 + suffix.len() + ext.len());
    let mut cut = stem.len().min(room);
    while !stem.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{stamp} {}{suffix}{ext}", &stem[..cut])
}

type Still<'a> = dyn Fn(Option<&[u8]>) -> bool + 'a;

enum Step<T> {
    Done(T),
    Busy(VaultError),
}

fn retry_unlocked<T>(mut op: impl FnMut() -> Result<Step<T>>) -> Result<T> {
    let start = Instant::now();
    let mut wait = FIRST_RETRY_WAIT;
    loop {
        let step = {
            let _one = one_write_at_a_time();
            op()?
        };
        match step {
            Step::Done(t) => return Ok(t),
            Step::Busy(_) if start.elapsed() + wait <= REPLACE_PATIENCE => {
                std::thread::sleep(wait);
                wait = (wait * 2).min(LONGEST_RETRY_WAIT);
            }
            Step::Busy(e) => return Err(e),
        }
    }
}

impl Storage for LocalFs {
    fn set_locked_folders(&self, folders: &[String]) {
        *self.locked.write().unwrap_or_else(PoisonError::into_inner) = folders.to_vec();
    }

    fn list(&self) -> Result<Vec<NotePath>> {
        stable_listing(
            |vanished| {
                let mut out = Vec::new();
                self.walk(&self.root, &mut out, vanished)?;
                out.sort();
                Ok(out)
            },
            |folders| self.tell_unopenable(folders),
        )
    }

    fn list_stat(&self) -> Result<Vec<(NotePath, Option<FileStat>)>> {
        stable_listing(
            |vanished| {
                let mut out = Vec::new();
                self.walk_stat(&self.root, Walk::WithSizeAndTime, &mut out, vanished)?;
                out.sort_by(|a, b| a.0.cmp(&b.0));
                Ok(out)
            },
            |folders| self.tell_unopenable(folders),
        )
    }

    fn take_listing_notice(&self) -> Option<String> {
        self.unopenable.lock().unwrap_or_else(PoisonError::into_inner).notice.take()
    }

    fn has_folders_no_listing_can_open(&self) -> bool {
        !self.unopenable.lock().unwrap_or_else(PoisonError::into_inner).told.is_empty()
    }

    fn read_bytes(&self, path: &NotePath) -> Result<Vec<u8>> {
        let abs = self.abs(path)?;
        retry_busy(|| std::fs::read(&abs), REPLACE_PATIENCE, is_read_busy).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound { VaultError::NotFound(path.to_string()) } else { io_err(path.to_string())(e) }
        })
    }

    fn hash_file(&self, path: &NotePath) -> Result<(FileHash, u64)> {
        let abs = self.abs(path)?;
        retry_busy(|| std::fs::File::open(&abs).and_then(FileHash::of_reader), REPLACE_PATIENCE, is_read_busy).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound { VaultError::NotFound(path.to_string()) } else { io_err(path.to_string())(e) }
        })
    }

    fn write_bytes_atomic(&self, path: &NotePath, contents: &[u8]) -> Result<()> {
        let (abs, pending) = self.prepare(path, contents)?;
        self.place(path, &abs, pending, None).map(|_| ())
    }

    fn write_bytes_if(&self, path: &NotePath, still: &dyn Fn(Option<&[u8]>) -> bool, bytes: &[u8]) -> Result<bool> {
        let (abs, pending) = self.prepare(path, bytes)?;
        self.place(path, &abs, pending, Some(still))
    }

    fn trash_if(&self, path: &NotePath, still: &dyn Fn(Option<&[u8]>) -> bool) -> Result<bool> {
        let abs = self.abs(path)?;
        retry_unlocked(|| {
            let now = match std::fs::read(&abs) {
                Ok(b) => Some(b),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) if is_read_busy(&e) => return Ok(Step::Busy(io_err(path.to_string())(e))),
                Err(e) => return Err(io_err(path.to_string())(e)),
            };
            if !still(now.as_deref()) {
                return Ok(Step::Done(false));
            }
            Ok(match self.move_to_trash(path)? {
                Step::Done(()) => Step::Done(true),
                Step::Busy(e) => Step::Busy(e),
            })
        })
    }

    fn rename(&self, from: &NotePath, to: &NotePath) -> Result<()> {
        let (a, b) = (self.abs(from)?, self.abs(to)?);
        retry_unlocked(|| {
            self.no_plain_into_locked(to)?;
            if b.exists() && !Self::case_only_rename(&a, &b) {
                return Err(VaultError::Exists(to.to_string()));
            }
            if let Some(dir) = b.parent() {
                std::fs::create_dir_all(dir).map_err(io_err(to.to_string()))?;
            }
            match std::fs::rename(&a, &b) {
                Ok(()) => Ok(Step::Done(())),
                Err(e) if is_busy(&e) => Ok(Step::Busy(io_err(from.to_string())(e))),
                Err(e) => Err(io_err(from.to_string())(e)),
            }
        })
    }

    fn trash(&self, path: &NotePath) -> Result<()> {
        self.abs(path)?;
        retry_unlocked(|| self.move_to_trash(path))
    }

    fn exists(&self, path: &NotePath) -> bool {
        self.abs(path).is_ok_and(|p| p.exists())
    }

    fn modified(&self, path: &NotePath) -> Result<SystemTime> {
        let abs = self.abs(path)?;
        std::fs::metadata(&abs).and_then(|m| m.modified()).map_err(io_err(path.to_string()))
    }

    fn absolute(&self, path: &NotePath) -> Option<PathBuf> {
        self.abs(path).ok()
    }

    fn list_under(&self, folder: &str) -> Result<Vec<NotePath>> {
        let dir = self.abs(&NotePath::new(folder))?;
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(&dir) else { return Ok(out) };
        for e in entries.flatten() {
            #[expect(clippy::filetype_is_file, reason = "a symlinked note is skipped, as the vault listing skips it")]
            if e.file_type().is_ok_and(|t| t.is_file()) {
                out.push(NotePath::join(folder, &e.file_name().to_string_lossy()));
            }
        }
        out.sort();
        Ok(out)
    }

    fn remove(&self, path: &NotePath) -> Result<()> {
        let abs = self.abs(path)?;
        let _one = one_write_at_a_time();
        std::fs::remove_file(&abs).map_err(io_err(path.to_string()))
    }

    fn append_line(&self, path: &NotePath, line: &str) -> Result<()> {
        let abs = self.abs(path)?;
        self.no_plain_into_locked(path)?;
        if let Some(dir) = abs.parent() {
            std::fs::create_dir_all(dir).map_err(io_err(path.to_string()))?;
        }
        let mut f = std::fs::OpenOptions::new().create(true).append(true).read(true).open(&abs).map_err(io_err(path.to_string()))?;
        f.lock().map_err(io_err(path.to_string()))?;
        let mut buf = String::with_capacity(line.len() + 1);
        buf.push_str(line);
        buf.push('\n');
        let written = f.write_all(buf.as_bytes()).map_err(io_err(path.to_string()));
        #[expect(clippy::let_underscore_must_use, reason = "closing the file, next, releases the lock anyway")]
        let _ = f.unlock();
        written
    }
}

#[derive(Debug)]
pub struct SingleFile {
    local: LocalFs,
    name: NotePath,
    app_data: MemFs,
}

impl SingleFile {
    pub fn open(file: &Path) -> Result<Self> {
        let file = file.canonicalize().map_err(io_err(file.display().to_string()))?;
        if !file.is_file() {
            return Err(VaultError::NotFound(file.display().to_string()));
        }
        let (Some(dir), Some(name)) = (file.parent(), file.file_name()) else {
            return Err(VaultError::InvalidName(file.display().to_string()));
        };
        Ok(Self { local: LocalFs::new(dir)?, name: NotePath::new(name.to_string_lossy()), app_data: MemFs::new() })
    }

    pub fn note(&self) -> NotePath {
        self.name.clone()
    }

    pub fn folder(&self) -> &Path {
        self.local.root()
    }

    fn is_main(&self, p: &NotePath) -> bool {
        *p == self.name
    }

    fn is_app(p: &NotePath) -> bool {
        p.as_str().starts_with('.')
    }

    fn on_disk(&self, p: &NotePath) -> bool {
        self.is_main(p) || !Self::is_app(p)
    }

    fn refuse(p: &NotePath, what: &str) -> VaultError {
        VaultError::Io {
            path: p.to_string(),
            source: std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("this file is open on its own, outside a vault, so Quire can't {what}; open its folder as a vault to do that"),
            ),
        }
    }
}

impl Storage for SingleFile {
    fn list(&self) -> Result<Vec<NotePath>> {
        Ok(if self.local.exists(&self.name) { vec![self.name.clone()] } else { Vec::new() })
    }

    fn list_stat(&self) -> Result<Vec<(NotePath, Option<FileStat>)>> {
        let abs = self.local.abs(&self.name)?;
        match std::fs::metadata(&abs) {
            Ok(m) => Ok(vec![(
                self.name.clone(),
                Some(FileStat { size: m.len(), mtime_ns: m.modified().map_or(UNKNOWN_MTIME, FileStat::nanos) }),
            )]),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(io_err(self.name.to_string())(e)),
        }
    }

    fn read_bytes(&self, path: &NotePath) -> Result<Vec<u8>> {
        if self.is_main(path) {
            return self.local.read_bytes(path);
        }
        match self.app_data.read_bytes(path) {
            Err(VaultError::NotFound(_)) if self.on_disk(path) => self.local.read_bytes(path),
            r => r,
        }
    }

    fn write_bytes_atomic(&self, path: &NotePath, contents: &[u8]) -> Result<()> {
        if self.is_main(path) {
            self.local.write_bytes_atomic(path, contents)
        } else if Self::is_app(path) {
            self.app_data.write_bytes_atomic(path, contents)
        } else {
            Err(Self::refuse(path, "make other files"))
        }
    }

    fn write_bytes_if(&self, path: &NotePath, still: &dyn Fn(Option<&[u8]>) -> bool, bytes: &[u8]) -> Result<bool> {
        if self.is_main(path) {
            self.local.write_bytes_if(path, still, bytes)
        } else if Self::is_app(path) {
            self.app_data.write_bytes_if(path, still, bytes)
        } else {
            Err(Self::refuse(path, "make other files"))
        }
    }

    fn rename(&self, from: &NotePath, to: &NotePath) -> Result<()> {
        if Self::is_app(from) && Self::is_app(to) { self.app_data.rename(from, to) } else { Err(Self::refuse(from, "rename or move it")) }
    }

    fn trash(&self, path: &NotePath) -> Result<()> {
        if Self::is_app(path) { self.app_data.trash(path) } else { Err(Self::refuse(path, "delete it")) }
    }

    fn exists(&self, path: &NotePath) -> bool {
        self.app_data.exists(path) || (self.on_disk(path) && self.local.exists(path))
    }

    fn modified(&self, path: &NotePath) -> Result<SystemTime> {
        if self.on_disk(path) { self.local.modified(path) } else { self.app_data.modified(path) }
    }

    fn absolute(&self, path: &NotePath) -> Option<PathBuf> {
        self.on_disk(path).then(|| self.local.absolute(path)).flatten()
    }

    fn list_under(&self, folder: &str) -> Result<Vec<NotePath>> {
        if folder.starts_with('.') { self.app_data.list_under(folder) } else { Ok(Vec::new()) }
    }

    fn remove(&self, path: &NotePath) -> Result<()> {
        if Self::is_app(path) { self.app_data.remove(path) } else { Err(Self::refuse(path, "delete files")) }
    }

    fn append_line(&self, path: &NotePath, line: &str) -> Result<()> {
        if Self::is_app(path) { self.app_data.append_line(path, line) } else { Err(Self::refuse(path, "write to other files")) }
    }
}

#[derive(Debug, Default)]
pub struct MemFs {
    files: RwLock<BTreeMap<NotePath, (Vec<u8>, SystemTime)>>,
    trashed: RwLock<Vec<NotePath>>,
    locked: RwLock<Vec<String>>,
}

impl MemFs {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_files<'a>(files: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let fs = Self::new();
        for (p, c) in files {
            fs.write_atomic(&NotePath::new(p), c).expect("memfs write");
        }
        fs
    }

    pub fn list_all(&self) -> Vec<NotePath> {
        self.files.read().expect("lock").keys().cloned().collect()
    }

    pub fn trashed(&self) -> Vec<NotePath> {
        self.trashed.read().expect("lock").clone()
    }
}

fn mem_no_plain_into_locked(files: &BTreeMap<NotePath, (Vec<u8>, SystemTime)>, known: &[String], path: &NotePath) -> Result<()> {
    match crate::lock::refuses_plain(path.as_str(), |p| files.contains_key(&NotePath::new(p)), known) {
        Some(f) => Err(VaultError::Locked(f.path)),
        None => Ok(()),
    }
}

impl MemFs {
    fn known(&self) -> Vec<String> {
        self.locked.read().expect("lock").clone()
    }
}

impl Storage for MemFs {
    fn set_locked_folders(&self, folders: &[String]) {
        *self.locked.write().expect("lock") = folders.to_vec();
    }

    fn list(&self) -> Result<Vec<NotePath>> {
        Ok(self.files.read().expect("lock").keys().filter(|p| !is_hidden(p.as_str())).cloned().collect())
    }

    fn list_stat(&self) -> Result<Vec<(NotePath, Option<FileStat>)>> {
        let files = self.files.read().expect("lock");
        Ok(files
            .iter()
            .filter(|(p, _)| !is_hidden(p.as_str()))
            .map(|(p, (bytes, t))| (p.clone(), Some(FileStat { size: bytes.len() as u64, mtime_ns: FileStat::nanos(*t) })))
            .collect())
    }

    fn read_bytes(&self, path: &NotePath) -> Result<Vec<u8>> {
        self.files.read().expect("lock").get(path).map(|(c, _)| c.clone()).ok_or_else(|| VaultError::NotFound(path.to_string()))
    }

    fn write_bytes_atomic(&self, path: &NotePath, contents: &[u8]) -> Result<()> {
        let mut files = self.files.write().expect("lock");
        mem_no_plain_into_locked(&files, &self.known(), path)?;
        files.insert(path.clone(), (contents.to_vec(), SystemTime::now()));
        Ok(())
    }

    fn write_bytes_if(&self, path: &NotePath, still: &dyn Fn(Option<&[u8]>) -> bool, bytes: &[u8]) -> Result<bool> {
        let mut files = self.files.write().expect("lock");
        mem_no_plain_into_locked(&files, &self.known(), path)?;
        if !still(files.get(path).map(|(c, _)| c.as_slice())) {
            return Ok(false);
        }
        files.insert(path.clone(), (bytes.to_vec(), SystemTime::now()));
        Ok(true)
    }

    fn trash_if(&self, path: &NotePath, still: &dyn Fn(Option<&[u8]>) -> bool) -> Result<bool> {
        let mut files = self.files.write().expect("lock");
        if !still(files.get(path).map(|(c, _)| c.as_slice())) {
            return Ok(false);
        }
        files.remove(path).ok_or_else(|| VaultError::NotFound(path.to_string()))?;
        self.trashed.write().expect("lock").push(path.clone());
        Ok(true)
    }

    fn rename(&self, from: &NotePath, to: &NotePath) -> Result<()> {
        let mut files = self.files.write().expect("lock");
        mem_no_plain_into_locked(&files, &self.known(), to)?;
        if files.contains_key(to) {
            return Err(VaultError::Exists(to.to_string()));
        }
        let v = files.remove(from).ok_or_else(|| VaultError::NotFound(from.to_string()))?;
        files.insert(to.clone(), v);
        Ok(())
    }

    fn trash(&self, path: &NotePath) -> Result<()> {
        self.files.write().expect("lock").remove(path).ok_or_else(|| VaultError::NotFound(path.to_string()))?;
        self.trashed.write().expect("lock").push(path.clone());
        Ok(())
    }

    fn exists(&self, path: &NotePath) -> bool {
        self.files.read().expect("lock").contains_key(path)
    }

    fn modified(&self, path: &NotePath) -> Result<SystemTime> {
        self.files.read().expect("lock").get(path).map(|(_, t)| *t).ok_or_else(|| VaultError::NotFound(path.to_string()))
    }

    fn absolute(&self, _path: &NotePath) -> Option<PathBuf> {
        None
    }

    fn list_under(&self, folder: &str) -> Result<Vec<NotePath>> {
        let prefix = format!("{}/", folder.trim_end_matches('/'));
        Ok(self
            .files
            .read()
            .expect("lock")
            .keys()
            .filter(|p| p.as_str().strip_prefix(&prefix).is_some_and(|rest| !rest.contains('/')))
            .cloned()
            .collect())
    }

    fn remove(&self, path: &NotePath) -> Result<()> {
        self.files.write().expect("lock").remove(path).map(|_| ()).ok_or_else(|| VaultError::NotFound(path.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_fs_refuses_drive_and_rooted_paths() {
        let dir = tempfile::tempdir().unwrap();
        let fs = LocalFs::new(dir.path()).unwrap();
        for p in ["C:/Users/me/Startup/x.cmd", "c:x.md", "C:\\x.md"] {
            assert!(fs.absolute(&NotePath::new(p)).is_none(), "{p}");
            assert!(fs.write_atomic(&NotePath::new(p), "x").is_err(), "{p}");
        }
        for p in ["\\\\server\\share\\x.md", "/etc/x.md"] {
            assert!(fs.absolute(&NotePath::new(p)).unwrap().starts_with(fs.root()), "read as a path inside the vault: {p}");
        }
        assert!(quire_base::path::leaves_root("/etc/passwd") && quire_base::path::leaves_root("\\x"));
        assert!(!quire_base::path::leaves_root("Meeting: notes.md") && !quire_base::path::leaves_root("a/C:/x.md"));
        assert!(fs.absolute(&NotePath::new("Meeting: notes.md")).is_some());
    }

    #[test]
    fn local_fs_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let fs = LocalFs::new(dir.path()).unwrap();
        let p = NotePath::new("a/b/Note.md");
        fs.write_atomic(&p, "hello").unwrap();
        fs.write_atomic(&NotePath::new(".git/config"), "x").unwrap();
        assert_eq!(fs.read(&p).unwrap(), "hello");
        assert_eq!(fs.list().unwrap(), vec![p.clone()]);
        let q = NotePath::new("Renamed.md");
        fs.rename(&p, &q).unwrap();
        assert!(!fs.exists(&p) && fs.exists(&q));
        fs.trash(&q).unwrap();
        assert_eq!(fs.list().unwrap(), []);
        assert!(fs.read(&NotePath::new("../escape.md")).is_err());
        let log = NotePath::new(".quire/agent/log.jsonl");
        fs.append_line(&log, "{\"v\":1}").unwrap();
        fs.append_line(&log, "{\"v\":2}").unwrap();
        assert_eq!(fs.read(&log).unwrap(), "{\"v\":1}\n{\"v\":2}\n");
        let mem = MemFs::new();
        mem.append_line(&log, "a").unwrap();
        mem.append_line(&log, "b").unwrap();
        assert_eq!(mem.read(&log).unwrap(), "a\nb\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let p = NotePath::new("perm.md");
            fs.write_atomic(&p, "a").unwrap();
            let abs = fs.absolute(&p).unwrap();
            assert_eq!(std::fs::metadata(&abs).unwrap().permissions().mode() & 0o777, 0o644);
            std::fs::set_permissions(&abs, std::fs::Permissions::from_mode(0o640)).unwrap();
            fs.write_atomic(&p, "b").unwrap();
            assert_eq!(std::fs::metadata(&abs).unwrap().permissions().mode() & 0o777, 0o640);
        }
    }

    #[test]
    fn writes_that_check_first_never_overwrite_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let local = LocalFs::new(dir.path()).unwrap();
        let mem = MemFs::new();
        for fs in [&local as &dyn Storage, &mem] {
            let p = NotePath::new("Plan.md");
            let is = |want: &'static str| move |now: Option<&[u8]>| now == Some(want.as_bytes());
            assert!(fs.write_bytes_if(&p, &|now| now.is_none(), b"one").unwrap());
            assert!(!fs.write_bytes_if(&p, &|now| now.is_none(), b"two").unwrap());
            assert!(fs.write_bytes_if(&p, &is("one"), b"two").unwrap());
            assert!(!fs.write_bytes_if(&p, &is("one"), b"three").unwrap());
            assert_eq!(fs.read(&p).unwrap(), "two");
            assert!(!fs.trash_if(&p, &is("one")).unwrap());
            assert!(fs.trash_if(&p, &is("two")).unwrap());
            assert!(!fs.exists(&p));
        }
    }

    #[test]
    fn no_line_is_lost_when_many_threads_check_then_write() {
        let dir = tempfile::tempdir().unwrap();
        let fs = std::sync::Arc::new(LocalFs::new(dir.path()).unwrap());
        let p = NotePath::new("Log.md");
        fs.write_atomic(&p, "").unwrap();
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let (fs, p) = (std::sync::Arc::clone(&fs), p.clone());
                std::thread::spawn(move || {
                    for j in 0..10 {
                        loop {
                            let now = fs.read_bytes(&p).unwrap();
                            let mut next = now.clone();
                            next.extend_from_slice(format!("{i}-{j}\n").as_bytes());
                            if fs.write_bytes_if(&p, &|cur| cur == Some(now.as_slice()), &next).unwrap() {
                                break;
                            }
                        }
                        fs.write_atomic(&NotePath::new(format!("other {i}.md").as_str()), "x").unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(fs.read(&p).unwrap().lines().count(), 80);
    }

    fn trash_of(root: &Path) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = std::fs::read_dir(root.join(".trash"))
            .unwrap()
            .flatten()
            .map(|e| (e.file_name().to_string_lossy().into_owned(), std::fs::read_to_string(e.path()).unwrap()))
            .collect();
        v.sort();
        v
    }

    #[test]
    fn the_trash_never_replaces_a_file_trashed_in_the_same_second() {
        let dir = tempfile::tempdir().unwrap();
        let fs = LocalFs::new(dir.path()).unwrap();
        fs.write_atomic(&NotePath::new("A/notes.md"), "from A").unwrap();
        fs.write_atomic(&NotePath::new("B/notes.md"), "from B").unwrap();
        fs.move_to_trash_stamped(&NotePath::new("A/notes.md"), "20261116-120000").unwrap();
        fs.move_to_trash_stamped(&NotePath::new("B/notes.md"), "20261116-120000").unwrap();
        assert_eq!(
            trash_of(fs.root()),
            [
                ("20261116-120000 notes (2).md".to_string(), "from B".to_string()),
                ("20261116-120000 notes.md".to_string(), "from A".to_string())
            ]
        );
        for i in 0..40 {
            let p = NotePath::new(format!("F{i}/README").as_str());
            fs.write_atomic(&p, &format!("readme {i}")).unwrap();
            fs.trash(&p).unwrap();
        }
        let all = trash_of(fs.root());
        assert_eq!(all.len(), 42, "{all:?}");
        for i in 0..40 {
            assert!(all.iter().any(|(_, t)| *t == format!("readme {i}")), "readme {i}: {all:?}");
        }
        assert!(fs.trash(&NotePath::new("missing.md")).is_err());
        assert_eq!(trash_of(fs.root()).len(), 42, "the name claimed for it is given back");
        assert_eq!(trash_name("s", "README", 3), "s README (3)");
        assert_eq!(trash_name("s", ".env", 2), "s .env (2)");
    }

    #[test]
    fn a_note_with_a_very_long_name_still_goes_to_the_trash() {
        let dir = tempfile::tempdir().unwrap();
        let fs = LocalFs::new(dir.path()).unwrap();
        let (a, b) = (format!("{}a.md", "n".repeat(240)), format!("{}b.md", "n".repeat(240)));
        for (p, t) in [(&a, "first"), (&b, "second")] {
            fs.write_atomic(&NotePath::new(p.as_str()), t).unwrap();
            fs.trash(&NotePath::new(p.as_str())).unwrap();
        }
        let all = trash_of(fs.root());
        assert_eq!(all.len(), 2, "{all:?}");
        assert!(all.iter().all(|(n, _)| n.len() <= 255 && Path::new(n).extension().is_some_and(|e| e == "md")), "{all:?}");
        assert!(all.iter().any(|(_, t)| t == "first") && all.iter().any(|(_, t)| t == "second"));
        let wide = trash_name("20261116-120000", &format!("{}.md", "語".repeat(90)), 7);
        assert!(wide.len() <= 255 && wide.ends_with(" (7).md"), "{wide}");
    }

    #[test]
    fn the_trash_is_safe_from_several_writers_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b] = [(); 2].map(|()| LocalFs::new(dir.path()).unwrap());
        for i in 0..20 {
            a.write_atomic(&NotePath::new(format!("a{i}/x.md").as_str()), &format!("a{i}")).unwrap();
            b.write_atomic(&NotePath::new(format!("b{i}/x.md").as_str()), &format!("b{i}")).unwrap();
        }
        let t = {
            let a = a.clone();
            std::thread::spawn(move || {
                for i in 0..20 {
                    a.move_to_trash_stamped(&NotePath::new(format!("a{i}/x.md").as_str()), "same").unwrap();
                }
            })
        };
        for i in 0..20 {
            b.move_to_trash_stamped(&NotePath::new(format!("b{i}/x.md").as_str()), "same").unwrap();
        }
        t.join().unwrap();
        let mut texts: Vec<String> = trash_of(a.root()).into_iter().map(|(_, t)| t).collect();
        texts.sort();
        assert_eq!(texts.len(), 40);
        texts.dedup();
        assert_eq!(texts.len(), 40);
    }

    #[test]
    fn a_blocked_write_waits_without_the_write_lock_and_within_one_bound() {
        let free_while_waiting = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let t = {
            let (free, stop) = (std::sync::Arc::clone(&free_while_waiting), std::sync::Arc::clone(&stop));
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                    if WRITES.try_lock().is_ok() {
                        free.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            })
        };
        let start = Instant::now();
        let r: Result<()> = retry_unlocked(|| {
            assert!(WRITES.try_lock().is_err(), "held for each try");
            Ok(Step::Busy(VaultError::NotFound("blocked".into())))
        });
        let took = start.elapsed();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        t.join().unwrap();
        assert!(r.is_err());
        let wide_enough_for_a_ci_runner_that_oversleeps = REPLACE_PATIENCE * 3;
        assert!(
            took >= Duration::from_millis(200) && took < wide_enough_for_a_ci_runner_that_oversleeps,
            "one bound, not one per try: {took:?}"
        );
        assert!(free_while_waiting.load(std::sync::atomic::Ordering::SeqCst) > 5, "the lock was free while waiting");
        let (access_denied, sharing_violation) = (std::io::Error::from_raw_os_error(5), std::io::Error::from_raw_os_error(32));
        assert!(!is_read_busy(&access_denied));
        assert_eq!(is_read_busy(&sharing_violation), cfg!(windows));
    }

    #[test]
    fn a_write_that_a_crash_stops_leaves_a_name_the_sweep_and_history_know() {
        let dir = tempfile::tempdir().unwrap();
        let fs = LocalFs::new(dir.path()).unwrap();
        let (_, pending) = fs.prepare(&NotePath::new("Work/Note.md"), b"half").unwrap();
        let name = pending.path().file_name().unwrap().to_string_lossy().into_owned();
        assert!(is_leftover(&name) && is_write_in_flight(&name) && is_hidden(&name), "{name}");
        assert!(is_write_in_flight(".tmpAb12Cd"), "one an older version left");
        assert!(!is_write_in_flight("1793000000000.md.gz") && !is_write_in_flight("1793000000000.prov.json"));
        assert_eq!(fs.list().unwrap(), []);
    }

    #[test]
    fn a_failed_replace_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let a_folder_no_file_can_replace = dir.path().join("dest");
        std::fs::create_dir_all(a_folder_no_file_can_replace.join("inside")).unwrap();
        let mut tmp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        tmp.write_all(b"x").unwrap();
        assert!(crate::replace_file(tmp, &a_folder_no_file_can_replace).is_err());
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(names, ["dest"], "{names:?}");
        let fs = LocalFs::new(dir.path().join("v")).unwrap();
        let p = NotePath::new("A.md");
        fs.write_atomic(&p, "one").unwrap();
        assert!(!fs.write_bytes_if(&p, &|now| now.is_none(), b"two").unwrap());
        let names: Vec<_> = std::fs::read_dir(fs.root()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(names, ["A.md"], "a failed check drops its prepared file: {names:?}");
    }

    #[cfg(windows)]
    #[test]
    fn replacing_a_file_that_is_open_for_reading() {
        use std::os::windows::fs::OpenOptionsExt;
        const SHARE_READ_BUT_NOT_DELETE: u32 = 1;
        let dir = tempfile::tempdir().unwrap();
        let fs = LocalFs::new(dir.path()).unwrap();
        let p = NotePath::new("Open.md");
        fs.write_atomic(&p, "one").unwrap();
        let abs = fs.absolute(&p).unwrap();
        let held = std::fs::File::open(&abs).unwrap();
        fs.write_atomic(&p, "two").unwrap();
        drop(held);
        assert_eq!(fs.read(&p).unwrap(), "two");
        let held = std::fs::OpenOptions::new().read(true).share_mode(SHARE_READ_BUT_NOT_DELETE).open(&abs).unwrap();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(held);
        });
        fs.write_atomic(&p, "three").unwrap();
        t.join().unwrap();
        assert_eq!(fs.read(&p).unwrap(), "three");
        let held = std::fs::OpenOptions::new().read(true).share_mode(SHARE_READ_BUT_NOT_DELETE).open(&abs).unwrap();
        let start = Instant::now();
        assert!(fs.write_atomic(&p, "four").is_err());
        assert!(start.elapsed() < Duration::from_secs(2));
        drop(held);
        assert_eq!(fs.read(&p).unwrap(), "three");
        let names: Vec<_> = std::fs::read_dir(fs.root()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(names, ["Open.md"], "{names:?}");
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn a_case_only_rename_works_where_case_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let fs = LocalFs::new(dir.path()).unwrap();
        let (a, b) = (NotePath::new("meeting.md"), NotePath::new("Meeting.md"));
        fs.write_atomic(&a, "x").unwrap();
        fs.write_atomic(&NotePath::new("other.md"), "y").unwrap();
        fs.rename(&a, &b).unwrap();
        assert_eq!(fs.list().unwrap(), [b.clone(), NotePath::new("other.md")]);
        assert!(
            matches!(fs.rename(&NotePath::new("other.md"), &NotePath::new("MEETING.md")), Err(VaultError::Exists(_))),
            "another file has that name"
        );
    }

    #[test]
    fn case_only_renames_are_told_from_name_clashes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("meeting.md"), "x").unwrap();
        let (a, b) = (dir.path().join("meeting.md"), dir.path().join("Meeting.md"));
        assert_eq!(
            LocalFs::case_only_rename(&a, &b),
            !std::fs::read_dir(dir.path()).unwrap().flatten().any(|e| e.file_name() == "Meeting.md")
        );
        assert!(!LocalFs::case_only_rename(&a, &dir.path().join("Other.md")));
        assert!(!LocalFs::case_only_rename(&a, &a));
    }

    #[test]
    fn list_stat_lists_what_list_lists_with_sizes_and_times() {
        struct WithoutItsOwnListStat(MemFs);
        impl Storage for WithoutItsOwnListStat {
            fn list(&self) -> Result<Vec<NotePath>> {
                self.0.list()
            }
            fn read_bytes(&self, path: &NotePath) -> Result<Vec<u8>> {
                self.0.read_bytes(path)
            }
            fn write_bytes_atomic(&self, path: &NotePath, bytes: &[u8]) -> Result<()> {
                self.0.write_bytes_atomic(path, bytes)
            }
            fn rename(&self, from: &NotePath, to: &NotePath) -> Result<()> {
                self.0.rename(from, to)
            }
            fn trash(&self, path: &NotePath) -> Result<()> {
                self.0.trash(path)
            }
            fn exists(&self, path: &NotePath) -> bool {
                self.0.exists(path)
            }
            fn modified(&self, path: &NotePath) -> Result<SystemTime> {
                self.0.modified(path)
            }
            fn absolute(&self, _: &NotePath) -> Option<PathBuf> {
                None
            }
            fn list_under(&self, folder: &str) -> Result<Vec<NotePath>> {
                self.0.list_under(folder)
            }
            fn remove(&self, path: &NotePath) -> Result<()> {
                self.0.remove(path)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let fs = LocalFs::new(dir.path()).unwrap();
        for (p, c) in [("a.md", "one"), ("Projects/b.md", "three"), (".quire/x.json", "{}"), ("Projects/.git/y", "z")] {
            fs.write_atomic(&NotePath::new(p), c).unwrap();
        }
        let listed = fs.list_stat().unwrap();
        assert_eq!(listed.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>(), fs.list().unwrap());
        for (p, st) in &listed {
            let m = std::fs::metadata(dir.path().join(p.as_str())).unwrap();
            assert_eq!(*st, Some(FileStat { size: m.len(), mtime_ns: FileStat::nanos(m.modified().unwrap()) }), "{p}");
        }
        let mem = MemFs::with_files([("a.md", "one"), (".quire/x.json", "{}")]);
        let got = mem.list_stat().unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1.map(|s| s.size), Some(3));
        assert_eq!(WithoutItsOwnListStat(mem).list_stat().unwrap(), [(NotePath::new("a.md"), None)]);
        let single = SingleFile::open(&dir.path().join("a.md")).unwrap();
        let got = single.list_stat().unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1.map(|s| s.size), Some(3));
    }

    #[test]
    fn a_listing_that_lost_a_folder_is_retried_then_refused() {
        let dir = tempfile::tempdir().unwrap();
        let fs = LocalFs::new(dir.path().join("v")).unwrap();
        fs.write_atomic(&NotePath::new("Keep/a.md"), "a").unwrap();
        let (mut out, mut vanished) = (Vec::new(), Vec::new());
        fs.walk(&fs.root().join("Gone"), &mut out, &mut vanished).unwrap();
        assert_eq!((out.len(), vanished), (0, vec!["Gone".to_string()]), "a folder gone mid-listing is noticed");
        let none = |_: &[String]| panic!("not an unopenable folder");
        let mut tries = 0;
        let got = stable_listing(
            |v| {
                tries += 1;
                if tries == 1 {
                    v.push("Work".into());
                }
                Ok(if tries == 1 { vec![] } else { vec![NotePath::new("Projects/a.md")] })
            },
            none,
        );
        assert_eq!((got.unwrap(), tries), (vec![NotePath::new("Projects/a.md")], 2), "the second walk sees the new name");
        let mut tries = 0;
        let got = stable_listing(
            |v| {
                tries += 1;
                v.push(format!("Work {tries}"));
                Ok(Vec::<NotePath>::new())
            },
            none,
        );
        assert!(tries == LIST_TRIES && got.as_ref().is_err_and(|e| e.to_string().contains("Work 3")), "never a short listing: {got:?}");
        let mut told = Vec::new();
        let got = stable_listing(
            |v| {
                v.push("Bad. ".into());
                Ok(vec![NotePath::new("Keep/a.md")])
            },
            |f| told.extend_from_slice(f),
        );
        assert_eq!((got.unwrap(), told), (vec![NotePath::new("Keep/a.md")], vec!["Bad. ".to_string()]), "left out, and told");
        assert_eq!(fs.list().unwrap(), [NotePath::new("Keep/a.md")]);
        assert!(fs.take_listing_notice().is_none());
        assert!(!fs.has_folders_no_listing_can_open());
        fs.tell_unopenable(&["Bad. ".into()]);
        assert!(fs.take_listing_notice().is_some() && fs.has_folders_no_listing_can_open(), "known after the notice was taken too");
        std::fs::remove_dir_all(fs.root()).unwrap();
        assert!(fs.list().is_err(), "the root itself must be readable");
    }
}
