// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![expect(clippy::disallowed_methods, reason = "this module is the one place that renames a file into place")]

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const REPLACE_PATIENCE: Duration = Duration::from_millis(300);
const FIRST_RETRY_WAIT: Duration = Duration::from_millis(5);
const LONGEST_RETRY_WAIT: Duration = Duration::from_millis(50);

const WINDOWS_ACCESS_DENIED: i32 = 5;
const WINDOWS_SHARING_VIOLATION: i32 = 32;
const WINDOWS_LOCK_VIOLATION: i32 = 33;

#[cfg(unix)]
const MODE_OWNER_ONLY: u32 = 0o600;
#[cfg(unix)]
const MODE_LEFT_TO_THE_UMASK: u32 = 0o666;

const LONGEST_FILE_NAME: usize = 255;
const TMP_TAG_BYTES: usize = 8;
const TMP_TAG_HEX_DIGITS: usize = TMP_TAG_BYTES * 2;
const TMP_EXTENSION: &str = ".tmp";
const LONGEST_TMP_BASE: usize = LONGEST_FILE_NAME - ".".len() - ".".len() - TMP_TAG_HEX_DIGITS - TMP_EXTENSION.len();
const TMP_NAME_CLASHES_RETRIED: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    pub survives_power_cut: bool,
    pub owner_only: bool,
    pub create_folder: bool,
}

impl Options {
    pub const STATE: Self = Self { survives_power_cut: true, owner_only: false, create_folder: true };
    pub const SECRET: Self = Self { survives_power_cut: true, owner_only: true, create_folder: true };
    pub const EXISTING_FOLDER: Self = Self { survives_power_cut: true, owner_only: false, create_folder: false };

    #[must_use]
    pub const fn lazy(self) -> Self {
        Self { survives_power_cut: false, ..self }
    }
}

pub fn write_atomic(path: &Path, bytes: &[u8], opts: Options) -> std::io::Result<()> {
    Prepared::new(path, bytes, opts)?.place(path)
}

pub fn write_atomic_parts(path: &Path, parts: &[&[u8]], opts: Options) -> std::io::Result<()> {
    Prepared::from_parts(path, parts, opts)?.place(path)
}

pub fn can_write_in(folder: &Path) -> bool {
    tempfile::tempfile_in(folder).is_ok()
}

pub fn write_new_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(MODE_OWNER_ONLY);
    }
    let mut f = opts.open(path)?;
    let written = f.write_all(bytes).and_then(|()| f.sync_all());
    if written.is_err() {
        drop(f);
        let _ = fs::remove_file(path);
    }
    written
}

pub fn replace_file(tmp: tempfile::NamedTempFile, dest: &Path) -> std::io::Result<()> {
    Prepared::adopt(tmp)?.place(dest)
}

#[derive(Debug)]
pub struct Prepared {
    path: PathBuf,
    sync_folder: bool,
    placed: bool,
}

impl Prepared {
    pub fn new(dest: &Path, bytes: &[u8], opts: Options) -> std::io::Result<Self> {
        Self::from_parts(dest, &[bytes], opts)
    }

