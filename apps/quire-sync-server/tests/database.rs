// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::tests_outside_test_module,
    clippy::disallowed_methods,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap or panic to fail the test; it builds fixtures with std directly"
)]

use std::path::Path;

use quire_sync::protocol::WireOutcome;
use quire_sync::{DeviceId, FileId, KdfParams, PushOutcome, RevId, Revision, SpaceId, VaultKey, WrappedKey};
use quire_sync_server::{Store, StoreError};

fn sealed(epoch: u32, body: &[u8]) -> Vec<u8> {
    let revision_version = [1];
    [revision_version.as_slice(), &epoch.to_le_bytes(), body].concat()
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

fn run(path: &Path, sql: &str) {
    rusqlite::Connection::open(path).unwrap().execute_batch(sql).unwrap();
}

#[test]
fn a_database_opens_again_with_everything_in_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync.sqlite");
    let s = SpaceId::random().unwrap();
    let first = rev("f1", "r1", &[], "aaaa", sealed(0, b"one"));
    let second = rev("f1", "r2", &["r1"], "bbbb", sealed(1, b"two"));
    let token = {
        let st = Store::open(&path).unwrap();
        st.create_space(&s, &WrappedKey::wrap(&VaultKey::generate().unwrap(), "p", KdfParams::TEST).unwrap()).unwrap();
        let token = st.enroll(&s, "aaaa").unwrap();
        st.set_device_record(&s, "bbbb", "{}").unwrap();
        st.remove_device(&s, "cccc").unwrap();
        st.push(&s, &first).unwrap();
        st.put_key_record(&s, 1, r#"{"epoch":1}"#).unwrap();
        st.push(&s, &second).unwrap();
        token
    };
    let st = Store::open(&path).unwrap();
    assert_eq!(st.changes(&s, 0, 100).unwrap(), [Revision { seq: 1, ..first }, Revision { seq: 2, ..second }]);
    assert!(st.wrapped_key(&s).is_ok());
    let owner = st.token_owner(&token).unwrap().unwrap();
    assert_eq!((owner.space, owner.device.as_str(), owner.removed), (s.clone(), "aaaa", false));
    let devices: Vec<_> =
        st.devices(&s).unwrap().into_iter().map(|d| (d.device, d.enrolled, d.removed, d.last_seq, d.record.is_some())).collect();
    assert_eq!(
        devices,
        [
            ("aaaa".to_string(), true, false, 1, false),
            ("bbbb".to_string(), false, false, 2, true),
            ("cccc".to_string(), false, true, 0, false),
        ]
    );
    assert_eq!(st.key_records(&s).unwrap(), [serde_json::json!({"epoch": 1})]);
    assert!(matches!(st.push(&s, &rev("f1", "r3", &["r2"], "aaaa", sealed(0, b"old key"))), Err(StoreError::OldKey)));
    assert!(matches!(st.push(&s, &rev("f1", "r3", &["r2"], "aaaa", b"names no key".to_vec())), Err(StoreError::OldKey)));
    assert_eq!(st.push(&s, &rev("f1", "r3", &["r2"], "aaaa", sealed(1, b"three"))).unwrap(), PushOutcome::Accepted { seq: 3 });
    let (out, latest) = st.push_many(&s, &[rev("f2", "r4", &[], "bbbb", sealed(1, b"four"))]).unwrap();
    assert_eq!((out, latest), (vec![WireOutcome::Accepted { seq: 4 }], 4));
    assert!(matches!(st.enroll(&s, "cccc"), Err(StoreError::Removed)));
}

#[test]
fn a_database_of_another_format_is_refused_and_left_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let unknown = dir.path().join("unknown.sqlite");
    run(&unknown, "CREATE TABLE spaces (id TEXT PRIMARY KEY, wrapped_key TEXT NOT NULL); INSERT INTO spaces VALUES ('s', '{}');");
    let newer = dir.path().join("newer.sqlite");
    drop(Store::open(&newer).unwrap());
    run(&newer, "PRAGMA journal_mode = DELETE; PRAGMA user_version = 99;");
    for (path, says) in [(&unknown, "Start with a new database file"), (&newer, "newer sync server")] {
        let before = std::fs::read(path).unwrap();
        let refused = Store::open(path).unwrap_err().to_string();
        assert!(refused.contains(says), "{refused}");
        assert_eq!(std::fs::read(path).unwrap(), before);
    }
}
