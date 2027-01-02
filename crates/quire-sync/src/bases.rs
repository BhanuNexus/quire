// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest as _, Sha256};

fn write_as_hex<S: Serializer>(b: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&quire_base::enc::hex(b))
}

fn read_from_hex<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
    let s = String::deserialize(d)?;
    parse_hex(&s).ok_or_else(|| serde::de::Error::custom("expected 64 hex digits"))
}

fn parse_hex(s: &str) -> Option<[u8; 32]> {
    quire_base::enc::unhex(s)?.try_into().ok()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Print(#[serde(serialize_with = "write_as_hex", deserialize_with = "read_from_hex")] pub [u8; 32]);

impl Print {
    pub fn of(text: &str) -> Self {
        Self(Sha256::digest(text.as_bytes()).into())
    }

    pub fn to_hex(self) -> String {
        quire_base::enc::hex(&self.0)
    }

    pub fn from_hex(s: &str) -> Option<Self> {
        parse_hex(s).map(Self)
    }
}

impl std::fmt::Debug for Print {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Print({})", &self.to_hex()[..12])
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Stamp(#[serde(serialize_with = "write_as_hex", deserialize_with = "read_from_hex")] pub [u8; 32]);

impl std::fmt::Debug for Stamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Stamp({})", &quire_base::enc::hex(&self.0)[..12])
    }
}

pub trait Bases: Send {
    fn get(&self, p: &Print) -> Result<Option<String>, String>;
    fn put(&mut self, p: Print, text: &str) -> Result<(), String>;
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryBases(pub BTreeMap<Print, String>);

impl Bases for MemoryBases {
    fn get(&self, p: &Print) -> Result<Option<String>, String> {
        Ok(self.0.get(p).cloned())
    }

    fn put(&mut self, p: Print, text: &str) -> Result<(), String> {
        self.0.entry(p).or_insert_with(|| text.to_string());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_print_is_written_as_64_hex_digits() {
        assert_eq!(Print::from_hex(&Print::of("x").to_hex()), Some(Print::of("x")));
        assert_eq!(Print::from_hex("zz"), None);
        let json = serde_json::to_string(&Print::of("x")).unwrap();
        assert_eq!(json, format!("\"{}\"", Print::of("x").to_hex()));
        assert!(serde_json::from_str::<Print>("\"abc\"").is_err());
    }
}
