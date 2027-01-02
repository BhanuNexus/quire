// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::tests_outside_test_module,
    clippy::disallowed_methods,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap or panic to fail the test; it builds fixtures with std directly"
)]

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use quire_sync::admin::{self, Removal};
use quire_sync::compact::Policy;
use quire_sync::folder::Compacted;
use quire_sync::keyring::{DeviceSecret, KeyError};
use quire_sync::remote::mock::{Kind, MockServer};
use quire_sync::remote::net::Retry;
use quire_sync::remote::{
    self, MemoryObjects, ObjectStore, RemoteTransport, S3Config, S3Credentials, S3Store, WebDavConfig, WebDavCredentials, WebDavStore,
};
use quire_sync::{DeviceId, Engine, KdfParams, KeySet, LocalStore, MemoryStore, Pins, SpaceId, SyncState, VaultKey, WrappedKey};
use zeroize::Zeroizing;

const TODAY: &str = "2026-11-12";
const ALL: Policy = Policy { keep_days: 0, min_versions: 1 };

struct Dev {
    id: DeviceId,
    secret: DeviceSecret,
    keys: KeySet,
    pins: Pins,
    engine: Engine,
    local: MemoryStore,
    t: RemoteTransport,
    state: tempfile::TempDir,
}

impl Dev {
    fn new(store: &Arc<MemoryObjects>, space: &SpaceId, keys: &KeySet, name: &str) -> Self {
        Self::on(Arc::clone(store) as Arc<dyn ObjectStore>, space, keys, name)
    }

    fn on(store: Arc<dyn ObjectStore>, space: &SpaceId, keys: &KeySet, name: &str) -> Self {
        let state = tempfile::tempdir().unwrap();
        let id = DeviceId::random().unwrap();
        let t = RemoteTransport::new(store, space, id.clone(), Some(state.path())).unwrap().with_keys(keys.clone()).with_settle(0);
        Self {
            engine: Engine::new(space.clone(), id.clone(), name, keys.clone(), SyncState::default()),
            id,
            secret: DeviceSecret::generate().unwrap(),
            keys: keys.clone(),
            pins: Pins::default(),
            local: MemoryStore::default(),
            t,
            state,
        }
    }

    fn sync(&mut self) {
        self.engine.sync(&mut self.local, &self.t, TODAY).unwrap();
        self.t.flush().unwrap();
    }

    fn write(&mut self, p: &str, t: &str) {
        self.local.write(p, t).unwrap();
    }

    fn refresh(&mut self, space: &SpaceId) -> Option<KeyError> {
        let r = admin::refresh_keys(&self.t, space, &self.id, Some(&self.secret), &self.keys, &mut self.pins).unwrap();
        self.keys = r.keys.clone();
        self.engine.set_keys(r.keys.clone());
        self.t.set_rules(r.rules());
        self.t.set_removed(r.removed.clone());
        r.stuck.map(|(_, w)| w)
    }
}

fn vault() -> (Arc<MemoryObjects>, SpaceId, KeySet) {
    let store = Arc::new(MemoryObjects::new());
    let space = SpaceId::random().unwrap();
    let key = VaultKey::generate().unwrap();
    let wrapped = WrappedKey::wrap(&key, "pass phrase", KdfParams::TEST).unwrap();
    remote::create_space(&*store, &space, &wrapped).unwrap();
    (store, space, KeySet::new(&key))
}

fn objects_of(store: &MemoryObjects, space: &SpaceId, dev: &DeviceId) -> usize {
    store
        .keys()
        .iter()
        .filter(|k| k.contains(&format!("{space}/devices/{dev}/")) && Path::new(k.as_str()).extension().is_some_and(|e| e == "rev"))
        .count()
}

#[test]
fn compaction_in_storage_frees_old_objects_and_an_offline_device_catches_up() {
    let (store, space, keys) = vault();
    let (mut a, mut b) = (Dev::new(&store, &space, &keys, "a"), Dev::new(&store, &space, &keys, "b"));
    a.write("Shared.md", "top\n\nmiddle\n\nbottom\n");
    a.sync();
    let mut c = Dev::new(&store, &space, &keys, "c");
    c.sync();
    c.write("Shared.md", "top\n\nmiddle\n\nbottom\nfrom c, offline\n");
    for i in 0..20 {
        a.write("Shared.md", &format!("top {i}\n\nmiddle\n\nbottom\n"));
        a.sync();
        b.write("B.md", &format!("b {i}\n"));
        b.sync();
    }
    a.sync();
    let before = objects_of(&store, &space, &a.id);
    assert!(before >= 21);
    let Compacted::Done(m) = a.t.compact(ALL, true).unwrap() else { panic!("no snapshot") };
    assert!(m.stats.dropped >= 30, "{:?}", m.stats);
    assert!(store.keys().iter().any(|k| k.ends_with(&format!("snapshots/{}/manifest", m.name()))));
    b.sync();
    assert_eq!(b.t.generation().unwrap().0.name(), m.name());
    a.t = RemoteTransport::new(Arc::clone(&store) as Arc<dyn ObjectStore>, &space, a.id.clone(), Some(a.state.path()))
        .unwrap()
        .with_keys(keys.clone())
        .with_settle(0);
    a.sync();
    assert!(objects_of(&store, &space, &a.id) < before, "old objects deleted");
    c.sync();
    assert_eq!(c.local.read("Shared.md").unwrap(), "top 19\n\nmiddle\n\nbottom\nfrom c, offline\n");
    assert_eq!(c.local.read("B.md").unwrap(), "b 19\n");
    let mut d = Dev::new(&store, &space, &keys, "d");
    d.sync();
    a.sync();
    assert_eq!(d.local.read("Shared.md"), c.local.read("Shared.md"), "a newcomer starts from the snapshot");
    assert_eq!(d.local.read("B.md").unwrap(), "b 19\n");
}

