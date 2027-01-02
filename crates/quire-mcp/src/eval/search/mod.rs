// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use quire_app::index::IndexService;
use quire_app::index::tokenize::is_stopword;
use quire_app::intel::ask::{extractive_picks, should_abstain};
use quire_app::intel::retrieve;
use quire_app::vault::{NotePath, Vault};
use serde_json::{Value, json};

use super::{Report, SplitMix64};

const NOTES: &str = include_str!("notes.md");
const QUERIES: &str = include_str!("queries.psv");
const NOTE_START: &str = "<!-- note: ";
const DEPTH: usize = 10;
const PASSAGES: usize = 6;
const TYPO_SOURCES: &[&str] = &["title", "heading", "phrase", "rare-and-common", "inflection"];
const SHORTEST_TYPO_WORD: usize = 5;
const LOG_EVERY: usize = 30;
const PAIRS_PER_NOTE: usize = 3;
const FACT_NOTES: usize = 120;
const FACT_QUESTIONS: usize = 60;

const PEOPLE: &[&str] =
    &["Asha", "Bruno", "Chen", "Dalia", "Emeka", "Freya", "Goran", "Hana", "Ivo", "Kofi", "Lena", "Mateo", "Omar", "Priya"];
const THINGS: &[&str] = &[
    "report",
    "list",
    "table",
    "garden",
    "kitchen",
    "office",
    "server",
    "design",
    "book",
    "phone",
    "contract",
    "plan",
    "team",
    "customer",
    "dinner",
    "number",
    "review",
    "project",
    "idea",
    "problem",
    "morning",
    "summer",
    "office chair",
    "door",
    "window",
    "paper",
    "photo",
    "exercise",
    "recipe",
    "restaurant",
    "hotel",
    "train",
    "ticket",
    "friend",
    "account",
    "invoice",
    "screen",
    "button",
    "page",
    "form",
    "price",
    "market",
    "story",
    "film",
    "song",
    "lesson",
    "city",
    "street",
    "water",
    "bread",
    "table lamp",
    "test",
    "release",
    "branch",
];
const QUALITIES: &[&str] = &[
    "old", "new", "long", "short", "good", "bad", "cheap", "slow", "fast", "quiet", "final", "first", "second", "last", "main", "small",
    "large",
];
const VERBS: &[&str] = &[
    "finished", "moved", "checked", "changed", "bought", "sold", "opened", "closed", "wrote", "read", "found", "lost", "answered",
    "planned", "tried",
];
const TIMES: &[&str] =
    &["today", "yesterday", "in the morning", "after lunch", "next week", "on Friday", "last month", "at night", "this year", "every day"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub kind: String,
    pub text: String,
    pub gold: Option<String>,
    pub fact: Option<String>,
    pub held_out: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Suite {
    pub notes: Vec<(String, String)>,
    pub queries: Vec<Query>,
    pub seed: u64,
}

fn authored() -> Vec<(String, String)> {
    NOTES
        .split(NOTE_START)
        .filter_map(|block| block.split_once(" -->\n"))
        .map(|(path, text)| (path.to_string(), text.to_string()))
        .collect()
}

fn title_and_heading_words(notes: &[(String, String)]) -> Vec<&str> {
    let words: BTreeSet<&str> = notes
        .iter()
        .flat_map(|(_, text)| text.lines())
        .filter(|line| line.starts_with('#'))
        .flat_map(str::split_whitespace)
        .filter(|word| word.len() > 3 && word.chars().all(|c| c.is_ascii_alphabetic()))
        .collect();
    words.into_iter().collect()
}

fn everyday_sentence(rng: &mut SplitMix64) -> String {
    let (who, verb, thing, other) = (rng.pick(PEOPLE), rng.pick(VERBS), rng.pick(THINGS), rng.pick(THINGS));
    let (quality, when) = (rng.pick(QUALITIES), rng.pick(TIMES));
    match rng.below(6) {
        0 => format!("{who} {verb} the {quality} {thing} {when}."),
        1 => format!("The {thing} is {quality}, so we need another {other} {when}."),
        2 => format!("How do we get a {quality} {thing} for the {other}?"),
        3 => format!("I {verb} a {thing} and the {other} with {who} {when}."),
        4 => format!("What is the {thing} for, and why does it take so long to get the {other}?"),
        _ => format!("When the {thing} is {quality} we do the {other} {when}."),
    }
}

fn mention(rng: &mut SplitMix64, words: &[&str]) -> String {
    let word = rng.pick(words).to_lowercase();
    let when = rng.pick(TIMES);
    match rng.below(4) {
        0 => format!("Also something about {word} {when}."),
        1 => format!("{} asked about the {word}.", rng.pick(PEOPLE)),
        2 => format!("Not sure whether {word} matters for the {}.", rng.pick(THINGS)),
        _ => format!("The {word} came up again {when}."),
    }
}

fn filler(rng: &mut SplitMix64, count: usize, words: &[&str]) -> Vec<(String, String)> {
    (0..count)
        .map(|i| {
            let mut text = String::new();
            if i % LOG_EVERY == 0 {
                let topic = rng.pick(words).to_lowercase();
                for _ in 0..25 {
                    write!(text, "{} The {topic} again. {}\n\n", everyday_sentence(rng), everyday_sentence(rng))
                        .expect("a String takes any text");
                }
                return (format!("Logs/Log {i:04}.md"), format!("# Log {i:04}\n\n{text}"));
            }
            for _ in 0..3 + rng.below(8) {
                write!(text, "{} ", everyday_sentence(rng)).expect("a String takes any text");
                if rng.below(3) == 0 {
                    write!(text, "{} ", mention(rng, words)).expect("a String takes any text");
                }
            }
            let name = format!("{} {} {i:04}", rng.pick(PEOPLE), rng.pick(THINGS));
            (format!("Journal/{name}.md"), format!("# {name}\n\n{}\n", text.trim_end()))
        })
        .collect()
}

fn misspelled(rng: &mut SplitMix64, word: &str) -> String {
    let mut letters: Vec<char> = word.chars().collect();
    let at = 1 + rng.below(letters.len() - 2);
    match rng.below(4) {
        0 => letters.swap(at, at + 1),
        1 => drop(letters.remove(at)),
        2 => letters.insert(at, letters[at]),
        _ => letters[at] = if letters[at] == 'e' { 'a' } else { 'e' },
    }
    letters.into_iter().collect()
}

fn with_typo(rng: &mut SplitMix64, query: &Query) -> Option<Query> {
    let word = query.text.split_whitespace().filter(|w| w.chars().all(|c| c.is_ascii_lowercase())).max_by_key(|w| w.len())?;
    if word.len() < SHORTEST_TYPO_WORD {
        return None;
    }
    let wrong = misspelled(rng, word);
    (wrong != word).then(|| Query { kind: format!("typo ({})", query.kind), text: query.text.replace(word, &wrong), ..query.clone() })
}

fn adjacent_words(rng: &mut SplitMix64, authored: &[(String, String)], everything: &[(String, String)]) -> Vec<Query> {
    let usable = |word: &str| word.len() > 3 && word.chars().all(|c| c.is_ascii_lowercase()) && !is_stopword(word);
    let mut out = Vec::new();
    for (path, text) in authored {
        let words: Vec<&str> = text.split_whitespace().collect();
        let pairs: Vec<String> = words.windows(2).filter(|w| usable(w[0]) && usable(w[1])).map(|w| w.join(" ")).collect();
        for _ in 0..PAIRS_PER_NOTE.min(pairs.len()) {
            let pair = &pairs[rng.below(pairs.len())];
            let only_here = everything.iter().all(|(other, text)| other == path || !text.contains(pair.as_str()));
            if only_here && !out.iter().any(|q: &Query| q.text == *pair) {
                let held_out = out.len() % 2 == 1;
                out.push(Query { kind: "adjacent words".into(), text: pair.clone(), gold: Some(path.clone()), fact: None, held_out });
            }
        }
    }
    out
}

fn labelled() -> Vec<Query> {
    QUERIES
        .lines()
        .enumerate()
        .map(|(i, line)| {
            let mut fields = line.split('|').map(str::to_string);
            let mut next = || fields.next().filter(|f| !f.is_empty());
            Query { kind: next().unwrap_or_default(), text: next().unwrap_or_default(), gold: next(), fact: next(), held_out: i % 2 == 1 }
        })
        .collect()
}

fn changing_facts(seed: u64) -> (Vec<(String, String)>, Vec<Query>) {
    let facts = super::synthetic(seed, FACT_NOTES, FACT_QUESTIONS);
    let queries = facts.questions.into_iter().enumerate().filter_map(|(i, q)| {
        let (path, _) = q.gold?;
        Some(Query { kind: "fact that changed".into(), text: q.text, gold: Some(path), fact: q.answer, held_out: i % 2 == 1 })
    });
    (facts.notes, queries.collect())
}

pub fn suite(seed: u64, filler_notes: usize, extra: Vec<(String, String)>) -> Suite {
    let mut rng = SplitMix64(seed);
    let mut notes = authored();
    let echoes = filler(&mut rng, filler_notes, &title_and_heading_words(&notes));
    let mut queries = labelled();
    let typos: Vec<Query> =
        queries.iter().filter(|q| TYPO_SOURCES.contains(&q.kind.as_str())).filter_map(|q| with_typo(&mut rng, q)).collect();
    queries.extend(typos);
    let authored = notes.clone();
    notes.extend(echoes);
    notes.extend(extra);
    queries.extend(adjacent_words(&mut rng, &authored, &notes));
    let (fact_notes, fact_queries) = changing_facts(seed);
    notes.extend(fact_notes);
    queries.extend(fact_queries);
    let present: BTreeSet<&str> = notes.iter().map(|(path, _)| path.as_str()).collect();
    queries.retain(|q| q.gold.as_deref().is_none_or(|gold| present.contains(gold)));
    Suite { notes, queries, seed }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Tally {
    pub queries: usize,
    pub at_1: usize,
    pub at_5: usize,
    pub at_10: usize,
    pub reciprocal: f64,
}

impl Tally {
    fn add(&mut self, rank: Option<usize>) {
        self.queries += 1;
        let Some(rank) = rank else { return };
        self.at_1 += usize::from(rank == 0);
        self.at_5 += usize::from(rank < 5);
        self.at_10 += usize::from(rank < 10);
        self.reciprocal += 1.0 / (rank as f64 + 1.0);
    }

    fn merge(&mut self, other: &Self) {
        self.queries += other.queries;
        self.at_1 += other.at_1;
        self.at_5 += other.at_5;
        self.at_10 += other.at_10;
        self.reciprocal += other.reciprocal;
    }

    pub fn share(&self, found: usize) -> f64 {
        if self.queries == 0 { 0.0 } else { found as f64 / self.queries as f64 }
    }

    pub fn mrr(&self) -> f64 {
        if self.queries == 0 { 0.0 } else { self.reciprocal / self.queries as f64 }
    }
}

pub type Tallies = BTreeMap<(String, String, bool), Tally>;

fn rank_of<'a>(paths: impl Iterator<Item = &'a NotePath>, gold: &str) -> Option<usize> {
    let mut seen: Vec<&NotePath> = Vec::new();
    for path in paths {
        if !seen.contains(&path) {
            seen.push(path);
        }
    }
    seen.iter().position(|path| path.as_str() == gold)
}

fn quick_open_answers(query: &Query, gold: &str) -> bool {
    let compact = |text: &str| -> String { text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect() };
    match query.kind.as_str() {
        "title" | "alias" | "short" | "typo (title)" => true,
        "compound" => compact(gold).contains(&compact(&query.text)),
        _ => false,
    }
}

#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub tallies: Tallies,
    pub misses: Vec<String>,
}

