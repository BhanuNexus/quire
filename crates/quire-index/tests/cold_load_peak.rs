// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![allow(
    clippy::unwrap_used,
    clippy::tests_outside_test_module,
    clippy::print_stderr,
    clippy::disallowed_methods,
    reason = "a measurement run by hand: it reads its vault and /proc directly, and unwraps to fail"
)]

use std::time::Instant;

use quire_index::IndexService;
use quire_vault::Vault;
use quire_vault::changes::Manifest;

fn status_mb(key: &str) -> f64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|l| l.strip_prefix(key))
        .and_then(|v| v.trim().trim_end_matches(" kB").trim().parse::<f64>().ok())
        .map_or(f64::NAN, |kb| kb / 1024.0)
}

#[test]
#[ignore = "memory, one load per process: `QUIRE_PEAK_VAULT=<dir of quire-cli bench vault> QUIRE_PEAK_MODE=cached|load cargo test --release -p quire-index --test cold_load_peak -- --ignored --nocapture`"]
fn cold_load_peak() {
    let Ok(dir) = std::env::var("QUIRE_PEAK_VAULT") else {
        eprintln!("set QUIRE_PEAK_VAULT to a vault folder");
        return;
    };
    let cached = std::env::var("QUIRE_PEAK_MODE").is_ok_and(|m| m == "cached");
    let _ = std::fs::remove_dir_all(std::path::Path::new(&dir).join(".quire/cache"));
    let vault = Vault::open_local(std::path::Path::new(&dir)).unwrap();
    let before = status_mb("VmRSS:");
    let svc = IndexService::spawn();
    let t = Instant::now();
    if cached {
        svc.load_cached(vault.clone(), Manifest::open(&vault));
    } else {
        svc.load(vault);
    }
    svc.flush();
    let keyword = t.elapsed();
    let notes = svc.read().len();
    eprintln!(
        "{} {notes} notes: keyword complete in {keyword:?}; {before:.0} MB before, {:.0} MB now, peak {:.0} MB",
        if cached { "load_cached" } else { "load" },
        status_mb("VmRSS:"),
        status_mb("VmHWM:")
    );
    svc.flush_semantic();
    eprintln!("  with the meaning model: {:.0} MB now, peak {:.0} MB", status_mb("VmRSS:"), status_mb("VmHWM:"));
}
