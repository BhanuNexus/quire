// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};

pub const DEFAULT_MAX_TOKENS: usize = 4_000;
const MIN_MAX_TOKENS: usize = 100;
pub const HARD_MAX_TOKENS: usize = 20_000;
pub(crate) const EST_BYTES_PER_TOKEN: usize = 3;
const MAX_U64_DIGITS: usize = 20;

pub const fn est_tokens(s: &str) -> usize {
    s.len().div_ceil(EST_BYTES_PER_TOKEN)
}

pub fn max_tokens(args: &Value, default: usize) -> usize {
    args.get("max_tokens")
        .and_then(Value::as_u64)
        .map_or(default, |n| usize::try_from(n).unwrap_or(HARD_MAX_TOKENS))
        .clamp(MIN_MAX_TOKENS, HARD_MAX_TOKENS)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub offset: usize,
    pub version: String,
    pub key: Option<String>,
}

impl Cursor {
    pub fn at(offset: usize, version: impl Into<String>) -> Self {
        Self { offset, version: version.into(), key: None }
    }

    pub fn encode(&self) -> String {
        let v = match &self.key {
            None => json!({ "o": self.offset, "v": self.version }),
            Some(k) => json!({ "o": self.offset, "v": self.version, "k": k }),
        };
        URL_SAFE_NO_PAD.encode(v.to_string())
    }

    pub fn decode(s: &str) -> Option<Self> {
        let bytes = URL_SAFE_NO_PAD.decode(s.trim()).ok()?;
        let v: Value = serde_json::from_slice(&bytes).ok()?;
        let key = match v.get("k") {
            None => None,
            Some(k) => Some(k.as_str()?.to_string()),
        };
        Some(Self { offset: usize::try_from(v.get("o")?.as_u64()?).ok()?, version: v.get("v")?.as_str()?.to_string(), key })
    }
}

pub fn fingerprint(tool: &str, args: &Value) -> String {
    let mut key = args.clone();
    if let Some(o) = key.as_object_mut() {
        o.remove("cursor");
    }
    format!("{tool}:{}", quire_app::vault::ContentHash::of(&key.to_string()).hex())
}

pub fn fingerprint_canonical(tool: &str, args: &Value, old_names: &[&str], canonical: &[(&str, Value)]) -> String {
    let mut key = args.clone();
    if let Some(o) = key.as_object_mut() {
        for name in old_names {
            o.remove(*name);
        }
        for (k, v) in canonical {
            o.insert((*k).to_string(), v.clone());
        }
    }
    fingerprint(tool, &key)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub range: std::ops::Range<usize>,
    pub items: Vec<Value>,
    pub total: usize,
    pub truncated: bool,
    pub next_cursor: Option<String>,
}

impl Page {
    pub const fn more(&self) -> usize {
        self.total - self.range.end
    }
}

pub fn keyset<T>(
    rows_sorted_by_unique_key: &[T],
    key: impl Fn(&T) -> String,
    render: impl Fn(&T) -> Value,
    args: &Value,
    version: &str,
    limit: usize,
    budget: usize,
) -> Option<Page> {
    let rows = rows_sorted_by_unique_key;
    let start = match args.get("cursor").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        None => 0,
        Some(c) => match Cursor::decode(c) {
            Some(Cursor { version: v, key: Some(k), .. }) if v == version => rows.partition_point(|r| key(r) <= k),
            Some(Cursor { version: v, key: None, offset }) if v == version => offset.min(rows.len()),
            _ => return None,
        },
    };
    let candidates: Vec<Value> = rows[start..].iter().take(limit).map(&render).collect();
    let texts: Vec<String> = candidates.iter().map(Value::to_string).collect();
    let n = fit(texts.iter().map(String::as_str), budget);
    let end = start + n;
    let truncated = end < rows.len();
    let next_cursor =
        truncated.then(|| Cursor { offset: end, version: version.to_string(), key: rows.get(end.wrapping_sub(1)).map(&key) }.encode());
    Some(Page { range: start..end, items: candidates.into_iter().take(n).collect(), total: rows.len(), truncated, next_cursor })
}

pub fn sortable_number(n: u64) -> String {
    format!("{n:0MAX_U64_DIGITS$}")
}

