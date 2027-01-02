// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use notify::{RecursiveMode, Watcher};

pub const WATCHED: [&str; 3] = [".quire/agent/proposals", ".quire/agent/inbox", ".quire/shared"];

pub struct AgentWatcher {
    dirty: Arc<AtomicBool>,
    _inner: notify::RecommendedWatcher,
}

impl AgentWatcher {
    pub fn start(root: &Path) -> Result<Self, String> {
        let dirty = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&dirty);
        let mut w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if res.is_ok_and(|e| !e.kind.is_access()) {
                flag.store(true, Ordering::Release);
            }
        })
        .map_err(|e| e.to_string())?;
        for d in WATCHED {
            let dir = root.join(d);
            #[expect(clippy::let_underscore_must_use, reason = "a folder that can't be made makes `watch` fail next, with its error")]
            let _ = std::fs::create_dir_all(&dir);
            w.watch(&dir, RecursiveMode::NonRecursive).map_err(|e| e.to_string())?;
        }
        Ok(Self { dirty, _inner: w })
    }

    pub fn take(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::{Duration, Instant};

    fn wait_for_late_events_to_stop(w: &AgentWatcher) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut quiet = 0;
        while quiet < 6 && Instant::now() < deadline {
            quiet = if w.take() { 0 } else { quiet + 1 };
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn notices_a_new_proposal_file() {
        let dir = tempfile::tempdir().unwrap();
        let w = AgentWatcher::start(dir.path()).unwrap();
        wait_for_late_events_to_stop(&w);
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut n = 0;
        loop {
            assert!(Instant::now() < deadline, "no event for any of {n} new files");
            n += 1;
            std::fs::write(dir.path().join(format!(".quire/agent/proposals/p_{n}.json")), "{}").unwrap();
            let round = Instant::now();
            while round.elapsed() < Duration::from_secs(2) {
                if w.take() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}
