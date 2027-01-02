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
pub enum Place {
    Offset(usize),
    AfterKey(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub version: String,
    pub place: Place,
}

impl Cursor {
    pub fn at(offset: usize, version: impl Into<String>) -> Self {
        Self { version: version.into(), place: Place::Offset(offset) }
    }

    pub fn encode(&self) -> String {
        let v = match &self.place {
            Place::Offset(offset) => json!({ "v": self.version, "o": offset }),
            Place::AfterKey(key) => json!({ "v": self.version, "k": key }),
        };
        URL_SAFE_NO_PAD.encode(v.to_string())
    }

    pub fn decode(s: &str) -> Option<Self> {
        let bytes = URL_SAFE_NO_PAD.decode(s.trim()).ok()?;
        let v: Value = serde_json::from_slice(&bytes).ok()?;
        let place = match v.get("k") {
            None => Place::Offset(usize::try_from(v.get("o")?.as_u64()?).ok()?),
            Some(key) => Place::AfterKey(key.as_str()?.to_string()),
        };
        Some(Self { version: v.get("v")?.as_str()?.to_string(), place })
    }
}

pub fn fingerprint(tool: &str, args: &Value) -> String {
    let mut key = args.clone();
    if let Some(o) = key.as_object_mut() {
        o.remove("cursor");
    }
    format!("{tool}:{}", quire_app::vault::ContentHash::of(&key.to_string()).hex())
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
            Some(Cursor { version: v, place: Place::AfterKey(last) }) if v == version => rows.partition_point(|r| key(r) <= last),
            _ => return None,
        },
    };
    let candidates: Vec<Value> = rows[start..].iter().take(limit).map(&render).collect();
    let texts: Vec<String> = candidates.iter().map(Value::to_string).collect();
    let n = fit(texts.iter().map(String::as_str), budget);
    let end = start + n;
    let truncated = end < rows.len();
    let next_cursor =
        rows[..end].last().filter(|_| truncated).map(|r| Cursor { version: version.to_string(), place: Place::AfterKey(key(r)) }.encode());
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
            Some(Cursor { version: v, place: Place::Offset(offset) }) if v == version => Start::At(offset),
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
    fn a_cursor_by_key_round_trips_and_is_never_mixed_with_one_by_place() {
        let by_key = Cursor { version: "v".into(), place: Place::AfterKey("b\u{0}x".into()) };
        let (by_key_text, by_place_text) = (by_key.encode(), Cursor::at(1, "v").encode());
        assert_eq!(Cursor::decode(&by_key_text), Some(by_key));
        assert_eq!(start(&json!({"cursor": by_key_text}), "v"), Start::Stale);
        let page = keyset(&["a", "b"], |r| (*r).to_string(), |r| json!(r), &json!({"cursor": by_place_text}), "v", 1, 100);
        assert_eq!(page, None);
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