pub fn newest_first(unix_ms: i64) -> String {
    sortable_number(u64::MAX - u64::try_from(unix_ms).unwrap_or(0))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    Beginning,
    At(usize),
    Stale,
}

pub fn start(args: &Value, version: &str) -> Start {
    match args.get("cursor").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        None => Start::Beginning,
        Some(c) => match Cursor::decode(c) {
            Some(c) if c.version == version => Start::At(c.offset),
            _ => Start::Stale,
        },
    }
}

pub fn fit<'a>(items: impl IntoIterator<Item = &'a str>, budget: usize) -> usize {
    let mut used = 0;
    let mut n = 0;
    for s in items {
        let t = est_tokens(s) + 1;
        if n > 0 && used + t > budget {
            break;
        }
        used += t;
        n += 1;
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_round_up() {
        assert_eq!(est_tokens(""), 0);
        assert_eq!(est_tokens("abcd"), 2);
        assert_eq!(est_tokens("é"), 1);
    }

    #[test]
    fn cursors_round_trip_and_go_stale() {
        let c = Cursor::at(40, "sha256:abc");
        let enc = c.encode();
        assert_eq!(Cursor::decode(&enc), Some(c));
        assert_eq!(start(&json!({"cursor": enc}), "sha256:abc"), Start::At(40));
        assert_eq!(start(&json!({"cursor": enc}), "sha256:def"), Start::Stale);
        assert_eq!(start(&json!({"cursor": "%%%"}), "x"), Start::Stale);
        assert_eq!(start(&json!({}), "x"), Start::Beginning);
    }

    #[test]
    fn keyed_cursors_round_trip_and_old_ones_still_read() {
        let c = Cursor { offset: 2, version: "l:ab".into(), key: Some("b\u{0}x".into()) };
        assert_eq!(Cursor::decode(&c.encode()), Some(c));
        let old = URL_SAFE_NO_PAD.encode(r#"{"o":3,"v":"l:ab"}"#);
        assert_eq!(Cursor::decode(&old), Some(Cursor::at(3, "l:ab")));
    }

    #[test]
    fn keyset_pages_survive_inserts_and_deletes() {
        let page = |rows: &[&str], cursor: Option<&str>, limit: usize| {
            let args = cursor.map_or_else(|| json!({}), |c| json!({ "cursor": c }));
            keyset(rows, |r| (*r).to_string(), |r| json!(r), &args, "v", limit, 10_000).unwrap()
        };
        let rows = ["a", "b", "c", "d", "e"];
        let first = page(&rows, None, 2);
        assert_eq!((first.items.clone(), first.total, first.truncated), (vec![json!("a"), json!("b")], 5, true));
        let without_b_with_bb = ["a", "bb", "c", "d", "e"];
        let second = page(&without_b_with_bb, first.next_cursor.as_deref(), 2);
        assert_eq!(second.items, vec![json!("bb"), json!("c")]);
        let third = page(&without_b_with_bb, second.next_cursor.as_deref(), 2);
        assert_eq!((third.items.clone(), third.truncated, third.next_cursor), (vec![json!("d"), json!("e")], false, None));
        assert!(keyset(&rows, |r| (*r).to_string(), |r| json!(r), &json!({"cursor": first.next_cursor}), "w", 2, 100).is_none(), "stale");
        let x = "x".repeat(900);
        let big = keyset(&[x.as_str(), "y"], |r| (*r).to_string(), |r| json!(r), &json!({}), "v", 10, 100).unwrap();
        assert_eq!((big.items.len(), big.truncated), (1, true), "a huge row still makes a page of one");
        assert_eq!(page(&[], None, 3).items, Vec::<String>::new());
    }

    #[test]
    fn fitting_keeps_at_least_one() {
        let big = "x".repeat(900);
        assert_eq!(fit([big.as_str(), "y"], 10), 1);
        assert_eq!(fit(["aaa", "bbb", "ccc"], 4), 2);
        assert_eq!(max_tokens(&json!({"max_tokens": 1_000_000}), 4000), HARD_MAX_TOKENS);
        assert_eq!(max_tokens(&json!({}), 2000), 2000);
    }
}
