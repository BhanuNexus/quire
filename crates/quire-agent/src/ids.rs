// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

const CROCKFORD_BASE32: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const BITS_PER_CHAR: u32 = 5;
const TIME_CHARS: u32 = u64::BITS.div_ceil(BITS_PER_CHAR);
const RANDOM_CHARS: usize = 8;

fn sortable_time_part(ms: i64) -> String {
    let v = u64::try_from(ms.max(0)).unwrap_or(0);
    (0..TIME_CHARS)
        .rev()
        .map(|i| char::from(CROCKFORD_BASE32[usize::try_from((u128::from(v) >> (i * BITS_PER_CHAR)) & 31).unwrap_or(0)]))
        .collect()
}

fn random_part(n: usize) -> String {
    let mut bytes = vec![0_u8; n];
    if quire_base::rand::fill(&mut bytes).is_err() {
        fill_from_time_and_counter(&mut bytes);
    }
    bytes.iter().map(|b| char::from(CROCKFORD_BASE32[usize::from(b & 31)])).collect()
}

fn fill_from_time_and_counter(bytes: &mut [u8]) {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let mut x = u64::try_from(nanos & u128::from(u64::MAX)).unwrap_or(0) ^ COUNTER.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
    for b in bytes {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *b = x.to_le_bytes()[0];
    }
}

pub fn new_id(prefix: &str, now_ms: i64) -> String {
    format!("{prefix}{}{}", sortable_time_part(now_ms), random_part(RANDOM_CHARS))
}

pub fn random_id(prefix: &str, n: usize) -> String {
    format!("{prefix}{}", random_part(n))
}

fn valid(s: &str, prefix: &str) -> bool {
    s.strip_prefix(prefix).is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric()))
}

macro_rules! id_type {
    ($name:ident, $prefix:literal) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            pub const PREFIX: &'static str = $prefix;

            pub fn new(now_ms: i64) -> Self {
                Self(new_id($prefix, now_ms))
            }

            pub fn parse(s: &str) -> Option<Self> {
                valid(s, $prefix).then(|| Self(s.to_string()))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl TryFrom<String> for $name {
            type Error = String;
            fn try_from(s: String) -> Result<Self, String> {
                Self::parse(&s).ok_or_else(|| format!("not a {} id: {s}", stringify!($name)))
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> Self {
                id.0
            }
        }
    };
}

id_type!(ProposalId, "p_");
id_type!(RunId, "r_");
id_type!(BatchId, "b_");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_sort_by_time_and_round_trip() {
        let a = ProposalId::new(1_793_000_000_000);
        let b = ProposalId::new(1_793_000_000_001);
        assert!(a < b);
        assert_eq!(a.as_str().len(), 2 + 13 + 8);
        assert!(a.as_str().starts_with("p_"));
        assert_ne!(ProposalId::new(5).as_str(), ProposalId::new(5).as_str(), "random part differs");
        let json = serde_json::to_string(&a).unwrap();
        assert_eq!(serde_json::from_str::<ProposalId>(&json).unwrap(), a);
        assert!(serde_json::from_str::<ProposalId>("\"r_X\"").is_err());
        assert!(ProposalId::parse("p_../../etc").is_none());
        assert_eq!(sortable_time_part(0), "0000000000000");
    }
}
