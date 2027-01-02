// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use chacha20poly1305::aead::{Aead, Error as AeadError, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::{Zeroize, ZeroizeOnDrop};

pub const SEALED_V1: u8 = 1;
pub const SEALED_V2: u8 = 2;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const VERSION_LEN: usize = 1;
const EPOCH_LEN: usize = size_of::<u32>();
const SEALED_V2_HEADER_LEN: usize = VERSION_LEN + EPOCH_LEN;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CryptoError {
    #[error("the data was changed or belongs somewhere else")]
    Tampered,
    #[error("wrong passphrase")]
    WrongPassphrase,
    #[error("unknown format version {0}")]
    UnknownVersion(u8),
    #[error("the data is too short")]
    Truncated,
    #[error("that recovery key isn't valid")]
    BadRecoveryKey,
    #[error("the system couldn't provide random numbers")]
    NoRandomness,
    #[error("this device doesn't have the vault's key {0} (it changed when a device was removed)")]
    UnknownEpoch(u32),
    #[error("the vault's sync format was lowered in the storage; sync stopped so nothing is sealed with an old key")]
    Downgraded,
}

pub(crate) fn random_bytes<const N: usize>() -> Result<[u8; N], CryptoError> {
    quire_base::rand::bytes().map_err(|quire_base::rand::NoRandomness| CryptoError::NoRandomness)
}

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct VaultKey([u8; 32]);

impl std::fmt::Debug for VaultKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VaultKey(…)")
    }
}

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct Keys {
    content: [u8; 32],
    blob_id: [u8; 32],
    mac: [u8; 32],
}

impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Keys(…)")
    }
}

impl VaultKey {
    pub fn generate() -> Result<Self, CryptoError> {
        Ok(Self(random_bytes()?))
    }

    pub const fn from_bytes(b: [u8; 32]) -> Self {
        Self(b)
    }

    pub fn keys(&self) -> Keys {
        let expand = |info: &[u8]| derive32(VAULT_KEYS, &self.0, info);
        Keys { content: expand(b"content"), blob_id: expand(b"blob-id"), mac: expand(b"mac") }
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn recovery_key(&self) -> RecoveryKey {
        RecoveryKey::encode(&self.0)
    }

    pub fn from_recovery_key(text: &str) -> Result<Self, CryptoError> {
        RecoveryKey::decode(text).map(Self)
    }
}

impl Keys {
    pub fn seal(&self, plain: &[u8], aad: &[u8]) -> Result<Vec<u8>, CryptoError> {
        seal_with(&self.content, plain, aad)
    }

    pub fn open(&self, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, CryptoError> {
        open_with(&self.content, sealed, aad).map_err(without_a_passphrase)
    }

    pub fn seal_epoch(&self, epoch: u32, plain: &[u8], aad: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let sealed_v1 = seal_with(&self.content, plain, aad)?;
        let mut out = Vec::with_capacity(sealed_v1.len() + EPOCH_LEN);
        out.push(SEALED_V2);
        out.extend_from_slice(&epoch.to_le_bytes());
        out.extend_from_slice(&sealed_v1[VERSION_LEN..]);
        Ok(out)
    }

    pub fn open_epoch(&self, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let rest = sealed.get(SEALED_V2_HEADER_LEN..).ok_or(CryptoError::Truncated)?;
        if sealed.first() != Some(&SEALED_V2) {
            return Err(CryptoError::UnknownVersion(sealed.first().copied().unwrap_or(0)));
        }
        let mut sealed_v1 = Vec::with_capacity(VERSION_LEN + rest.len());
        sealed_v1.push(SEALED_V1);
        sealed_v1.extend_from_slice(rest);
        self.open(&sealed_v1, aad)
    }

    pub fn mac(&self, purpose: &str, data: &[u8]) -> [u8; 32] {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.mac).unwrap_or_else(|_| unreachable!("HMAC takes any key length"));
        mac.update(purpose.as_bytes());
        mac.update(&[0]);
        mac.update(data);
        mac.finalize().into_bytes().into()
    }

    pub fn verify_mac(&self, purpose: &str, data: &[u8], tag: &[u8]) -> bool {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.mac).unwrap_or_else(|_| unreachable!("HMAC takes any key length"));
        mac.update(purpose.as_bytes());
        mac.update(&[0]);
        mac.update(data);
        mac.verify_slice(tag).is_ok()
    }

