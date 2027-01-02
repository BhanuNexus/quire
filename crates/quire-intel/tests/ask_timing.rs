// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![allow(
    clippy::unwrap_used,
    clippy::tests_outside_test_module,
    clippy::print_stderr,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap to fail the test"
)]

use std::fmt::Write as _;
use std::time::Instant;

use quire_index::IndexService;
use quire_vault::Vault;

const TOPICS: u64 = 60;
const WORDS_PER_TOPIC: u64 = 50;
const VOCABULARY: u64 = TOPICS * WORDS_PER_TOPIC;

fn made_up_note(i: usize) -> String {
    let mut x = (i as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut next = |n: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % n
    };
    let topic = next(TOPICS);
    let mut s = format!("# Note {i}\n");
    for sec in 0..=next(3) {
        let _ = writeln!(s, "\n## Section {sec}\n");
        for _ in 0..40 + next(80) {
            let w = if next(3) == 0 { topic * WORDS_PER_TOPIC + next(WORDS_PER_TOPIC) } else { next(VOCABULARY) };
            let _ = write!(s, "w{w} ");
        }
        s.push_str(".\n");
    }
    s
}

#[test]
#[ignore = "timing, run by hand: cargo test --release -p quire-intel --test ask_timing -- --ignored --nocapture"]
fn ask_retrieval_on_ten_thousand_notes() {
    let n = 10_000;
    let notes: Vec<(String, String)> = (0..n).map(|i| (format!("f{}/n{i}.md", i % 50), made_up_note(i))).collect();
    let refs: Vec<(&str, &str)> = notes.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
    let svc = IndexService::spawn();
    svc.load(Vault::in_memory(&refs));
    svc.flush_semantic();
    let sem = svc.semantic().unwrap();
    let ix = svc.read();
    let mut times = Vec::new();
    for q in 0..40 {
        let question = format!("w{} w{} w{} and w{}", q * 50 + 3, q * 50 + 7, (q * 37) % VOCABULARY, q * 50 + 11);
        let t = Instant::now();
        let got = quire_intel::retrieve(&ix, Some(&sem), &question, 6);
        times.push(t.elapsed());
        assert!(!got.is_empty(), "{question}");
    }
    times.sort();
    eprintln!("ask retrieval, {n} notes: median {:?}, p95 {:?}", times[times.len() / 2], times[times.len() * 95 / 100]);
    let places: Vec<(quire_vault::NotePath, usize)> =
        sem.passages().step_by(97).take(200).map(|(_, p)| (p.path.clone(), p.range.start)).collect();
    let t = Instant::now();
    for (p, start) in &places {
        assert!(sem.vector_of(p, *start).is_some());
    }
    let mapped = t.elapsed() / u32::try_from(places.len()).unwrap();
    let t = Instant::now();
    for (p, start) in &places {
        assert!(sem.passages().any(|(_, q)| &q.path == p && q.range.start == *start));
    }
    let scanned = t.elapsed() / u32::try_from(places.len()).unwrap();
    eprintln!("a passage's vector, {} passages: {mapped:?} by the map, {scanned:?} by a scan of every row", sem.len());
}
