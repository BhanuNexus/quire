// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;

use quire_agent::{Doubt, FalseClaim, Resting, RestsBy};

use super::*;

const SENTENCES_PER_CLAIM: usize = 50;

pub(super) fn register() -> Box<dyn Tool> {
    let r = Annotations::READ;
    tool(
        "false_claims",
        "False claims",
        "Sentences marked false, what is true instead (when known) and the sentences that rest on each. To repair one, view it in its note and rewrite what no longer holds; leave what holds without the claim. `maybe: true`: only the note is known to have been read or named, not the sentence. Example: {\"limit\": 5}.",
        schema!({"type": "object", "properties": {
                "limit": {"type": "integer", "minimum": 1, "maximum": 50, "default": 10},
                "max_tokens": {"type": "integer"}, "cursor": {"type": "string"}}}),
        schema!({"type": "object", "properties": {
                "claims": {"type": "array", "items": {"type": "object", "properties": {
                    "path": {"type": "string"}, "sentence": {"type": "string"}, "instead": {"type": ["string", "null"]}, "marked": {"type": "string"},
                    "by_the_person": {"type": "boolean", "description": "false: a command said so, which may have been an agent"},
                    "rests_on_it": {"type": "array", "items": {"type": "object", "properties": {
                        "path": {"type": "string"}, "line": {"type": "integer"}, "sentence": {"type": "string"}, "maybe": {"type": "boolean"},
                        "by": {"type": "string", "enum": ["same_words", "reworded", "naming_it", "naming_its_note", "reading_it"]}}}},
                    "more": {"type": "integer"}}}},
                "total": {"type": "integer"}, "truncated": {"type": "boolean"}, "next_cursor": {"type": ["string", "null"]}}, "required": ["claims"]}),
        r,
        Access::Read,
        false_claims,
    )
}

const fn by(how: RestsBy) -> &'static str {
    match how {
        RestsBy::SameWords => "same_words",
        RestsBy::Reworded => "reworded",
        RestsBy::NamingIt => "naming_it",
        RestsBy::NamingItsNote => "naming_its_note",
        RestsBy::ReadingIt => "reading_it",
    }
}

fn false_claims(cx: &ToolCx<'_>, _ext: &CallExt<'_>, a: &Value) -> ToolOutput {
    let visible_claims: Vec<FalseClaim> = cx.agent.false_claims().into_iter().filter(|c| visible(cx, &c.note)).collect();
    let resting = cx.agent.what_rests_on_each(&visible_claims);
    let mut claims: Vec<(FalseClaim, Vec<Resting>)> = visible_claims.into_iter().zip(resting).collect();
    let key = |(claim, _): &(FalseClaim, Vec<Resting>)| format!("{}\u{0}{}", bounds::newest_first(claim.at), claim.id);
    claims.sort_by_cached_key(key);
    let fingerprint = bounds::fingerprint("f", a);
    let limit = int(a, "limit", 10, 1, 50);
    let budget = bounds::max_tokens(a, bounds::DEFAULT_MAX_TOKENS);
    let Some(page) = bounds::keyset(&claims, key, |(claim, resting)| one_claim(cx, claim, resting), a, &fingerprint, limit, budget) else {
        return stale(&fingerprint);
    };
    let mut text = if page.items.is_empty() { "No sentence is marked false.".to_string() } else { String::new() };
    for claim in &page.items {
        let word = |key: &str| claim[key].as_str().unwrap_or_default();
        writeln!(text, "False, in {}:\n{}", word("path"), word("sentence")).expect("a String takes any text");
        if let Some(instead) = claim["instead"].as_str() {
            writeln!(text, "True instead: {instead}").expect("a String takes any text");
        }
        for r in claim["rests_on_it"].as_array().into_iter().flatten() {
            let of = |key: &str| r[key].as_str().unwrap_or_default();
            writeln!(
                text,
                "- {} line {} ({}{}): {}",
                of("path"),
                r["line"],
                if r["maybe"] == true { "maybe, " } else { "" },
                of("by"),
                of("sentence")
            )
            .expect("a String takes any text");
        }
        text.push('\n');
    }
    more_line(&mut text, "claims", &page);
    ToolOutput::ok(text, json!({"claims": page.items, "total": page.total, "truncated": page.truncated, "next_cursor": page.next_cursor}))
}

fn one_claim(cx: &ToolCx<'_>, claim: &FalseClaim, resting: &[Resting]) -> Value {
    let resting: Vec<&Resting> = resting.iter().filter(|r| visible(cx, &r.note)).collect();
    let listed = resting
        .iter()
        .take(SENTENCES_PER_CLAIM)
        .map(|r| json!({"path": r.note, "line": r.line, "by": by(r.by), "maybe": r.is_a_maybe, "sentence": quoted(cx, &r.note, &r.words)}));
    json!({
        "path": claim.note, "sentence": quoted(cx, &claim.note, &claim.words), "instead": claim.instead_for_agents(), "marked": iso(claim.at),
        "by_the_person": !claim.said_by.unverified, "rests_on_it": listed.collect::<Vec<_>>(),
        "more": resting.len().saturating_sub(SENTENCES_PER_CLAIM),
    })
}

fn quoted(cx: &ToolCx<'_>, note: &NotePath, words: &str) -> String {
    let text = cx.vault.read(note).ok();
    let is_trusted = text.is_some_and(|t| cx.agent.trust_of(note, Some(&t)).is_trusted());
    if is_trusted { words.to_string() } else { fence_untrusted(note, None, words) }
}

pub(super) struct DoubtsShown {
    pub listed: Vec<Value>,
    pub warning: String,
}

pub(super) fn bytes_of_lines(text: &str, first: usize, last: usize) -> Range<usize> {
    let start_after = |lines: usize| text.split_inclusive('\n').take(lines).map(str::len).sum();
    start_after(first.saturating_sub(1))..start_after(last)
}

pub(super) fn doubts_in(cx: &ToolCx<'_>, path: &NotePath, text: &str, part: &Range<usize>) -> DoubtsShown {
    let mut shown = DoubtsShown { listed: Vec::new(), warning: String::new() };
    for (range, doubt) in cx.agent.doubts_in(path, text) {
        if range.end <= part.start || range.start >= part.end {
            continue;
        }
        let line = text[..range.start].matches('\n').count() + 1;
        let (status, claim) = match &doubt {
            Doubt::False(claim) => ("false", claim),
            Doubt::RestsOn(claim) => ("rests_on_false", claim),
        };
        let about = Some(&claim.note).filter(|note| visible(cx, note));
        let instead = about.and_then(|_| claim.instead_for_agents());
        shown.listed.push(json!({"line": line, "status": status, "claim_in": about, "instead": instead}));
        let what = match doubt {
            Doubt::False(_) => "is marked false: don't rely on it or repeat it",
            Doubt::RestsOn(_) => "rests on a sentence marked false, so it may not hold",
        };
        let instead = instead.map_or_default(|i| format!(" True instead: {i}"));
        writeln!(shown.warning, "! {path} line {line} {what}.{instead}").expect("a String takes any text");
    }
    shown
}