pub fn measure(suite: &Suite) -> Outcome {
    let files: Vec<(&str, &str)> = suite.notes.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
    let service = IndexService::spawn();
    service.load(Vault::in_memory(&files));
    service.flush_semantic();
    let semantic = service.semantic();
    let mut out = Outcome::default();
    for query in &suite.queries {
        let mut record = |surface: &str, rank: Option<usize>| {
            let key = (surface.to_string(), query.kind.clone(), query.held_out);
            out.tallies.entry(key).or_default().add(rank);
            if rank != Some(0) && !query.held_out {
                out.misses.push(format!(
                    "{surface:<8} {:<22} {:?} -> {rank:?} {}",
                    query.kind,
                    query.text,
                    query.gold.as_deref().unwrap_or("nothing")
                ));
            }
        };
        let keyword = service.read().search(&query.text, DEPTH);
        let hybrid = service.hybrid_search(&query.text, DEPTH);
        let sections = service.search_sections(&query.text, &quire_app::index::SearchFilters::default(), DEPTH);
        let ix = service.read();
        let sources = retrieve(&ix, semantic.as_deref(), &query.text, PASSAGES);
        let abstains = should_abstain(&sources, semantic.as_deref());
        let Some(gold) = &query.gold else {
            record("keyword", keyword.is_empty().then_some(0));
            record("ask", abstains.then_some(0));
            continue;
        };
        record("keyword", rank_of(keyword.iter().map(|h| &h.path), gold));
        record("hybrid", rank_of(hybrid.iter().map(|h| &h.path), gold));
        record("sections", rank_of(sections.iter().map(|h| &h.path), gold));
        if quick_open_answers(query, gold) {
            record("quick", rank_of(ix.quick_open(&query.text, DEPTH).iter().map(|h| &h.path), gold));
        }
        if let Some(fact) = &query.fact {
            record("sources", rank_of(sources.iter().map(|s| &s.path), gold));
            let picks = if abstains { Vec::new() } else { extractive_picks(&query.text, &sources, semantic.as_deref()) };
            record("ask", picks.iter().position(|p| p.sentence.contains(fact)));
        }
    }
    out
}