#[test]
fn concurrent_compaction_in_storage_leaves_one_winner() {
    let (store, space, keys) = vault();
    let (mut a, mut b) = (Dev::new(&store, &space, &keys, "a"), Dev::new(&store, &space, &keys, "b"));
    a.t = RemoteTransport::new(Arc::clone(&store) as Arc<dyn ObjectStore>, &space, a.id.clone(), Some(a.state.path()))
        .unwrap()
        .with_keys(keys.clone())
        .with_settle(3600);
    for i in 0..5 {
        a.write("A.md", &format!("{i}\n"));
        a.sync();
        b.write("B.md", &format!("{i}\n"));
        b.sync();
    }
    a.sync();
    b.sync();
    let tip_key = format!("quire-sync/{space}/tips/{}", a.id);
    let old_tip = store.get(&tip_key, 1 << 20).unwrap();
    let Compacted::Done(ma) = a.t.compact(ALL, true).unwrap() else { panic!() };
    let held: Vec<(String, Vec<u8>)> = store.dump().into_iter().filter(|(k, _)| k.contains("/snapshots/")).collect();
    let new_tip = store.get(&tip_key, 1 << 20).unwrap();
    for (k, _) in &held {
        store.set_raw(k, None);
    }
    store.set_raw(&tip_key, old_tip);
    let Compacted::Done(mb) = b.t.compact(ALL, true).unwrap() else { panic!("B's own") };
    for (k, v) in held {
        store.set_raw(&k, Some(v));
    }
    store.set_raw(&tip_key, new_tip);
    a.sync();
    b.sync();
    a.sync();
    let winner = if a.id < b.id { ma.name() } else { mb.name() };
    assert_eq!(a.t.generation().unwrap().0.name(), winner);
    assert_eq!(b.t.generation().unwrap().0.name(), winner);
    let mut c = Dev::new(&store, &space, &keys, "c");
    c.sync();
    for d in [&a, &b, &c] {
        assert_eq!((d.local.read("A.md").unwrap(), d.local.read("B.md").unwrap()), ("4\n".to_string(), "4\n".to_string()));
    }
    a.write("A.md", "after\n");
    a.sync();
    b.write("B.md", "after\n");
    b.sync();
    a.sync();
    c.sync();
    assert_eq!((c.local.read("A.md").unwrap(), c.local.read("B.md").unwrap()), ("after\n".to_string(), "after\n".to_string()));
    assert!(matches!(c.t.compact(ALL, true).unwrap(), Compacted::Settling { .. } | Compacted::Done(_)));
}

#[test]
fn a_removed_device_cant_read_new_objects_or_get_its_own_taken() {
    let (store, space, keys) = vault();
    let (mut a, mut b, mut r) =
        (Dev::new(&store, &space, &keys, "a"), Dev::new(&store, &space, &keys, "b"), Dev::new(&store, &space, &keys, "r"));
    for d in [&a, &b, &r] {
        admin::publish_self(&d.t, &space, &d.id, &d.secret, "x", &d.keys).unwrap();
    }
    for d in [&mut a, &mut b, &mut r] {
        assert!(d.refresh(&space).is_none());
    }
    a.write("Old.md", "before\n");
    a.sync();
    b.sync();
    r.sync();
    let removal = Removal {
        space: &space,
        me: &a.id,
        secret: &a.secret,
        keys: &a.keys,
        target: &r.id,
        passphrase: "new pass",
        kdf: KdfParams::TEST,
        removed: &BTreeSet::new(),
    };
    admin::remove_device(&a.t, &removal, &mut a.pins).unwrap();
    assert!(a.refresh(&space).is_none());
    a.write("New.md", "secret after removal\n");
    a.sync();
    b.sync();
    assert!(b.t.take_key_news());
    assert!(b.refresh(&space).is_none());
    b.sync();
    assert_eq!(b.local.read("New.md").unwrap(), "secret after removal\n");
    assert_eq!(r.refresh(&space), Some(KeyError::Removed));
    let _ = r.engine.sync(&mut r.local, &r.t, TODAY);
    assert!(r.local.read("New.md").is_none(), "the removed device can't open what came after");
    assert_eq!(r.local.read("Old.md").unwrap(), "before\n");
    r.write("Planted.md", "planted\n");
    let _ = r.engine.sync(&mut r.local, &r.t, TODAY);
    let _ = r.t.flush();
    a.sync();
    b.sync();
    assert!(a.local.read("Planted.md").is_none() && b.local.read("Planted.md").is_none(), "what a removed device uploads is ignored");
}