    pub fn blob_id(&self, plain: &[u8]) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.blob_id).unwrap_or_else(|_| unreachable!("HMAC takes any key length"));
        mac.update(plain);
        hex(&mac.finalize().into_bytes())
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct HkdfSalt(&'static str);

pub(crate) const VAULT_KEYS: HkdfSalt = HkdfSalt("quire-sync v1");
pub(crate) const KEY_BOX: HkdfSalt = HkdfSalt("quire-sync key box v1");

pub(crate) fn derive32(salt: HkdfSalt, ikm: &[u8], info: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    hkdf::Hkdf::<Sha256>::new(Some(salt.0.as_bytes()), ikm)
        .expand(info, &mut out)
        .unwrap_or_else(|_| unreachable!("32 bytes is a valid HKDF-SHA256 output length"));
    out
}

pub fn sealed_epoch(sealed: &[u8]) -> Option<u32> {
    match *sealed.first()? {
        SEALED_V1 => Some(0),
        SEALED_V2 => Some(u32::from_le_bytes(sealed.get(VERSION_LEN..SEALED_V2_HEADER_LEN)?.try_into().ok()?)),
        _ => None,
    }
}

pub(crate) fn without_a_passphrase(e: CryptoError) -> CryptoError {
    if e == CryptoError::WrongPassphrase { CryptoError::Tampered } else { e }
}

pub(crate) fn seal_with(key: &[u8; 32], plain: &[u8], aad: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let nonce: [u8; NONCE_LEN] = random_bytes()?;
    let cipher = XChaCha20Poly1305::new(key.into());
    let ct = cipher.encrypt(&XNonce::from(nonce), Payload { msg: plain, aad }).map_err(|AeadError| CryptoError::Tampered)?;
    let mut out = Vec::with_capacity(VERSION_LEN + NONCE_LEN + ct.len());
    out.push(SEALED_V1);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

pub(crate) fn open_with(key: &[u8; 32], sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let (&version, rest) = sealed.split_first().ok_or(CryptoError::Truncated)?;
    if version != SEALED_V1 {
        return Err(CryptoError::UnknownVersion(version));
    }
    if rest.len() < NONCE_LEN + TAG_LEN {
        return Err(CryptoError::Truncated);
    }
    let (nonce, ct) = rest.split_at(NONCE_LEN);
    let cipher = XChaCha20Poly1305::new(key.into());
    let nonce = XNonce::try_from(nonce).ok().ok_or(CryptoError::Truncated)?;
    cipher.decrypt(&nonce, Payload { msg: ct, aad }).map_err(|AeadError| CryptoError::WrongPassphrase)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    pub memory_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
}

impl KdfParams {
    pub const DEFAULT: Self = Self { memory_kib: 64 * 1024, iterations: 3, parallelism: 1 };
    pub const TEST: Self = Self { memory_kib: 64, iterations: 1, parallelism: 1 };
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WrappedKey {
    pub kdf: KdfParams,
    #[serde(with = "hex_bytes")]
    pub salt: Vec<u8>,
    #[serde(with = "hex_bytes")]
    pub sealed: Vec<u8>,
}

fn passphrase_key(passphrase: &str, salt: &[u8], p: KdfParams) -> Result<[u8; 32], CryptoError> {
    #[expect(clippy::map_err_ignore, reason = "settings or a salt Argon2 refuses are damaged data; `Tampered` carries no detail")]
    let params = argon2::Params::new(p.memory_kib, p.iterations, p.parallelism, Some(32)).map_err(|_| CryptoError::Tampered)?;
    let argon = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut key_never_predictable: [u8; 32] = random_bytes()?;
    #[expect(clippy::map_err_ignore, reason = "settings or a salt Argon2 refuses are damaged data; `Tampered` carries no detail")]
    argon.hash_password_into(passphrase.as_bytes(), salt, &mut key_never_predictable).map_err(|_| CryptoError::Tampered)?;
    Ok(key_never_predictable)
}

const WRAP_AAD: &[u8] = b"quire-sync vault key v1";

impl WrappedKey {
    pub fn wrap(key: &VaultKey, passphrase: &str, kdf: KdfParams) -> Result<Self, CryptoError> {
        let salt: [u8; 16] = random_bytes()?;
        let mut k = passphrase_key(passphrase, &salt, kdf)?;
        let sealed = seal_with(&k, &key.0, WRAP_AAD);
        k.zeroize();
        Ok(Self { kdf, salt: salt.to_vec(), sealed: sealed? })
    }

    pub fn unwrap(&self, passphrase: &str) -> Result<VaultKey, CryptoError> {
        let mut k = passphrase_key(passphrase, &self.salt, self.kdf)?;
        let opened = open_with(&k, &self.sealed, WRAP_AAD);
        k.zeroize();
        let mut bytes = opened?;
        let arr: Option<[u8; 32]> = bytes.as_slice().try_into().ok();
        bytes.zeroize();
        Ok(VaultKey(arr.ok_or(CryptoError::Tampered)?))
    }
}

#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct RecoveryKey(String);

impl std::fmt::Debug for RecoveryKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RecoveryKey(…)")
    }
}

impl std::fmt::Display for RecoveryKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl RecoveryKey {
    fn encode(key: &[u8; 32]) -> Self {
        Self(quire_base::recovery::encode(key))
    }

    fn decode(text: &str) -> Result<[u8; 32], CryptoError> {
        quire_base::recovery::decode(text).ok_or(CryptoError::BadRecoveryKey)
    }
}

pub(crate) use quire_base::enc::{hex, unhex};

pub(crate) mod hex_bytes {
    use serde::{Deserialize, Deserializer, Serializer};

    pub(crate) fn serialize<S: Serializer>(b: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::hex(b))
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        super::unhex(&s).ok_or_else(|| serde::de::Error::custom("bad hex"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_keys_never_change() {
        assert_eq!(hex(&derive32(VAULT_KEYS, &[0x42; 32], b"content")), "a5eba1220393bb99fa302d4f54dd975dfc9491ea661df813e9fc87debcfdf520");
        assert_eq!(hex(&derive32(VAULT_KEYS, &[0x07; 32], b"blob-id")), "a4b690a17dff605ab2531afdd27ffcca8709bc400b50bca08aa147d671d28023");
        assert_eq!(hex(&derive32(VAULT_KEYS, &[0x07; 32], b"mac")), "656b285460ae40192e4d5c51fe87880799eebf03cf51d586c33b2517e010b8b1");
        assert_eq!(hex(&derive32(KEY_BOX, &[0x42; 64], b"ctx")), "018441a7e2dea27959427175aac6840fb4a4954368463de8eaf1e4fd9e91cf08");
        assert_eq!(hex(&derive32(KEY_BOX, &[0xa5; 200], b"")), "2f9a69225e3bb4922dd8dfddcb44a744c38801e4dd98ad01af02db2a71b2e336");
    }

    #[test]
    fn a_record_opens_only_unchanged_where_it_belongs_with_its_own_key() {
        let k = VaultKey::generate().unwrap().keys();
        let sealed = k.seal(b"# Plan\nShip it.", b"space/file/rev").unwrap();
        assert_eq!(k.open(&sealed, b"space/file/rev").unwrap(), b"# Plan\nShip it.");
        assert_ne!(sealed, k.seal(b"# Plan\nShip it.", b"space/file/rev").unwrap(), "every record has its own nonce");
        assert_eq!(k.open(&sealed, b"space/file/other"), Err(CryptoError::Tampered));
        let mut one_bit_flipped = sealed.clone();
        let last = one_bit_flipped.len() - 1;
        one_bit_flipped[last] ^= 1;
        assert_eq!(k.open(&one_bit_flipped, b"space/file/rev"), Err(CryptoError::Tampered));
        let another_vaults = VaultKey::generate().unwrap().keys();
        assert_eq!(another_vaults.open(&sealed, b"space/file/rev"), Err(CryptoError::Tampered));
        assert_eq!(k.open(&sealed[..10], b"x"), Err(CryptoError::Truncated));
        let mut from_the_future = sealed;
        from_the_future[0] = 9;
        assert_eq!(k.open(&from_the_future, b"space/file/rev"), Err(CryptoError::UnknownVersion(9)));
    }

    #[test]
    fn subkeys_are_stable_and_distinct() {
        let vk = VaultKey::from_bytes([7; 32]);
        let (a, b) = (vk.keys(), vk.keys());
        assert_eq!(a.blob_id(b"img"), b.blob_id(b"img"));
        assert_ne!(a.blob_id(b"img"), a.blob_id(b"img2"));
        assert_ne!(a.content, a.blob_id);
        assert_eq!(&a.blob_id(b"")[..16], &VaultKey::from_bytes([7; 32]).keys().blob_id(b"")[..16]);
        assert_ne!(VaultKey::from_bytes([8; 32]).keys().blob_id(b""), a.blob_id(b""));
    }

    #[test]
    fn a_wrapped_key_opens_only_with_its_passphrase() {
        let vk = VaultKey::generate().unwrap();
        let w = WrappedKey::wrap(&vk, "correct horse battery staple", KdfParams::TEST).unwrap();
        let back = w.unwrap("correct horse battery staple").unwrap();
        assert_eq!(back.0, vk.0);
        assert_eq!(w.unwrap("wrong").unwrap_err(), CryptoError::WrongPassphrase);
        let json = serde_json::to_string(&w).unwrap();
        assert!(!json.contains("correct horse"));
        let w2: WrappedKey = serde_json::from_str(&json).unwrap();
        assert_eq!(w2, w);
    }

    #[test]
    fn recovery_key_round_trips_and_catches_typos() {
        let vk = VaultKey::generate().unwrap();
        let rk = vk.recovery_key().to_string();
        assert_eq!(rk.len(), 56 + 13, "{rk}");
        assert_eq!(VaultKey::from_recovery_key(&rk).unwrap().0, vk.0);
        let lower_case_with_spaces_and_o_for_zero = rk.to_lowercase().replace('-', " ").replace('0', "o");
        assert_eq!(VaultKey::from_recovery_key(&lower_case_with_spaces_and_o_for_zero).unwrap().0, vk.0);
        let mut chars: Vec<char> = rk.chars().collect();
        chars[5] = if chars[5] == 'A' { 'B' } else { 'A' };
        let one_wrong_character: String = chars.into_iter().collect();
        assert_eq!(VaultKey::from_recovery_key(&one_wrong_character).unwrap_err(), CryptoError::BadRecoveryKey);
        assert!(VaultKey::from_recovery_key("ABCD").is_err());
        assert!(format!("{vk:?} {:?}", vk.recovery_key()).find(&rk[..8]).is_none(), "secrets don't print");
    }

    #[test]
    fn what_the_first_format_sealed_still_opens() {
        let k = VaultKey::from_bytes([42; 32]);
        let sealed =
            unhex("01a5cb39c65a5e507654a7bf1ad0188f2139bdd04507ba67671d9d47e2b7ab3c8c96007bad38dfb84e01651ec04d160ac31772e963ac").unwrap();
        assert_eq!(k.keys().open(&sealed, b"aad").unwrap(), b"quire sync v1");
        assert_eq!(k.keys().blob_id(b"img"), "96e6836f6056f5aa0a9a3f01f25101b750df8a237cdb2d4b5b4c678ca9a95f91");
        let wrapped: WrappedKey = serde_json::from_str(
            r#"{"kdf":{"memory_kib":64,"iterations":1,"parallelism":1},"salt":"e9c8ff6dc2eaa5747f949be234a182db","sealed":"01bb651f7510434d487f3c5c83971a0b613e9e52d910adac9acf4192eb4f632706cd3b0cca5ff2641cf3b29c6eb1272aafd2fc188171b25b0caf11338fdaab7072e3e8395ad1d182c3"}"#,
        )
        .unwrap();
        assert_eq!(wrapped.unwrap("pass").unwrap().0, [42; 32]);
        assert_eq!(k.recovery_key().to_string(), "58N2-MAHA-58N2-MAHA-58N2-MAHA-58N2-MAHA-58N2-MAHA-58N2-MAHA-58N0-ME2E");
    }

    #[test]
    fn hex_round_trip() {
        assert_eq!(unhex(&hex(&[0, 1, 254, 255])).unwrap(), vec![0, 1, 254, 255]);
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
    }
}
