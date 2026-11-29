// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Device keys and sealed boxes made by Quire 0.13 (x25519-dalek 2) still
//! give the same public keys and shared secrets, and still open: a change of
//! the X25519 library must never lock a device out of its vault
//! (`docs/design/0.13-sync.md` §2). Every vector below was computed with
//! x25519-dalek 2.0.1 before the move to 3, and `fixtures/epoch-record-0.13.json`
//! is a key change (device C removed) written by 0.13's `EpochRecord::make`.
#![allow(
    clippy::unwrap_used,
    clippy::tests_outside_test_module,
    reason = "an integration test: its tests sit at the top level, and it unwraps to fail the test"
)]

use quire_sync::keyring::{self, DeviceSecret, KeyError};
use quire_sync::{DeviceId, EpochRecord, KeySet, Pins, VaultKey};

fn unhex32(s: &str) -> [u8; 32] {
    unhex(s).try_into().unwrap()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

/// Device secrets as the keychain holds them (hex), and their 0.13 public keys.
const SECRET_A: &str = "a8abababababababababababababababababababababababababababababab6b";
const SECRET_B: &str = "c8cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd4d";
const SECRET_C: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f00112233445566778899aabbccddeeff0";
const PUBLIC_A: &str = "e3712d851a0e5d79b831c5e34ab22b41a198171de209b8b8faca23a11c624859";
const PUBLIC_B: &str = "b5bea823d9c9ff576091c54b7c596c0ae296884f0e150290e88455d7fba6126f";
const PUBLIC_C: &str = "e5a55cd126059b396ce28c59a9595976c0a493905853e4ab9780c78a5ad88401";

fn device(secret: &str) -> DeviceSecret {
    DeviceSecret::from_hex(secret).unwrap()
}

#[test]
fn rfc_7748_vector() {
    // RFC 7748 §6.1.
    let alice = x25519_dalek::StaticSecret::from(unhex32("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a"));
    let bob = x25519_dalek::StaticSecret::from(unhex32("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb"));
    let (alice_pub, bob_pub) = (x25519_dalek::PublicKey::from(&alice), x25519_dalek::PublicKey::from(&bob));
    assert_eq!(alice_pub.to_bytes(), unhex32("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"));
    assert_eq!(bob_pub.to_bytes(), unhex32("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f"));
    let shared = unhex32("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
    assert_eq!(alice.diffie_hellman(&bob_pub).to_bytes(), shared);
    assert_eq!(bob.diffie_hellman(&alice_pub).to_bytes(), shared);
}

#[test]
fn rfc_7748_vector_through_device_secrets() {
    let alice = device("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
    let bob = device("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb");
    assert_eq!(alice.public(), unhex32("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"));
    assert_eq!(bob.public(), unhex32("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f"));
    // Both agreements of a box between them: it opens only if each side
    // derives the RFC's shared secret the same way.
    let (eph, sealed) = keyring::seal_to(&alice, &bob.public(), b"rfc", b"ctx").unwrap();
    assert_eq!(keyring::open_from(&bob, &alice.public(), &eph, &sealed, b"ctx").unwrap(), b"rfc");
}

/// Secrets whose bits clamping changes (all ones; the low three bits and
/// the top bit set): the public keys 0.13 derived, so clamping still happens
/// where it did (also checked against Python's `cryptography`).
#[test]
fn unclamped_secrets_give_the_0_13_public_keys() {
    for (hex, public) in [
        ("ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff", PUBLIC_ALL_ONES),
        ("0700000000000000000000000000000000000000000000000000000000000080", PUBLIC_LOW_BITS),
    ] {
        assert_eq!(device(hex).public(), unhex32(public), "{hex}");
        assert_eq!(x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(unhex32(hex))).to_bytes(), unhex32(public));
    }
}

const PUBLIC_ALL_ONES: &str = "847c0d2c375234f365e660955187a3735a0f7613d1609d3a6a4d8c53aeaa5a22";
const PUBLIC_LOW_BITS: &str = "2fe57da347cd62431528daac5fbb290730fff684afc4cfc2ed90995f58cb3b74";

#[test]
fn a_0_13_device_secret_has_the_same_public_key() {
    assert_eq!(device(SECRET_A).public(), unhex32(PUBLIC_A));
    assert_eq!(device(SECRET_B).public(), unhex32(PUBLIC_B));
    assert_eq!(device(SECRET_C).public(), unhex32(PUBLIC_C));
    // The keychain form round-trips.
    assert_eq!(device(SECRET_A).to_hex().as_str(), SECRET_A);
}

#[test]
fn the_shared_secret_is_the_one_0_13_derived() {
    // A secret that needs clamping (every bit pattern of a stored key must
    // still mean the same scalar).
    let s = x25519_dalek::StaticSecret::from([0xab; 32]);
    let ss = s.diffie_hellman(&x25519_dalek::PublicKey::from(unhex32(PUBLIC_B)));
    assert!(ss.was_contributory());
    assert_eq!(ss.to_bytes(), unhex32("235101b705734aae8d4c2d9d0f1baf90bbb2a8c233d831a80d43815bb47ead10"));
}

const BOX_CONTEXT: &[u8] = b"quire-sync/compat-test";
const BOX_EPH: &str = "1f1cc8fa0f5183625a0b5fcc333b22f94a5c6047eb0c03082d86d1ead1503301";
const BOX_SEALED: &str =
    "015f719851ee901986b0b0aa5f6a5f2114129935bd75a6ebbae5706bb863d688ecb366febbdc96feea2e38cb733d7750d7a71dddab90d76c3f47d74e542d";

#[test]
fn a_box_sealed_by_0_13_opens() {
    // Sealed by A for B with 0.13's `seal_to`: opening it needs both
    // agreements (ephemeral and static) to give 0.13's shared secrets.
    let (b, eph, sealed) = (device(SECRET_B), unhex32(BOX_EPH), unhex(BOX_SEALED));
    let plain = keyring::open_from(&b, &unhex32(PUBLIC_A), &eph, &sealed, BOX_CONTEXT).unwrap();
    assert_eq!(plain, b"quire 0.13 device box");
    // Nobody else opens it.
    assert!(keyring::open_from(&device(SECRET_C), &unhex32(PUBLIC_A), &eph, &sealed, BOX_CONTEXT).is_err());
}

#[test]
fn low_order_points_are_still_refused() {
    // Agreements with these give a non-contributory (all-zero) secret.
    let b = device(SECRET_B);
    let (eph, sealed) = (unhex32(BOX_EPH), unhex(BOX_SEALED));
    // The small-order points of Curve25519 and their non-canonical forms
    // (as listed by libsodium and in Bernstein's curve25519 notes).
    for point in [
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0100000000000000000000000000000000000000000000000000000000000000",
        "e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800",
        "5f9c95bca3508c24b1d0b1559c83ef5b04445cc4581c8e86d8224eddd09f1157",
        "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        "cdeb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b880",
        "4c9c95bca3508c24b1d0b1559c83ef5b04445cc4581c8e86d8224eddd09f11d7",
        "d9ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
        "daffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
        "dbffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
    ] {
        let point = unhex32(point);
        assert_eq!(keyring::open_from(&b, &point, &eph, &sealed, BOX_CONTEXT), Err(quire_sync::CryptoError::Tampered));
        assert_eq!(keyring::open_from(&b, &unhex32(PUBLIC_A), &point, &sealed, BOX_CONTEXT), Err(quire_sync::CryptoError::Tampered));
    }
}

fn record() -> EpochRecord {
    serde_json::from_str(include_str!("fixtures/epoch-record-0.13.json")).unwrap()
}

#[test]
fn a_0_13_key_change_is_taken_by_the_devices_that_stay() {
    let k0 = VaultKey::from_bytes([0x42; 32]);
    let k1 = unhex32("4d7e34ef49754e4fc1fc934fa10b05f06c9f7ddfadcbff00fc5a9f7bd333d077");
    let (a, b, c) = (
        DeviceId("aaaa0000aaaa0000aaaa0000aaaa0000".into()),
        DeviceId("bbbb0000bbbb0000bbbb0000bbbb0000".into()),
        DeviceId("cccc0000cccc0000cccc0000cccc0000".into()),
    );
    let mut pins = Pins::default();
    for (d, k) in [(&a, PUBLIC_A), (&b, PUBLIC_B), (&c, PUBLIC_C)] {
        assert!(pins.pin(d, &unhex32(k)));
    }
    let rec = record();
    let keys = KeySet::new(&k0);
    for (me, secret) in [(&a, SECRET_A), (&b, SECRET_B)] {
        let r = keyring::resolve(&keys, std::slice::from_ref(&rec), me, Some(&device(secret)), &pins);
        assert!(r.stuck.is_none(), "{me}: {:?}", r.stuck);
        assert_eq!(r.keys.current(), 1);
        assert_eq!(r.keys.raw(1).unwrap().as_bytes(), &k1);
        assert_eq!(r.keys.raw(0).unwrap().as_bytes(), k0.as_bytes());
    }
    // The removed device can't.
    let r = keyring::resolve(&keys, std::slice::from_ref(&rec), &c, Some(&device(SECRET_C)), &pins);
    assert_eq!(r.keys.current(), 0);
    assert_eq!(r.stuck.unwrap().1, KeyError::Removed);
    // The passphrase still opens it too.
    assert_eq!(rec.open_with_passphrase("compat pass").unwrap().as_bytes(), &k1);
}
