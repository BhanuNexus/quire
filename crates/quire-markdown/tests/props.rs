// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::tests_outside_test_module,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap or panic to fail the test"
)]

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::mpsc;
use std::time::Duration;

use proptest::prelude::*;
use quire_markdown::frontmatter::{parse, remove_field, set_field};
use quire_markdown::linter::{Cx, Options, lint};
use quire_markdown::{Value, cite, scan_inlines, table};
use quire_text::{Buffer, Selection};

fn key() -> impl Strategy<Value = String> {
    "[a-z][a-z0-9_]{0,7}"
}

fn awkward_yaml_scalar() -> impl Strategy<Value = String> {
    "[ a-zA-Z0-9:#'\"\\[\\]{}&*!|>%@,.-]{0,26}"
}

fn note() -> impl Strategy<Value = String> {
    (prop::collection::btree_map(key(), awkward_yaml_scalar(), 0..6), "(# T\n\n)?[a-z \n]{0,40}").prop_map(|(fields, body)| {
        let mut src = body;
        for (k, v) in fields.iter().rev() {
            src = set_field(&src, k, &Value::Str(v.clone())).apply(&src);
        }
        src
    })
}

fn fields_of(src: &str) -> BTreeMap<String, Value> {
    parse(src).map_or_default(|f| f.fields)
}

fn body_of(src: &str) -> &str {
    &src[parse(src).map_or(0, |f| f.range.end)..]
}

proptest! {
    #[test]
    fn set_field_changes_only_its_field(src in note(), k in key(), v in awkward_yaml_scalar()) {
        let before = fields_of(&src);
        let out = set_field(&src, &k, &Value::Str(v.clone())).apply(&src);
        let after = fields_of(&out);
        prop_assert_eq!(after.get(&k), Some(&Value::Str(v)), "{:?} -> {:?}", src, out);
        for (other, val) in &before {
            if other != &k {
                prop_assert_eq!(after.get(other), Some(val), "{} changed: {:?} -> {:?}", other, src, out);
            }
        }
        prop_assert_eq!(after.len(), before.len() + usize::from(!before.contains_key(&k)));
        prop_assert_eq!(body_of(&out), body_of(&src));
    }

    #[test]
    fn set_then_remove_restores_the_fields(src in note(), k in key(), v in awkward_yaml_scalar()) {
        prop_assume!(!fields_of(&src).contains_key(&k));
        let with = set_field(&src, &k, &Value::Str(v)).apply(&src);
        let without = match remove_field(&with, &k) {
            Some(e) => e.apply(&with),
            None => with.clone(),
        };
        prop_assert_eq!(fields_of(&without), fields_of(&src), "{:?} -> {:?} -> {:?}", src, with, without);
    }

    #[test]
    fn tidy_is_idempotent(text in "(?s)[-a-z0-9 #*_`>\\[\\]()|:~=\r\n]{0,200}") {
        let (o, cx) = (Options::default(), Cx { stamp: "2026-11-10T09:30", edited: false });
        let once = lint(&text, &o, &cx);
        let twice = lint(&once.text, &o, &cx);
        prop_assert_eq!(&twice.text, &once.text);
    }

    #[test]
    fn front_matter_functions_are_total(body in "(?s).{0,300}", k in "(?s).{0,8}") {
        let src = format!("---\n{body}");
        let _ = parse(&src);
        let _ = parse(&body);
        let _ = set_field(&src, &k, &Value::Str("x".into())).apply(&src);
        let _ = remove_field(&src, &k).map(|e| e.apply(&src));
    }
}

fn finishes_or_fails<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("quire-scanner-watchdog".into())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .expect("the system starts a thread");
    rx.recv_timeout(Duration::from_secs(20)).expect("a scanner did not finish in 20 s: it loops forever (or panicked)")
}

fn text_rich_in_markup() -> impl Strategy<Value = String> {
    "(?s)[-a-z0-9 #@=!|:\\[\\]()`$<>{}.,_*\n日é]{0,160}"
}

fn well_formed(src: &str, ranges: &[Range<usize>]) -> Result<(), String> {
    let mut end = 0;
    for r in ranges {
        if r.start < end || r.end <= r.start || src.get(r.clone()).is_none() {
            return Err(format!("range {r:?} in {src:?} after {end}"));
        }
        end = r.end;
    }
    Ok(())
}

proptest! {
    #[test]
    fn scanning_inlines_and_citations_finishes_and_stays_in_bounds(src in text_rich_in_markup()) {
        let text = src.clone();
        let (inlines, cites) = finishes_or_fails(move || {
            (scan_inlines(&text).iter().map(quire_markdown::Inline::range).collect::<Vec<_>>(),
             cite::scan(&text).into_iter().map(|c| c.range).collect::<Vec<_>>())
        });
        prop_assert_eq!(well_formed(&src, &inlines), Ok(()));
        prop_assert_eq!(well_formed(&src, &cites), Ok(()));
    }

    #[test]
    fn scanning_finishes_on_any_text(src in "(?s).{0,200}") {
        let text = src.clone();
        let (a, b) = finishes_or_fails(move || (scan_inlines(&text).len(), cite::scan(&text).len()));
        prop_assert!(a <= src.len() && b <= src.len());
    }

    #[test]
    fn formatting_a_table_finishes_and_is_stable(src in "(?s)[-a-z |:\\\\\n日]{0,120}", at in 0usize..130) {
        let text = src.clone();
        let (after, head) = finishes_or_fails(move || {
            let buf = Buffer::from(text.as_str());
            let caret = at.min(buf.len_chars());
            let Some(tx) = table::format_at(&buf, Selection::cursor(caret)) else { return (text, None) };
            let mut b = buf;
            tx.apply(&mut b).unwrap();
            (b.to_string(), tx.selection().map(|s| s.head))
        });
        if let Some(head) = head {
            prop_assert!(head <= after.chars().count(), "caret {head} outside {after:?} (from {src:?})");
            let again = Buffer::from(after.as_str());
            prop_assert!(table::format_at(&again, Selection::cursor(head)).is_none(), "not stable: {src:?} -> {after:?}");
        }
    }
}
