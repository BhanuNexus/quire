// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossbeam_channel as channel;
use notify::{EventKindMask, Watcher as _};

const WAIT: Duration = Duration::from_secs(3);
const POLL_WITHOUT_WATCHER: Duration = Duration::from_secs(1);

pub fn folder() -> Option<PathBuf> {
    crate::settings::config_dir().map(|d| d.join("handoff"))
}

fn lock_unless_held(dir: &Path) -> std::io::Result<Option<File>> {
    std::fs::create_dir_all(dir)?;
    let file = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(dir.join("lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

pub fn offer_to_running_quire(dir: &Path, link: &str) -> std::io::Result<bool> {
    offer_within(dir, link, WAIT)
}

fn offer_within(dir: &Path, link: &str, wait: Duration) -> std::io::Result<bool> {
    if lock_unless_held(dir)?.is_some() {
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

fn take_waiting_links(dir: &Path) -> Vec<String> {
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

fn watch(dir: &Path, change_tx: channel::Sender<()>) -> Option<notify::RecommendedWatcher> {
    let arrivals_only = notify::Config::default().with_event_kinds(EventKindMask::CREATE | EventKindMask::MODIFY_NAME);
    let notify_change = move |_| {
        crate::dropped::unheard(change_tx.try_send(()));
    };
    let mut watcher = notify::RecommendedWatcher::new(notify_change, arrivals_only).ok()?;
    watcher.watch(dir, notify::RecursiveMode::NonRecursive).ok()?;
    Some(watcher)
}

pub struct Receiver {
    links: channel::Receiver<String>,
    _stop: channel::Sender<()>,
}

impl Receiver {
    pub fn start_unless_another_receives(dir: &Path, wake: impl Fn() + Send + 'static) -> std::io::Result<Option<Self>> {
        let Some(held) = lock_unless_held(dir)? else { return Ok(None) };
        let links_left_by_a_crash = take_waiting_links(dir);
        drop(links_left_by_a_crash);
        let (link_tx, links) = channel::unbounded();
        let (stop, stopped) = channel::bounded(0);
        let (change_tx, changed) = channel::bounded(1);
        let watcher = watch(dir, change_tx);
        let (changed, poll) = match &watcher {
            Some(_) => (changed, channel::never()),
            None => (channel::never(), channel::tick(POLL_WITHOUT_WATCHER)),
        };
        let dir = dir.to_path_buf();
        std::thread::Builder::new().name("quire-handoff".into()).spawn(move || {
            let _held_while_receiving = (held, watcher);
            loop {
                channel::select! {
                    recv(stopped) -> _ => return,
                    recv(changed) -> _ => {}
                    recv(poll) -> _ => {}
                }
                for link in take_waiting_links(&dir) {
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
        assert!(!offer_to_running_quire(&dir, "quire://note/a.md").unwrap(), "nobody is running");
        let (woken_tx, woken) = channel::unbounded();
        let first = Receiver::start_unless_another_receives(&dir, move || woken_tx.send(()).unwrap()).unwrap().unwrap();
        assert!(Receiver::start_unless_another_receives(&dir, || ()).unwrap().is_none(), "only one receives");
        assert!(offer_to_running_quire(&dir, "quire://note/b.md").unwrap());
        woken.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(first.next().as_deref(), Some("quire://note/b.md"));
        assert_eq!(first.next(), None);
    }

    #[test]
    fn a_link_nobody_takes_is_opened_by_its_sender() {
        let tmp = tempfile::tempdir().unwrap();
        let held = lock_unless_held(tmp.path()).unwrap().unwrap();
        assert!(!offer_within(tmp.path(), "quire://note/a.md", Duration::from_millis(40)).unwrap());
        assert_eq!(take_waiting_links(tmp.path()), Vec::<String>::new(), "and isn't followed later");
        drop(held);
    }

    #[test]
    fn reading_the_folder_does_not_wake_the_receiver_again() {
        let tmp = tempfile::tempdir().unwrap();
        let (change_tx, changed) = channel::bounded(1);
        let _watcher = watch(tmp.path(), change_tx).unwrap();
        take_waiting_links(tmp.path());
        let mut wakes = 0;
        let until = Instant::now() + Duration::from_millis(500);
        while Instant::now() < until {
            if changed.recv_timeout(Duration::from_millis(50)).is_ok() {
                wakes += 1;
                take_waiting_links(tmp.path());
            }
        }
        assert!(wakes <= 1, "{wakes} wakes in half a second with nothing to do");
    }
}
