// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a server run from a terminal or a service manager: it reports on stdout and stderr"
)]
#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]

use std::process::ExitCode;
use std::sync::Arc;

use quire_sync_server::{AppState, Store, app};

const SHORTEST_TOKEN: usize = 24;
const DEFAULT_KEEP_VERSIONS: u32 = 20;
const BETWEEN_COMPACTIONS: std::time::Duration = std::time::Duration::from_hours(24);

fn token() -> Result<String, String> {
    let t = match (std::env::var("QUIRE_SYNC_TOKEN"), std::env::var("QUIRE_SYNC_TOKEN_FILE")) {
        (Ok(t), _) => t,
        (Err(_), Ok(path)) => std::fs::read_to_string(&path).map_err(|e| format!("can't read {path}: {e}"))?,
        _ => return Err("set QUIRE_SYNC_TOKEN (or QUIRE_SYNC_TOKEN_FILE) to a long random secret".into()),
    };
    let t = t.trim().to_string();
    if t.len() < SHORTEST_TOKEN {
        return Err(format!("the token is too short: use at least {SHORTEST_TOKEN} random characters"));
    }
    Ok(t)
}

async fn shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = term => {},
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    if std::env::args().nth(1).is_some_and(|a| a == "--version" || a == "-V") {
        println!("quire-sync-server {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let token = match token() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("quire-sync-server: {e}");
            return ExitCode::FAILURE;
        }
    };
    let addr = std::env::var("QUIRE_SYNC_ADDR").unwrap_or_else(|_| "127.0.0.1:8787".into());
    let db_path = std::env::var("QUIRE_SYNC_DB").unwrap_or_else(|_| "quire-sync.sqlite".into());
    let store = match Store::open(std::path::Path::new(&db_path)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("quire-sync-server: can't open {db_path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("quire-sync-server: can't listen on {addr}: {e}");
            return ExitCode::FAILURE;
        }
    };
    eprintln!("quire-sync-server {} listening on {addr}, database {db_path}", env!("CARGO_PKG_VERSION"));
    let state = Arc::new(AppState::new(store, &token));
    if let Some(days) = std::env::var("QUIRE_SYNC_KEEP_DAYS").ok().and_then(|d| d.trim().parse::<u32>().ok()) {
        let versions =
            std::env::var("QUIRE_SYNC_KEEP_VERSIONS").ok().and_then(|d| d.trim().parse::<u32>().ok()).unwrap_or(DEFAULT_KEEP_VERSIONS);
        let st = Arc::clone(&state);
        tokio::spawn(async move {
            loop {
                let s2 = Arc::clone(&st);
                match tokio::task::spawn_blocking(move || s2.store().compact(days, versions)).await {
                    Ok(Ok(n)) if n > 0 => {
                        eprintln!("quire-sync-server: compacted {n} old revision(s) (keeping {days} days, {versions} versions)");
                    }
                    Ok(Err(e)) => eprintln!("quire-sync-server: compaction failed: {e}"),
                    _ => {}
                }
                tokio::time::sleep(BETWEEN_COMPACTIONS).await;
            }
        });
    }
    if let Err(e) = axum::serve(listener, app(state)).with_graceful_shutdown(shutdown()).await {
        eprintln!("quire-sync-server: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
