// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use quire_base::fs::{Options, write_atomic};

use crate::updates::CURRENT;

const FILE: &str = "crashes.log";
const MOST_KEPT: usize = 30;
const FIELDS_APART: &str = " · ";

static WRITING: Mutex<()> = Mutex::new(());

fn file() -> Option<PathBuf> {
    crate::settings::state_dir().map(|dir| dir.join(FILE))
}

pub fn keep_crashes() {
    let show_it_as_before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |crash| {
        show_it_as_before(crash);
        if let Some(file) = file() {
            keep(&file, &quire_base::dates::now_fmt("%Y-%m-%d %H:%M"), &place_without_message(crash));
        }
    }));
}

fn place_without_message(crash: &PanicHookInfo<'_>) -> String {
    let place = crash.location().map_or_else(|| "an unknown place".to_string(), ToString::to_string);
    let thread = std::thread::current();
    [format!("Quire {CURRENT}"), thread.name().unwrap_or("a thread without a name").to_string(), place].join(FIELDS_APART)
}

fn keep(file: &Path, at: &str, crash: &str) {
    let _one_at_a_time = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let before = read(file);
    let happened_before = |line: &&str| line.split_once(FIELDS_APART).is_some_and(|(_, earlier)| earlier == crash);
    let mut lines: Vec<&str> = before.lines().filter(|line| !happened_before(line)).collect();
    let newest = format!("{at}{FIELDS_APART}{crash}");
    lines.push(&newest);
    let kept = &lines[lines.len().saturating_sub(MOST_KEPT)..];
    crate::dropped::unheard(write_atomic(file, (kept.join("\n") + "\n").as_bytes(), Options::STATE));
}

fn read(file: &Path) -> String {
    std::fs::read_to_string(file).unwrap_or_default()
}

pub fn problem_details(lite: bool) -> String {
    let crashes = file().map_or_default(|file| read(&file));
    details(lite, &crashes)
}

fn details(lite: bool, crashes: &str) -> String {
    let edition = if lite { " Lite" } else { "" };
    let about = format!("Quire{edition} {CURRENT}\n{} {}", std::env::consts::OS, std::env::consts::ARCH);
    let newest_first: Vec<&str> = crashes.lines().rev().collect();
    if newest_first.is_empty() {
        format!("{about}\nNo crashes recorded")
    } else {
        format!("{about}\n\nCrashes, newest first:\n{}", newest_first.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crash_is_kept_by_its_place_and_never_with_its_message() {
        let dir = tempfile::tempdir().unwrap();
        let kept_in = dir.path().join(FILE);
        let before = std::panic::take_hook();
        let writes_to = kept_in.clone();
        std::panic::set_hook(Box::new(move |crash| keep(&writes_to, "2027-01-02 10:00", &place_without_message(crash))));
        let crashed = std::thread::Builder::new().name("quire-test".into()).spawn(|| panic!("words of a private note")).unwrap().join();
        std::panic::set_hook(before);
        assert!(crashed.is_err());
        let log = read(&kept_in);
        assert!(log.contains("quire-test · ") && log.contains("crash_log.rs:"), "{log}");
        assert!(!log.contains("private"), "{log}");
    }

    #[test]
    fn a_crash_that_repeats_takes_one_line_and_old_ones_go() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        for n in 0..MOST_KEPT + 5 {
            keep(&file, "monday", &format!("place {n}"));
        }
        keep(&file, "tuesday", "place 20");
        let log = read(&file);
        assert_eq!(log.lines().count(), MOST_KEPT);
        assert_eq!(log.lines().last(), Some("tuesday · place 20"));
        assert!(!log.contains("monday · place 20\n") && !log.contains("place 0\n"), "{log}");
        assert!(details(false, &log).contains("newest first:\ntuesday · place 20\n"));
    }
}