pub fn totals(tallies: &Tallies, surface: &str, held_out: bool) -> Tally {
    let mut total = Tally::default();
    for ((s, _, h), tally) in tallies {
        if s == surface && *h == held_out {
            total.merge(tally);
        }
    }
    total
}

pub fn run(suite: &Suite) -> Report {
    let outcome = measure(suite);
    let mut text = format!("search ({} notes, {} queries, seed {})\n", suite.notes.len(), suite.queries.len(), suite.seed);
    let round = |x: f64| (x * 1000.0).round() / 1000.0;
    let mut rows: Vec<Value> = Vec::new();
    let mut line = |surface: &str, kind: &str, held_out: bool, t: &Tally| {
        writeln!(
            text,
            "  {surface:<8} {kind:<24} {:<8} n {:>3}  r@1 {:.3}  r@5 {:.3}  r@10 {:.3}  mrr {:.3}",
            if held_out { "held-out" } else { "dev" },
            t.queries,
            t.share(t.at_1),
            t.share(t.at_5),
            t.share(t.at_10),
            t.mrr()
        )
        .expect("a String takes any text");
        rows.push(json!({"surface": surface, "type": kind, "held_out": held_out, "queries": t.queries,
            "recall_at_1": round(t.share(t.at_1)), "recall_at_5": round(t.share(t.at_5)), "recall_at_10": round(t.share(t.at_10)), "mrr": round(t.mrr())}));
    };
    for ((surface, kind, held_out), tally) in &outcome.tallies {
        line(surface, kind, *held_out, tally);
    }
    let surfaces: BTreeSet<&String> = outcome.tallies.keys().map(|(s, ..)| s).collect();
    for surface in surfaces {
        for held_out in [false, true] {
            line(surface, "ALL", held_out, &totals(&outcome.tallies, surface, held_out));
        }
    }
    let json = json!({"suite": "search", "seed": suite.seed, "notes": suite.notes.len(), "queries": suite.queries.len(), "rows": rows, "misses": outcome.misses});
    Report { json, text }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_suite_is_the_same_for_the_same_seed() {
        let (a, b) = (suite(7, 60, Vec::new()), suite(7, 60, Vec::new()));
        assert_eq!(a.notes, b.notes);
        assert_eq!(a.queries, b.queries);
        assert_ne!(suite(8, 60, Vec::new()).queries, a.queries);
    }

    #[test]
    fn labels_name_notes_and_facts_that_exist() {
        let sample = crate::eval::sample_vault(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sample-vault")).unwrap().notes;
        let suite = suite(7, 60, sample);
        let text_of: BTreeMap<&str, &str> = suite.notes.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
        for query in labelled() {
            let Some(gold) = query.gold.as_deref() else {
                assert_eq!(query.kind, "absent", "{query:?}");
                continue;
            };
            let text = text_of.get(gold).unwrap_or_else(|| panic!("no note for {query:?}"));
            assert!(query.fact.is_none_or(|fact| text.contains(&fact)), "{} is not in {gold}", query.text);
        }
    }

    #[test]
    fn every_query_type_has_held_out_queries() {
        let suite = suite(7, 60, Vec::new());
        let kinds = |held_out: bool| -> BTreeSet<&str> {
            suite.queries.iter().filter(|q| q.held_out == held_out).map(|q| q.kind.as_str()).collect()
        };
        assert_eq!(kinds(true), kinds(false));
        assert!(kinds(true).len() > 12);
    }
}