#[test]
fn after_a_key_change_a_remote_device_seals_with_the_new_key() {
    let s3 = MockServer::start(Kind::S3 {
        bucket: "notes".into(),
        access_key: "AKIDQUIRE".into(),
        secret_key: "s3cr3t/key+".into(),
        region: "eu-central-1".into(),
    });
    let dav = MockServer::start(Kind::WebDav { user: "asha".into(), password: "app pass".into() });
    let s3_store = S3Config {
        endpoint: s3.origin(),
        region: "eu-central-1".into(),
        bucket: "notes".into(),
        prefix: "vault".into(),
        virtual_hosted: false,
        allow_http: false,
    };
    let s3_creds = S3Credentials { access_key: "AKIDQUIRE".into(), secret_key: Zeroizing::new("s3cr3t/key+".into()), session_token: None };
    let dav_creds = WebDavCredentials { user: "asha".into(), password: Zeroizing::new("app pass".into()) };
    let stores: [Arc<dyn ObjectStore>; 2] = [
        Arc::new(S3Store::new(s3_store, s3_creds).unwrap().with_retry(Retry::QUICK)),
        Arc::new(WebDavStore::new(&WebDavConfig { url: dav.dav_url(), allow_http: false }, &dav_creds).unwrap().with_retry(Retry::QUICK)),
    ];
    for store in stores {
        let space = SpaceId::random().unwrap();
        let key = VaultKey::generate().unwrap();
        remote::create_space(&*store, &space, &WrappedKey::wrap(&key, "pass phrase", KdfParams::TEST).unwrap()).unwrap();
        let keys = KeySet::new(&key);
        let (mut a, mut b, mut r) = (
            Dev::on(Arc::clone(&store), &space, &keys, "a"),
            Dev::on(Arc::clone(&store), &space, &keys, "b"),
            Dev::on(Arc::clone(&store), &space, &keys, "r"),
        );
        for d in [&mut a, &mut b, &mut r] {
            admin::publish_self(&d.t, &space, &d.id, &d.secret, "x", &d.keys).unwrap();
            assert!(d.refresh(&space).is_none());
            d.sync();
        }
        let removal = Removal {
            space: &space,
            me: &a.id,
            secret: &a.secret,
            keys: &a.keys,
            target: &r.id,
            passphrase: "new pass",
            kdf: KdfParams::TEST,
            removed: &BTreeSet::new(),
        };
        admin::remove_device(&a.t, &removal, &mut a.pins).unwrap();
        assert!(a.refresh(&space).is_none());
        a.write("New.md", "after the removal\n");
        a.sync();
        b.sync();
        assert!(b.t.take_key_news());
        assert!(b.refresh(&space).is_none());
        assert_eq!(b.keys.current(), 1);
        b.write("From B.md", "sent under the new key\n");
        b.sync();
        let sealed_by_b = store.get(&format!("quire-sync/{space}/devices/{}/{:012}.rev", b.id, 1), 1 << 20).unwrap().unwrap();
        let sealed_by_b = remote::decode_object(&sealed_by_b).unwrap().sealed;
        assert_eq!(quire_sync::crypto::sealed_epoch(&sealed_by_b), Ok(1));
        assert_eq!(b.local.read("New.md").unwrap(), "after the removal\n");
        a.sync();
        assert_eq!(a.local.read("From B.md").unwrap(), "sent under the new key\n");
    }
}

#[test]
fn a_stored_vault_of_another_format_is_refused_and_left_as_it_is() {
    let (store, space, keys) = vault();
    let key = format!("quire-sync/{space}/space.json");
    let written: serde_json::Value = serde_json::from_slice(&store.get(&key, 1 << 20).unwrap().unwrap()).unwrap();
    for (min_reader, says) in [(4, "older Quire"), (99, "update Quire")] {
        let mut other = written.clone();
        other["min_reader"] = min_reader.into();
        store.set_raw(&key, Some(serde_json::to_vec(&other).unwrap()));
        let before = store.dump();
        let mut d = Dev::new(&store, &space, &keys, "d");
        d.write("Mine.md", "mine\n");
        let syncing = d.engine.sync(&mut d.local, &d.t, TODAY).unwrap_err().to_string();
        let publishing = admin::publish_self(&d.t, &space, &d.id, &d.secret, "d", &d.keys).unwrap_err().to_string();
        let joining = remote::wrapped_key(&*store, &space).unwrap_err().to_string();
        let listing = remote::list_spaces(&*store).unwrap_err().to_string();
        for refused in [syncing, publishing, joining, listing] {
            assert!(refused.contains(says), "{min_reader}: {refused}");
        }
        assert_eq!(store.dump(), before);
        assert_eq!(d.local.read("Mine.md").unwrap(), "mine\n");
    }
}