    pub fn from_parts(dest: &Path, parts: &[&[u8]], opts: Options) -> std::io::Result<Self> {
        let dir = folder_of(dest);
        if opts.create_folder {
            fs::create_dir_all(dir)?;
        }
        let name = dest.file_name().map_or_default(|n| n.to_string_lossy().into_owned());
        let name = cut_at_char_boundary(&name, LONGEST_TMP_BASE);
        let mut tries = 0;
        let (path, mut file) = loop {
            let tag = tmp_tag();
            let path = dir.join(format!(".{name}.{}{TMP_EXTENSION}", crate::enc::hex(&tag)));
            let mut o = OpenOptions::new();
            o.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(if opts.owner_only { MODE_OWNER_ONLY } else { MODE_LEFT_TO_THE_UMASK });
            }
            match o.open(&path) {
                Ok(f) => break (path, f),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < TMP_NAME_CLASHES_RETRIED => tries += 1,
                Err(e) => return Err(e),
            }
        };
        let removed_on_drop = Self { path, sync_folder: opts.survives_power_cut, placed: false };
        for part in parts {
            file.write_all(part)?;
        }
        if opts.survives_power_cut {
            file.sync_all()?;
        }
        Ok(removed_on_drop)
    }

    pub fn adopt(tmp: tempfile::NamedTempFile) -> std::io::Result<Self> {
        Ok(Self { path: tmp.into_temp_path().keep().map_err(|e| e.error)?, sync_folder: false, placed: false })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn try_place(&mut self, dest: &Path) -> std::io::Result<()> {
        #[cfg(any(test, feature = "test-hooks"))]
        if FAILING.get() {
            return Err(std::io::Error::other("a test made this write fail (quire_base::fs::failing)"));
        }
        fs::rename(&self.path, dest)?;
        self.placed = true;
        Ok(())
    }

    pub fn place(mut self, dest: &Path) -> std::io::Result<()> {
        retry_busy(|| self.try_place(dest), REPLACE_PATIENCE, is_busy)?;
        #[cfg(unix)]
        if self.sync_folder
            && let Ok(d) = fs::File::open(folder_of(dest))
        {
            let _ = d.sync_all();
        }
        Ok(())
    }
}

impl Drop for Prepared {
    fn drop(&mut self) {
        if !self.placed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static FAILING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn failing<T>(f: impl FnOnce() -> T) -> T {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            FAILING.set(self.0);
        }
    }
    let _reset = Reset(FAILING.replace(true));
    f()
}

fn cut_at_char_boundary(name: &str, max: usize) -> &str {
    let mut end = name.len().min(max);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

fn tmp_tag() -> [u8; TMP_TAG_BYTES] {
    crate::rand::bytes().unwrap_or_else(|_| tag_unique_without_randomness())
}

fn tag_unique_without_randomness() -> [u8; TMP_TAG_BYTES] {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let within_this_process = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(0));
    let between_processes = nanos.rotate_left(17) ^ (u64::from(std::process::id()) << 32);
    (between_processes ^ within_this_process).to_be_bytes()
}

fn folder_of(path: &Path) -> &Path {
    path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."))
}

pub fn is_busy(e: &std::io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(WINDOWS_ACCESS_DENIED | WINDOWS_SHARING_VIOLATION))
}

pub fn is_read_busy(e: &std::io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(WINDOWS_SHARING_VIOLATION | WINDOWS_LOCK_VIOLATION))
}

pub fn retry_busy<T>(
    mut op: impl FnMut() -> std::io::Result<T>,
    patience: Duration,
    busy: impl Fn(&std::io::Error) -> bool,
) -> std::io::Result<T> {
    let start = Instant::now();
    let mut wait = FIRST_RETRY_WAIT;
    loop {
        match op() {
            Err(e) if busy(&e) && start.elapsed() + wait <= patience => {
                std::thread::sleep(wait);
                wait = (wait * 2).min(LONGEST_RETRY_WAIT);
            }
            r => return r,
        }
    }
}

pub fn sweep_leftovers(dir: &Path, age: Duration) -> usize {
    let Ok(rd) = fs::read_dir(dir) else { return 0 };
    let now = std::time::SystemTime::now();
    let mut gone = 0;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !is_leftover(&name) {
            continue;
        }
        let old = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| now.duration_since(t).ok()).is_some_and(|d| d > age);
        #[expect(clippy::filetype_is_file, reason = "only a plain leftover file is removed, never a symlink or anything else")]
        if old && e.file_type().is_ok_and(|t| t.is_file()) && fs::remove_file(e.path()).is_ok() {
            gone += 1;
        }
    }
    gone
}

