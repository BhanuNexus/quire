// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use base64::Engine as _;
use quire_text::diff::{DiffTag, diff_items};
use serde::{Deserialize, Serialize};

use crate::actor::{SourceRef, Trust};
use crate::statement::{BULK_PREFIX_BYTES, Statement, StatementId, statements, words};

const MIN_SHARED_WORDS: f64 = 0.6;
const MIN_WORDS_TO_CONTAIN: usize = 4;
const LISTED_ONE_BY_ONE: usize = 16;
const MAX_LISTED: usize = 2_000;
const MAX_PAIRINGS: usize = 400_000;
const DOUBTFUL_PER_STATEMENT: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum How {
    Copied,
    Declared,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    #[serde(rename = "i")]
    pub source: usize,
    pub how: How,
    #[serde(rename = "s", default, skip_serializing_if = "Option::is_none")]
    pub statement: Option<StatementId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredMade", into = "StoredMade")]
pub struct Made {
    pub id: StatementId,
    pub was: Vec<StatementId>,
    pub from: Vec<Link>,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum StoredMade {
    Bare(StatementId),
    Linked {
        s: StatementId,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        was: Vec<StatementId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        from: Vec<Link>,
    },
}

impl From<StoredMade> for Made {
    fn from(stored: StoredMade) -> Self {
        match stored {
            StoredMade::Bare(id) => Self { id, was: Vec::new(), from: Vec::new() },
            StoredMade::Linked { s, was, from } => Self { id: s, was, from },
        }
    }
}

impl From<Made> for StoredMade {
    fn from(made: Made) -> Self {
        if made.was.is_empty() && made.from.is_empty() {
            Self::Bare(made.id)
        } else {
            Self::Linked { s: made.id, was: made.was, from: made.from }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OriginRecord {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SourceRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub made: Vec<Made>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bulk: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gone: Vec<StatementId>,
    #[serde(default, skip_serializing_if = "Trust::is_trusted")]
    pub trust: Trust,
}

impl OriginRecord {
    pub fn is_empty(&self) -> bool {
        self.made.is_empty() && self.bulk.is_none() && self.gone.is_empty()
    }

    pub(crate) fn rests_on_untrusted(&self) -> bool {
        let linked = |source: usize| self.made.iter().flat_map(|m| &m.from).any(|l| l.source == source);
        let sources = self.sources.iter().enumerate();
        !self.trust.is_trusted() || sources.filter(|(_, s)| !s.trust.is_trusted()).any(|(i, s)| s.was_read() || linked(i))
    }

    pub(crate) fn forget_unused_reads(&mut self) {
        let named: HashSet<usize> = self.made.iter().flat_map(|m| &m.from).map(|l| l.source).collect();
        let keep: Vec<usize> = (0..self.sources.len()).filter(|i| named.contains(i) || !self.sources[*i].trust.is_trusted()).collect();
        for link in self.made.iter_mut().flat_map(|m| &mut m.from) {
            link.source = keep.iter().position(|i| *i == link.source).unwrap_or(usize::MAX);
        }
        self.sources = keep.iter().map(|&i| self.sources[i].clone()).collect();
    }

    pub(crate) fn bulk_prefixes(&self) -> Vec<[u8; BULK_PREFIX_BYTES]> {
        let decode = |b: &String| base64::engine::general_purpose::STANDARD_NO_PAD.decode(b).ok();
        self.bulk.as_ref().and_then(decode).unwrap_or_default().as_chunks().0.to_vec()
    }

    fn store_plain_statements_in_bulk(&mut self) {
        let plain = |m: &Made| m.was.is_empty() && m.from.is_empty();
        let too_many = self.made.len() > MAX_LISTED;
        if !too_many && self.made.iter().filter(|m| plain(m)).count() <= LISTED_ONE_BY_ONE {
            return;
        }
        let (bulk, listed): (Vec<Made>, Vec<Made>) = std::mem::take(&mut self.made).into_iter().partition(plain);
        let bytes: Vec<u8> = bulk.iter().filter_map(|m| m.id.bulk_prefix()).flatten().collect();
        self.made = listed;
        self.bulk = Some(base64::engine::general_purpose::STANDARD_NO_PAD.encode(bytes));
    }
}

#[derive(Default)]
pub(crate) struct Basis {
    sources: Vec<SourceRef>,
    statements: Vec<Vec<Statement>>,
    copyable: Vec<HashSet<StatementId>>,
}

impl Basis {
    pub(crate) fn new(sources: Vec<(SourceRef, Option<String>)>) -> Self {
        let mut basis = Self::default();
        for (source, text) in sources {
            let all = text.as_deref().map_or_default(statements);
            basis.copyable.push(all.iter().filter(|s| s.id.is_known_in_every_note()).map(|s| s.id.clone()).collect());
            basis.statements.push(all);
            basis.sources.push(source);
        }
        basis
    }

    fn links_of(&self, made: &Statement) -> Vec<Link> {
        let link = |source: usize| {
            let s = &self.sources[source];
            if self.copyable[source].contains(&made.id) {
                return Some(Link { source, how: How::Copied, statement: Some(made.id.clone()) });
            }
            let declared = !s.was_read() || s.supports.is_some() || s.quote.is_some();
            let about_this = s.supports.as_deref().is_none_or(|words| overlaps(&made.text, words));
            (declared && about_this).then(|| Link { source, how: How::Declared, statement: self.quoted(source) })
        };
        (0..self.sources.len()).filter_map(link).collect()
    }

    fn quoted(&self, source: usize) -> Option<StatementId> {
        let quote = self.sources[source].quote.as_deref()?;
        let quoted = self.statements[source].iter().filter(|s| overlaps(&s.text, quote));
        let shared_length = |s: &&Statement| s.text.len().min(quote.len());
        quoted.rev().max_by_key(shared_length).map(|s| s.id.clone())
    }

    fn sources_to_store(&self) -> Vec<SourceRef> {
        self.sources.iter().map(|s| SourceRef { supports: None, quote: None, ..s.clone() }).collect()
    }
}

pub(crate) fn record_change(before: Option<&str>, after: &str, basis: &Basis, was_untrusted: &dyn Fn(&Statement) -> bool) -> OriginRecord {
    let old = before.map_or_default(statements);
    let new = statements(after);
    let mut made = Vec::new();
    let mut gone = Vec::new();
    let parts = replaced_parts(&old, &new);
    let moved_away: Vec<&Statement> = parts.iter().flat_map(|p| &p.old).copied().filter(|s| was_untrusted(s)).collect();
    for replaced in parts {
        let inherited = pair_up(&replaced, was_untrusted);
        for (s, mut was) in replaced.new.iter().zip(inherited) {
            if was.is_empty() && moved_away.len() * new.len() <= MAX_PAIRINGS {
                was = alike(s, &moved_away);
            }
            made.push(Made { id: s.id.clone(), was, from: basis.links_of(s) });
        }
        gone.extend(replaced.old.iter().map(|s| s.id.clone()));
    }
    let mut seen = HashSet::new();
    made.retain(|m| seen.insert(m.id.clone()));
    seen.clear();
    gone.retain(|id| seen.insert(id.clone()));
    let sources = if made.is_empty() { Vec::new() } else { basis.sources_to_store() };
    let mut record = OriginRecord { sources, made, bulk: None, gone, trust: Trust::Trusted };
    record.store_plain_statements_in_bulk();
    record
}

pub(crate) fn record_whole_note_as_untrusted(text: &str) -> OriginRecord {
    OriginRecord { trust: Trust::Untrusted, ..record_change(None, text, &Basis::default(), &|_| false) }
}

pub(crate) fn record_return(before: Option<&str>, after: &str, restored: &str, was_untrusted: &dyn Fn(&Statement) -> bool) -> OriginRecord {
    let mut record = record_change(before, after, &Basis::default(), was_untrusted);
    let restored: HashSet<StatementId> = statements(restored).into_iter().map(|s| s.id).collect();
    for m in record.made.iter_mut().filter(|m| restored.contains(&m.id)) {
        m.was.clear();
    }
    record
}

pub(crate) fn record_typing(before: &str, after: &str, was_untrusted: &dyn Fn(&Statement) -> bool) -> OriginRecord {
    let doubtful: HashSet<StatementId> = statements(before).into_iter().filter(|s| was_untrusted(s)).map(|s| s.id).collect();
    let mut record = record_change(Some(before), after, &Basis::default(), was_untrusted);
    record.bulk = None;
    record.made.retain(|m| m.was.iter().any(|id| doubtful.contains(id)));
    record.gone.retain(|id| doubtful.contains(id));
    record
}

struct Replaced<'a> {
    old: Vec<&'a Statement>,
    new: Vec<&'a Statement>,
}

fn replaced_parts<'a>(old: &'a [Statement], new: &'a [Statement]) -> Vec<Replaced<'a>> {
    let ids = |v: &'a [Statement]| v.iter().map(|s| &s.id).collect::<Vec<_>>();
    let (old_ids, new_ids) = (ids(old), ids(new));
    let (still_there, there_before): (HashSet<_>, HashSet<_>) = (new_ids.iter().copied().collect(), old_ids.iter().copied().collect());
    let as_text = |ids: &[&'a StatementId]| ids.iter().map(|id| id.as_str()).collect::<Vec<_>>();
    let part = |o: Range<usize>, n: Range<usize>| Replaced {
        old: old[o].iter().filter(|s| !still_there.contains(&s.id)).collect(),
        new: new[n].iter().filter(|s| !there_before.contains(&s.id)).collect(),
    };
    diff_items(&as_text(&old_ids), &as_text(&new_ids))
        .iter()
        .filter(|op| op.tag() != DiffTag::Equal)
        .map(|op| part(op.old_range(), op.new_range()))
        .filter(|r| !r.old.is_empty() || !r.new.is_empty())
        .collect()
}

fn pair_up(part: &Replaced<'_>, was_untrusted: &dyn Fn(&Statement) -> bool) -> Vec<Vec<StatementId>> {
    if part.old.is_empty() {
        return vec![Vec::new(); part.new.len()];
    }
    let doubtful: Vec<StatementId> = part.old.iter().filter(|s| was_untrusted(s)).map(|s| s.id.clone()).collect();
    if part.old.len() * part.new.len() > MAX_PAIRINGS {
        return vec![doubtful.into_iter().take(DOUBTFUL_PER_STATEMENT).collect(); part.new.len()];
    }
    let mut continued: Vec<Vec<StatementId>> = part.new.iter().map(|s| alike(s, &part.old)).collect();
    let claimed: HashSet<StatementId> = continued.iter().flatten().cloned().collect();
    let unclaimed: Vec<StatementId> = doubtful.into_iter().filter(|id| !claimed.contains(id)).take(DOUBTFUL_PER_STATEMENT).collect();
    for was in &mut continued {
        was.extend(unclaimed.iter().cloned());
    }
    continued
}

fn alike(new: &Statement, old: &[&Statement]) -> Vec<StatementId> {
    let new_words = words(&new.text);
    old.iter().filter(|o| are_alike(&words(&o.text), &new_words)).map(|o| o.id.clone()).collect()
}

#[expect(clippy::cast_precision_loss, reason = "word counts of one sentence")]
pub(crate) fn are_alike(a: &[String], b: &[String]) -> bool {
    let mut left: HashMap<&str, usize> = HashMap::new();
    for w in a {
        *left.entry(w).or_default() += 1;
    }
    let shared = b
        .iter()
        .filter(|w| {
            left.get_mut(w.as_str()).is_some_and(|n| {
                let any = *n > 0;
                *n = n.saturating_sub(1);
                any
            })
        })
        .count();
    let (shorter, longer) = (a.len().min(b.len()), a.len().max(b.len()));
    let compared_with = if shorter >= MIN_WORDS_TO_CONTAIN { shorter } else { longer };
    compared_with > 0 && shared as f64 / compared_with as f64 >= MIN_SHARED_WORDS
}

pub fn has_a_statement_with(text: &str, words: &str) -> bool {
    statements(text).iter().any(|s| overlaps(&s.text, words))
}

fn overlaps(a: &str, b: &str) -> bool {
    let squeeze = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let (a, b) = (squeeze(a), squeeze(b));
    !a.is_empty() && !b.is_empty() && (a.contains(&b) || b.contains(&a))
}
