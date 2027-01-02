// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::Path;
#[cfg(test)]
use std::{collections::BTreeMap, path::PathBuf};

#[cfg(test)]
#[derive(Clone, Copy)]
pub(super) struct Fault {
    steps_before: Option<usize>,
    is_a_crash: bool,
    crashed: bool,
}

#[cfg(test)]
thread_local! {
    static FAULT: std::cell::Cell<Fault> = const { std::cell::Cell::new(Fault { steps_before: None, is_a_crash: false, crashed: false }) };
}

#[cfg(test)]
pub(super) fn step() -> std::io::Result<()> {
    let fault = FAULT.get();
    if fault.crashed {
        return Err(std::io::Error::other("crashed"));
    }
    match fault.steps_before {
        Some(0) => {
            FAULT.set(Fault { steps_before: None, crashed: fault.is_a_crash, ..fault });
            Err(std::io::Error::other("injected fault"))
        }
        Some(n) => {
            FAULT.set(Fault { steps_before: Some(n - 1), ..fault });
            Ok(())
        }
        None => Ok(()),
    }
}

#[cfg(not(test))]
#[expect(clippy::unnecessary_wraps, reason = "tests inject failures here")]
#[inline]
pub(super) const fn step() -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
pub(super) fn crashed() -> bool {
    FAULT.get().crashed
}

#[cfg(not(test))]
pub(super) const fn crashed() -> bool {
    false
}

#[cfg(test)]
pub(super) fn inject(steps_before: Option<usize>, is_a_crash: bool) {
    FAULT.set(Fault { steps_before, is_a_crash, crashed: false });
}

#[cfg(test)]
pub(super) fn fault_fired() -> bool {
    FAULT.get().steps_before.is_none()
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct SurvivesPowerCut {
    len: u64,
    folder_entry: bool,
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct Disk {
    files: BTreeMap<PathBuf, SurvivesPowerCut>,
}

#[cfg(test)]
thread_local! {
    static DISK: std::cell::RefCell<Disk> = std::cell::RefCell::default();
}

pub(super) fn open_append(path: &Path) -> std::io::Result<File> {
    #[cfg(test)]
    {
        let len = std::fs::metadata(path).ok().map(|m| m.len());
        DISK.with(|d| {
            d.borrow_mut()
                .files
                .entry(path.to_path_buf())
                .or_insert_with(|| SurvivesPowerCut { len: len.unwrap_or(0), folder_entry: len.is_some() });
        });
    }
    OpenOptions::new().create(true).append(true).open(path)
}

#[cfg(test)]
pub(super) fn power_cut() {
    inject(None, false);
    for (path, SurvivesPowerCut { len, folder_entry }) in DISK.with(|d| std::mem::take(&mut d.borrow_mut().files)) {
        if !folder_entry {
            crate::dropped::leftover(std::fs::remove_file(&path));
        } else if std::fs::metadata(&path).is_ok_and(|m| m.len() > len) {
            OpenOptions::new().write(true).open(&path).and_then(|f| f.set_len(len)).unwrap();
        }
    }
}

#[cfg(test)]
pub(super) fn flushed(path: &Path, len: Option<u64>, folder_entry: bool) {
    DISK.with(|d| {
        let mut d = d.borrow_mut();
        match len {
            Some(len) => {
                let file = d.files.entry(path.to_path_buf()).or_default();
                file.len = len;
                file.folder_entry |= folder_entry;
            }
            None => {
                d.files.remove(path);
            }
        }
    });
}

#[cfg(test)]
pub(super) fn folder_flushed(dir: &Path) {
    DISK.with(|d| {
        for (path, file) in &mut d.borrow_mut().files {
            if path.parent() == Some(dir) {
                file.folder_entry = true;
            }
        }
    });
}

pub(super) fn write_all(f: &mut File, bytes: &[u8]) -> std::io::Result<()> {
    if let Err(e) = step() {
        let torn_write = crashed();
        if torn_write {
            f.write_all(&bytes[..bytes.len() / 2])?;
        }
        return Err(e);
    }
    f.write_all(bytes)
}

pub(super) fn sync_data(f: &File, path: &Path) -> std::io::Result<()> {
    step()?;
    f.sync_data()?;
    #[cfg(test)]
    flushed(path, Some(f.metadata()?.len()), false);
    #[cfg(not(test))]
    let _ = path;
    Ok(())
}

pub(super) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    step()?;
    quire_base::fs::write_atomic(path, bytes, quire_base::fs::Options::STATE)?;
    #[cfg(test)]
    flushed(path, Some(bytes.len() as u64), true);
    Ok(())
}

pub(super) fn remove_file(path: &Path) -> std::io::Result<()> {
    step()?;
    #[cfg(test)]
    flushed(path, None, false);
    match std::fs::remove_file(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

pub(super) fn remove_dir_all(path: &Path) -> std::io::Result<()> {
    step()?;
    match std::fs::remove_dir_all(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

pub(super) fn set_len(path: &Path, len: u64) -> std::io::Result<()> {
    step()?;
    OpenOptions::new().write(true).open(path)?.set_len(len)
}

pub(super) fn sync_folder(dir: &Path) -> std::io::Result<()> {
    step()?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    #[cfg(test)]
    folder_flushed(dir);
    Ok(())
}

#[expect(clippy::disallowed_methods, reason = "a damaged record is renamed aside whole, packs included, so nothing is copied")]
pub(super) fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    step()?;
    #[cfg(test)]
    flushed(from, None, false);
    std::fs::rename(from, to)
}