pub fn is_leftover(name: &str) -> bool {
    let Some(rest) = name.strip_prefix('.').and_then(|r| r.strip_suffix(TMP_EXTENSION)) else { return false };
    rest.rsplit_once('.')
        .is_some_and(|(base, tag)| !base.is_empty() && tag.len() == TMP_TAG_HEX_DIGITS && tag.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn replaces_whole_files_and_keeps_secrets_private() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sub").join("state.toml");
        write_atomic(&p, b"one", Options::STATE).unwrap();
        write_atomic(&p, b"two", Options::SECRET).unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"two");
        assert_eq!(names(p.parent().unwrap()), ["state.toml"], "no temporary files left");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let q = dir.path().join("secret.toml");
            write_atomic(&q, b"k", Options::SECRET).unwrap();
            assert_eq!(fs::metadata(&q).unwrap().permissions().mode() & 0o777, 0o600);
            let planted_at_the_old_predictable_name = dir.path().join(format!(".secret.toml.{}.0.tmp", std::process::id()));
            fs::write(&planted_at_the_old_predictable_name, b"").unwrap();
            fs::set_permissions(&planted_at_the_old_predictable_name, fs::Permissions::from_mode(0o644)).unwrap();
            write_atomic(&q, b"key", Options::SECRET).unwrap();
            assert_eq!(fs::read(&planted_at_the_old_predictable_name).unwrap(), b"", "a planted file is never written to");
            assert_eq!(fs::read(&q).unwrap(), b"key");
            assert_eq!(fs::metadata(&q).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn a_name_near_the_limit_still_gets_a_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a".repeat(250), "é".repeat(125), "a".repeat(255)] {
            let p = dir.path().join(&name);
            write_atomic(&p, b"x", Options::STATE).unwrap();
            assert_eq!(fs::read(&p).unwrap(), b"x");
            let prepared = Prepared::new(&p, b"y", Options::STATE).unwrap();
            let tmp = prepared.path().file_name().unwrap().to_string_lossy().into_owned();
            assert!(tmp.len() <= 255 && is_leftover(&tmp), "{} bytes", tmp.len());
        }
    }

    #[test]
    fn without_random_numbers_a_file_is_still_written_with_distinct_temporary_names() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("state.toml");
        crate::rand::failing(|| {
            write_atomic(&p, b"one", Options::STATE).unwrap();
            let (a, b) = (Prepared::new(&p, b"x", Options::STATE).unwrap(), Prepared::new(&p, b"x", Options::STATE).unwrap());
            assert_ne!(a.path(), b.path());
        });
        assert_eq!(fs::read(&p).unwrap(), b"one");
        assert_eq!(names(dir.path()), ["state.toml"]);
    }

    #[test]
    fn a_failed_replace_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let folder_in_the_way = dir.path().join("blocked");
        fs::create_dir_all(folder_in_the_way.join("inside")).unwrap();
        assert!(write_atomic(&folder_in_the_way, b"x", Options::STATE).is_err());
        assert_eq!(names(dir.path()), ["blocked"]);
        let mut tmp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        tmp.write_all(b"x").unwrap();
        assert!(replace_file(tmp, &folder_in_the_way).is_err());
        assert_eq!(names(dir.path()), ["blocked"]);
        let never_placed = Prepared::new(&dir.path().join("a.txt"), b"x", Options::STATE).unwrap();
        assert!(never_placed.path().exists());
        drop(never_placed);
        assert_eq!(names(dir.path()), ["blocked"]);
    }

    #[test]
    fn replace_file_puts_a_callers_temporary_file_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("words.dic");
        fs::write(&dest, b"old").unwrap();
        let mut tmp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        tmp.write_all(b"new").unwrap();
        replace_file(tmp, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"new");
        assert_eq!(names(dir.path()), ["words.dic"]);
    }

    #[test]
    fn writes_whole_and_leaves_no_temporary_file_in_an_existing_folder() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("space.json");
        write_atomic(&f, b"one", Options::EXISTING_FOLDER).unwrap();
        write_atomic(&f, b"two", Options::EXISTING_FOLDER.lazy()).unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"two");
        assert_eq!(names(dir.path()), ["space.json"]);
        let gone = dir.path().join("missing-folder").join("x.json");
        assert!(write_atomic(&gone, b"x", Options::EXISTING_FOLDER).is_err());
        assert!(!gone.parent().unwrap().exists(), "a missing shared folder was removed on purpose");
    }

    #[test]
    fn a_leftover_temporary_file_of_another_device_is_never_written_into() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("space.json");
        let a_temporary_file_with_a_shared_name = dir.path().join("space.tmp");
        fs::write(&a_temporary_file_with_a_shared_name, b"another device's half").unwrap();
        write_atomic(&f, b"mine", Options::EXISTING_FOLDER).unwrap();
        assert_eq!(fs::read(&a_temporary_file_with_a_shared_name).unwrap(), b"another device's half");
        assert_eq!(fs::read(&f).unwrap(), b"mine");
    }

    #[test]
    fn old_leftovers_are_swept_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let left = dir.path().join(".space.json.0123456789abcdef.tmp");
        fs::write(&left, b"half").unwrap();
        fs::write(dir.path().join(".space.json.notatag.tmp"), b"x").unwrap();
        fs::write(dir.path().join("space.tmp"), b"x").unwrap();
        assert_eq!(sweep_leftovers(dir.path(), Duration::from_hours(1)), 0, "too new");
        assert_eq!(sweep_leftovers(dir.path(), Duration::ZERO), 1);
        assert!(!left.exists() && dir.path().join("space.tmp").exists());
        let p = Prepared::new(&dir.path().join("space.json"), b"x", Options::STATE).unwrap();
        assert!(is_leftover(&p.path().file_name().unwrap().to_string_lossy()), "the sweep knows the names write_atomic makes");
    }

    #[test]
    fn written_once_new_and_private() {
        let dir = tempfile::tempdir().unwrap();
        let rk = dir.path().join("recovery-key.txt");
        write_new_private(&rk, b"RK").unwrap();
        assert!(write_new_private(&rk, b"other").is_err(), "never into a file that exists");
        assert_eq!(fs::read(&rk).unwrap(), b"RK");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&rk).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn a_replace_blocked_for_a_moment_is_retried_and_one_blocked_for_good_gives_up() {
        let busy = |e: &std::io::Error| e.kind() == std::io::ErrorKind::WouldBlock;
        let blocked = || std::io::Error::from(std::io::ErrorKind::WouldBlock);
        let mut tries = 0;
        let r = retry_busy(
            || {
                tries += 1;
                if tries < 4 { Err(blocked()) } else { Ok(tries) }
            },
            Duration::from_millis(400),
            busy,
        );
        assert_eq!(r.unwrap(), 4);
        let start = Instant::now();
        assert!(retry_busy(|| Err::<(), _>(blocked()), Duration::from_millis(100), busy).is_err());
        assert!(start.elapsed() < Duration::from_millis(400), "bounded: {:?}", start.elapsed());
        let mut tries = 0;
        let r = retry_busy(
            || {
                tries += 1;
                Err::<(), _>(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
            },
            Duration::from_millis(400),
            busy,
        );
        assert!(r.is_err() && tries == 1, "only a busy file is worth a retry");
        assert!(!is_read_busy(&std::io::Error::from_raw_os_error(WINDOWS_ACCESS_DENIED)), "a read denied may be a real permission error");
        assert_eq!(is_read_busy(&std::io::Error::from_raw_os_error(WINDOWS_SHARING_VIOLATION)), cfg!(windows));
    }

    #[test]
    fn a_failing_write_leaves_the_old_file_and_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("state.bin");
        write_atomic_parts(&p, &[b"he", b"ad", b"body"], Options::STATE.lazy()).unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"headbody");
        assert!(failing(|| write_atomic(&p, b"new", Options::STATE)).is_err());
        assert_eq!(fs::read(&p).unwrap(), b"headbody");
        assert_eq!(names(dir.path()), ["state.bin"]);
        write_atomic(&p, b"new", Options::STATE).unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"new", "only inside the closure");
    }

    #[cfg(windows)]
    #[test]
    fn replaces_a_file_that_is_open_for_reading() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.toml");
        write_atomic(&p, b"one", Options::STATE).unwrap();
        let held = fs::File::open(&p).unwrap();
        write_atomic(&p, b"two", Options::STATE).unwrap();
        drop(held);
        assert_eq!(fs::read(&p).unwrap(), b"two");
        assert_eq!(names(dir.path()), ["settings.toml"]);
    }
}
