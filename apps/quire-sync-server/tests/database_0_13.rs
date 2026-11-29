// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! A database written by the 0.13 server opens, serves and takes writes, and
//! opening it changes no schema: a new bundled `SQLite` (rusqlite) must keep
//! old servers' data. `fixtures/sync-0.13.sqlite` was written by the store
//! code of 0.13.3 (schema and migrations unchanged since, rusqlite 0.41.1,
//! bundled `SQLite` 3.54.1): one space, three revisions of two files from two
//! devices, an enrolled device, a device record, a removed device, a key
//! change to epoch 1 and a raised minimum protocol.
#![allow(
    clippy::unwrap_used,
    clippy::tests_outside_test_module,
    clippy::disallowed_methods,
    reason = "an integration test: its tests sit at the top level, and it unwraps to fail the test; it copies its fixture with std directly"
)]

use std::path::{Path, PathBuf};

use quire_sync::protocol::WireOutcome;
use quire_sync::{DeviceId, FileId, PushOutcome, RevId, Revision, SpaceId};
use quire_sync_server::Store;

const TOKEN_A: &str = "qd_5d8b1250ce3672511bdef58ca3e98fa9733d6814bf72eabd464f2e4cd080efb6";

fn space() -> SpaceId {
    SpaceId("5ca1ab1e5ca1ab1e5ca1ab1e5ca1ab1e".into())
}

/// A copy of the fixture (opening it writes the WAL beside it).
fn copy(dir: &Path) -> PathBuf {
    let to = dir.join("sync.sqlite");
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sync-0.13.sqlite"), &to).unwrap();
    to
}

fn schema(path: &Path) -> Vec<(String, Option<String>)> {
    let c = rusqlite::Connection::open(path).unwrap();
    let mut s = c.prepare("SELECT name, sql FROM sqlite_master ORDER BY name").unwrap();
    s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap()
}

/// Sealed bytes as the server sees them: a v2 header naming key epoch 1.
fn sealed_epoch_1(body: &[u8]) -> Vec<u8> {
    let mut v = vec![quire_sync::crypto::SEALED_V2, 1, 0, 0, 0];
    v.extend_from_slice(body);
    v
}

fn rev(file: &str, rev: &str, parents: &[&str], device: &str, sealed: Vec<u8>) -> Revision {
    let parents: Vec<RevId> = parents.iter().map(|p| RevId((*p).into())).collect();
    Revision {
        file: FileId(file.into()),
        rev: RevId(rev.into()),
        chain: parents.clone(),
        parents,
        seq: 0,
        device: DeviceId(device.into()),
        sealed,
    }
}

#[test]
fn a_0_13_database_opens_unchanged_and_serves() {
    let dir = tempfile::tempdir().unwrap();
    let path = copy(dir.path());
    let before = schema(&path);
    let st = Store::open(&path).unwrap();
    // The migrations found nothing to do.
    assert_eq!(schema(&path), before);
    let c = rusqlite::Connection::open(&path).unwrap();
    let ok: String = c.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
    assert_eq!(ok, "ok");
    drop(c);

    let s = space();
    assert_eq!(st.latest(&s).unwrap(), 3);
    assert_eq!(st.min_protocol(&s).unwrap(), 2);
    assert!(st.wrapped_key(&s).is_ok());
    let changes = st.changes(&s, 0, 100).unwrap();
    let got: Vec<_> = changes.iter().map(|r| (r.seq, r.file.0.as_str(), r.rev.0.as_str(), r.device.0.as_str(), r.sealed.clone())).collect();
    assert_eq!(
        got,
        [
            (1, "f1", "r1", "aaaa", b"sealed-one".to_vec()),
            (2, "f1", "r2", "bbbb", b"sealed-two".to_vec()),
            (3, "f2", "r3", "aaaa", vec![0, 1, 2, 255]),
        ]
    );
    assert_eq!(changes[1].parents, [RevId("r1".into())]);
    assert_eq!(changes[1].chain, [RevId("r1".into())]);
    let owner = st.token_owner(TOKEN_A).unwrap().unwrap();
    assert_eq!((owner.space, owner.device.as_str(), owner.removed), (s.clone(), "aaaa", false));
    let devices: Vec<_> =
        st.devices(&s).unwrap().into_iter().map(|d| (d.device, d.enrolled, d.removed, d.last_seq, d.record.is_some())).collect();
    assert_eq!(
        devices,
        [
            ("aaaa".to_string(), true, false, 3, false),
            ("bbbb".to_string(), false, false, 2, true),
            ("cccc".to_string(), false, true, 0, false),
        ]
    );
    assert_eq!(st.key_records(&s).unwrap(), [serde_json::json!({"epoch": 1})]);

    // It takes a push and a batch, under the new key only.
    assert!(matches!(st.push(&s, &rev("f1", "r4", &["r2"], "aaaa", b"old key".to_vec())), Err(quire_sync_server::StoreError::OldKey)));
    assert_eq!(st.push(&s, &rev("f1", "r4", &["r2"], "aaaa", sealed_epoch_1(b"four"))).unwrap(), PushOutcome::Accepted { seq: 4 });
    let (out, latest) = st
        .push_many(&s, &[rev("f2", "r5", &["r3"], "bbbb", sealed_epoch_1(b"five")), rev("f3", "r6", &[], "bbbb", sealed_epoch_1(b"six"))])
        .unwrap();
    assert_eq!((out, latest), (vec![WireOutcome::Accepted { seq: 5 }, WireOutcome::Accepted { seq: 6 }], 6));
    assert!(matches!(st.enroll(&s, "cccc"), Err(quire_sync_server::StoreError::Removed)));
    drop(st);

    // And opens again.
    let st = Store::open(&path).unwrap();
    assert_eq!(st.latest(&s).unwrap(), 6);
    assert_eq!(schema(&path), before);
}
