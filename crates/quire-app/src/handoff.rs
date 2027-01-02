// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Handing a link to the Quire that is already running.
//!
//! The system starts a new process for every link. That process leaves the
//! link in `<config>/handoff/` and stops, when another holds the folder's
//! lock; the one holding it reads the link and comes to the front. Whoever
//! removes the file follows the link, so it is followed once.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossbeam_channel as channel;
use notify::Watcher as _;

const WAIT: Duration = Duration::from_secs(3);

/// The folder in the config folder.
pub fn dir() -> Option<PathBuf> {
    crate::settings::config_dir().map(|d| d.join("handoff"))
}

fn lock(dir: &Path) -> std::io::Result<Option<File>> {
    std::fs::create_dir_all(dir)?;
    let file = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(dir.join("lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// Give `link` to the running Quire. `false`: none took it, so open it here.
pub fn send(dir: &Path, link: &str) -> std::io::Result<bool> {
    send_within(dir, link, WAIT)
}

fn send_within(dir: &Path, link: &str, wait: Duration) -> std::io::Result<bool> {
    if lock(dir)?.is_some() {
        return Ok(false);
    }
    let name = quire_base::enc::hex(&quire_base::rand::bytes::<8>().map_err(std::io::Error::other)?);
    let file = dir.join(format!("{name}.link"));
    quire_base::fs::write_atomic(&file, link.as_bytes(), quire_base::fs::Options::STATE)?;
    let until = Instant::now() + wait;
    while Instant::now() < until {
        if !file.exists() {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(std::fs::remove_file(&file).is_err())
}

/// Take the links waiting in `dir`.
fn take(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "link"))
        .filter_map(|p| {
            let link = std::fs::read_to_string(&p).ok()?;
            std::fs::remove_file(&p).ok().map(|()| link)
        })
        .collect()
}

/// Receives links while this process holds the lock.
pub struct Receiver {
    links: channel::Receiver<String>,
    _stop: channel::Sender<()>,
}

impl Receiver {
    /// `None` when another Quire already receives them. `wake` runs, on
    /// another thread, after a link arrives.
    pub fn start(dir: &Path, wake: impl Fn() + Send + 'static) -> std::io::Result<Option<Self>> {
        let Some(held) = lock(dir)? else { return Ok(None) };
        drop(take(dir));
        let (link_tx, links) = channel::unbounded();
        let (stop, stopped) = channel::bounded(0);
        let (seen_tx, mut seen) = channel::bounded(1);
        let mut watcher = notify::recommended_watcher(move |_| {
            // Full means a look at the folder is already due.
            let _ = seen_tx.try_send(());
        })
        .ok();
        match &mut watcher {
            Some(w) => drop(w.watch(dir, notify::RecursiveMode::NonRecursive)),
            // Without a watcher the folder is read once a second.
            None => seen = channel::never(),
        }
        let dir = dir.to_path_buf();
        std::thread::Builder::new().name("quire-handoff".into()).spawn(move || {
            let _held = (held, watcher);
            loop {
                channel::select! {
                    recv(stopped) -> _ => return,
                    recv(seen) -> _ => {}
                    default(Duration::from_secs(1)) => {}
                }
                for link in take(&dir) {
                    if link_tx.send(link).is_err() {
                        return;
                    }
                    wake();
                }
            }
        })?;
        Ok(Some(Self { links, _stop: stop }))
    }

    pub fn next(&self) -> Option<String> {
        self.links.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_goes_to_the_running_quire_once() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("handoff");
        assert!(!send(&dir, "quire://note/a.md").unwrap(), "nobody is running");
        let (woken_tx, woken) = channel::unbounded();
        let first = Receiver::start(&dir, move || woken_tx.send(()).unwrap()).unwrap().unwrap();
        assert!(Receiver::start(&dir, || ()).unwrap().is_none(), "only one receives");
        assert!(send(&dir, "quire://note/b.md").unwrap());
        woken.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(first.next().as_deref(), Some("quire://note/b.md"));
        assert_eq!(first.next(), None);
    }

    #[test]
    fn a_link_nobody_takes_is_opened_by_its_sender() {
        let tmp = tempfile::tempdir().unwrap();
        let held = lock(tmp.path()).unwrap().unwrap();
        assert!(!send_within(tmp.path(), "quire://note/a.md", Duration::from_millis(40)).unwrap());
        assert_eq!(take(tmp.path()), Vec::<String>::new(), "and isn't followed later");
        drop(held);
    }
}
