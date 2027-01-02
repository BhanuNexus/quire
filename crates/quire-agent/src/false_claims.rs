// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use quire_vault::{ContentHash, NotePath};
use serde::{Deserialize, Serialize};

use crate::actor::{Actor, ActorKind, Op, Other, Trust};
use crate::change::WriteError;
use crate::fence::fence_untrusted;
use crate::ids::ProposalId;
use crate::ledger::LedgerEntry;
use crate::origin::are_alike;
use crate::origin_index::{Followed, KeptVersions, OriginIndex, RestsBy, UNDOES, entry_ref};
use crate::policy::{Mode, OpKind, ZoneRole};
use crate::proposal::{PROPOSAL_FORMAT, Proposal, ProposalChange, ProposalStatus, ProposalStore};
use crate::shared::FROM_SHARED;
use crate::statement::{Statement, StatementId, can_be_replaced_by_a_sentence, only_marks_before, statements, words};
use crate::store::AgentStore;

const CLAIM: &str = "claim";
const STILL_TRUE: &str = "still_true";
const TAKE_BACK_JOB: &str = "take-back";
const LONGEST_TEXT: usize = 500;
const WORDS_IN_COMMON: usize = 2;
const LETTERS_OF_A_TELLING_WORD: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FalseClaim {
    pub id: String,
    pub note: NotePath,
    pub words: String,
    pub instead: Option<String>,
    pub said_by: Actor,
    pub at: i64,
    pub(crate) statement: StatementId,
}

impl FalseClaim {
    pub fn instead_for_agents(&self) -> Option<String> {
        let instead = self.instead.as_ref()?;
        Some(if self.said_by.unverified { fence_untrusted(self.note.as_str(), None, instead) } else { instead.clone() })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resting {
    pub note: NotePath,
    pub range: Range<usize>,
    pub line: usize,
    pub words: String,
    pub by: RestsBy,
    pub is_a_maybe: bool,
    pub statement: StatementId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Doubt {
    False(FalseClaim),
    RestsOn(FalseClaim),
}

impl Doubt {
    pub const fn claim(&self) -> &FalseClaim {
        match self {
            Self::False(claim) | Self::RestsOn(claim) => claim,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct StoredClaim {
    s: StatementId,
    words: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    instead: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct StoredStillTrue {
    claim: String,
    s: StatementId,
}

pub(crate) type FollowedClaims = Arc<[(FalseClaim, Vec<Followed>)]>;

#[derive(Default)]
pub(crate) struct FalseClaims {
    claims: Vec<FalseClaim>,
    still_true: HashSet<(String, NotePath, StatementId)>,
}

impl FalseClaims {
    pub(crate) fn add(&mut self, e: &LedgerEntry) {
        let Some(note) = e.path.clone().filter(|_| !e.other.contains_key(FROM_SHARED)) else { return };
        let field = |name: &str| e.other.get(name).cloned();
        if let Some(stored) = field(CLAIM).and_then(|v| serde_json::from_value::<StoredClaim>(v).ok()) {
            let StoredClaim { s: statement, words, instead } = stored;
            let said_by = e.actor.clone();
            match self.claims.iter_mut().find(|c| is_same_claim(c, &note, &statement)) {
                Some(marked) if outranks(&marked.said_by, &said_by) => {}
                Some(marked) => (marked.instead, marked.said_by) = (instead, said_by),
                None => self.claims.push(FalseClaim { id: entry_ref(e), note, words, instead, said_by, at: e.at, statement }),
            }
        } else if let Some(taken_back) = field(UNDOES) {
            self.claims.retain(|c| taken_back.as_str() != Some(c.id.as_str()) || outranks(&c.said_by, &e.actor));
        } else if let Some(kept) = field(STILL_TRUE).and_then(|v| serde_json::from_value::<StoredStillTrue>(v).ok())
            && !e.actor.unverified
        {
            self.still_true.insert((kept.claim, note, kept.s));
        }
    }

    pub(crate) fn note_moved(&mut self, from: &NotePath, to: &NotePath) {
        for claim in self.claims.iter_mut().filter(|c| c.note == *from) {
            claim.note = to.clone();
        }
        let moved = |(claim, note, s)| if note == *from { (claim, to.clone(), s) } else { (claim, note, s) };
        self.still_true = std::mem::take(&mut self.still_true).into_iter().map(moved).collect();
    }

    pub(crate) const fn is_empty(&self) -> bool {
        self.claims.is_empty()
    }

    fn about(&self, note: &NotePath, statement: &StatementId) -> Option<&FalseClaim> {
        self.claims.iter().find(|c| is_same_claim(c, note, statement))
    }

    pub(crate) fn is_still_true(&self, claim: &FalseClaim, note: &NotePath, statement: &StatementId) -> bool {
        self.still_true.contains(&(claim.id.clone(), note.clone(), statement.clone()))
    }
}

const fn outranks(said_by: &Actor, now: &Actor) -> bool {
    !said_by.unverified && now.unverified
}

fn is_same_claim(claim: &FalseClaim, note: &NotePath, statement: &StatementId) -> bool {
    claim.statement == *statement && (statement.is_known_in_every_note() || claim.note == *note)
}

struct HistoryOf<'a> {
    store: &'a AgentStore,
    read: HashMap<(NotePath, ContentHash), Option<HashSet<StatementId>>>,
}

impl KeptVersions for HistoryOf<'_> {
    fn says(&mut self, note: &NotePath, version: &ContentHash, statement: &StatementId) -> Option<bool> {
        let read = self.read.entry((note.clone(), version.clone()));
        let held = read.or_insert_with(|| {
            let text = self.store.text_at_version(note, version)?;
            Some(statements(&text).into_iter().map(|s| s.id).collect())
        });
        held.as_ref().map(|held| held.contains(statement))
    }
}

impl AgentStore {
    pub fn mark_false(&self, path: &NotePath, text: &str, at: usize, instead: Option<&str>) -> Result<FalseClaim, String> {
        if self.is_locked(path) {
            return Err("A sentence in a locked folder can't be marked: the record would hold its words.".into());
        }
        let found = statements(text).into_iter().find(|s| s.range.start <= at && at < s.range.end);
        let Statement { id, text: words, .. } = found.ok_or("There is no sentence there.")?;
        let marked_before = self.with_origins(|index| index.false_claims.about(path, &id).cloned());
        if marked_before.is_some_and(|c| outranks(&c.said_by, &self.decider())) {
            return Err("You marked this false in the Quire app already.".into());
        }
        let instead = instead.map(one_line).filter(|i| !i.is_empty());
        if instead.as_ref() == Some(&words) {
            return Err("What is true instead is the same sentence.".into());
        }
        if instead.as_ref().is_some_and(|i| i.chars().count() > LONGEST_TEXT) {
            return Err(format!("What is true instead can have {LONGEST_TEXT} characters at most."));
        }
        let stored = StoredClaim { s: id.clone(), words: shortened(&words), instead };
        self.log_about_claims(path, CLAIM, serde_json::to_value(&stored).map_err(|e| e.to_string())?)?;
        self.with_origins(|index| index.false_claims.about(path, &id).cloned()).ok_or_else(|| "The mark wasn't kept.".into())
    }

    pub fn false_claims(&self) -> Vec<FalseClaim> {
        self.with_origins(|index| index.false_claims.claims.clone())
    }

    pub fn take_back_claim(&self, claim: &FalseClaim) -> Result<(), String> {
        if outranks(&claim.said_by, &self.decider()) {
            return Err("You marked this false in the Quire app, so only there can it be taken back.".into());
        }
        self.log_about_claims(&claim.note, UNDOES, claim.id.clone().into())
    }

    pub fn say_still_true(&self, claim: &FalseClaim, note: &NotePath, sentence: &StatementId) -> Result<(), String> {
        if self.decider().unverified {
            return Err("Only you can say that a sentence still holds, in the Quire app.".into());
        }
        let kept = StoredStillTrue { claim: claim.id.clone(), s: sentence.clone() };
        self.log_about_claims(note, STILL_TRUE, serde_json::to_value(kept).map_err(|e| e.to_string())?)
    }

    fn log_about_claims(&self, path: &NotePath, field: &str, value: serde_json::Value) -> Result<(), String> {
        let at = self.now_ms().max(self.with_origins(OriginIndex::newest).saturating_add(1));
        let mut entry = LedgerEntry::new(self.decider(), Op::Retract, at).path(path);
        entry.other.insert(field.into(), value);
        self.append_to_log(&entry)
    }

    pub fn what_rests_on(&self, claim: &FalseClaim) -> Vec<Resting> {
        self.what_rests_on_each(std::slice::from_ref(claim)).pop().unwrap_or_default()
    }

    pub fn what_rests_on_each(&self, claims: &[FalseClaim]) -> Vec<Vec<Resting>> {
        claims.iter().zip(self.same_words(claims)).map(|(claim, same)| self.with_followed(claim, same)).collect()
    }

    fn with_followed(&self, claim: &FalseClaim, mut found: Vec<Resting>) -> Vec<Resting> {
        let followed = self.followed_from(claim);
        let mut by_note: BTreeMap<&NotePath, Vec<&Followed>> = BTreeMap::new();
        for f in &followed {
            by_note.entry(&f.note).or_default().push(f);
        }
        for (note, followed) in by_note {
            let Some(text) = self.readable_text(note) else { continue };
            for s in statements(&text) {
                let Some(f) = followed.iter().find(|f| f.statement == s.id) else { continue };
                if let Some(link) = strength(claim, f, &s, &text) {
                    found.push(Resting { is_a_maybe: link == Strength::Maybe, ..Resting::at(note, &text, s, f.by) });
                }
            }
        }
        found.sort_by(|a, b| (a.is_a_maybe, a.by, &a.note, a.range.start).cmp(&(b.is_a_maybe, b.by, &b.note, b.range.start)));
        found
    }

    fn followed_from(&self, claim: &FalseClaim) -> Vec<Followed> {
        let all = self.followed_from_each();
        all.iter().find(|(c, _)| c.id == claim.id).map_or_default(|(_, followed)| followed.clone())
    }

    fn followed_from_each(&self) -> FollowedClaims {
        self.remembered_followers(|index| {
            let claims = &index.false_claims.claims;
            let mut history = HistoryOf { store: self, read: HashMap::new() };
            claims.iter().cloned().zip(index.rests_on_each(claims.iter(), &mut history)).collect()
        })
    }

    fn same_words(&self, claims: &[FalseClaim]) -> Vec<Vec<Resting>> {
        let plain_words: Vec<Vec<&str>> = claims.iter().map(|c| c.words.split_whitespace().filter(|w| is_plain(w)).collect()).collect();
        let mut found: Vec<Vec<Resting>> = vec![Vec::new(); claims.len()];
        let in_any_note = claims.iter().any(|c| c.statement.is_known_in_every_note());
        let notes: BTreeSet<NotePath> = if in_any_note {
            self.vault().notes().unwrap_or_default().into_iter().collect()
        } else {
            claims.iter().map(|c| c.note.clone()).collect()
        };
        for note in notes {
            let Some(text) = self.readable_text(&note) else { continue };
            let may_be_here = |(_, words): &(usize, &Vec<&str>)| words.iter().all(|w| text.contains(w));
            let looked_for: Vec<usize> = plain_words.iter().enumerate().filter(may_be_here).map(|(i, _)| i).collect();
            if looked_for.is_empty() {
                continue;
            }
            for s in statements(&text) {
                for i in looked_for.iter().copied().filter(|i| is_same_claim(&claims[*i], &note, &s.id)) {
                    found[i].push(Resting::at(&note, &text, s.clone(), RestsBy::SameWords));
                }
            }
        }
        found
    }

    fn readable_text(&self, note: &NotePath) -> Option<String> {
        self.vault().storage().read(note).ok().filter(|_| !self.is_locked(note))
    }

    pub fn doubts_in(&self, path: &NotePath, text: &str) -> Vec<(Range<usize>, Doubt)> {
        if self.with_origins(|index| index.false_claims.is_empty()) || self.is_locked(path) {
            return Vec::new();
        }
        let claims = self.followed_from_each();
        let found = statements(text);
        let mut resting: HashMap<&StatementId, &FalseClaim> = HashMap::new();
        for (claim, followed) in claims.iter() {
            for f in followed.iter().filter(|f| f.note == *path) {
                let is_here = |s: &Statement| s.id == f.statement && strength(claim, f, s, text) == Some(Strength::Known);
                if found.iter().any(is_here) {
                    resting.entry(&f.statement).or_insert(claim);
                }
            }
        }
        let doubt_about = |s: &Statement| {
            let about = claims.iter().map(|(claim, _)| claim).find(|c| is_same_claim(c, path, &s.id)).cloned().map(Doubt::False);
            about.or_else(|| resting.get(&s.id).map(|claim| Doubt::RestsOn((*claim).clone())))
        };
        found.into_iter().filter_map(|s| Some((s.range.clone(), doubt_about(&s)?))).collect()
    }

    pub(crate) fn refuse_false_claims(&self, writer: &Actor, path: &NotePath, before: Option<&str>, after: &str) -> Result<(), WriteError> {
        if writer.kind != ActorKind::Agent || self.with_origins(|index| index.false_claims.is_empty()) {
            return Ok(());
        }
        let there_before: HashSet<StatementId> = before.map_or_default(statements).into_iter().map(|s| s.id).collect();
        let new = statements(after).into_iter().filter(|s| !there_before.contains(&s.id));
        let refused = self.with_origins(|index| new.into_iter().find_map(|s| index.false_claims.about(path, &s.id).cloned()));
        let Some(claim) = refused else { return Ok(()) };
        let may_read = self.effective_mode(writer, &claim.note, OpKind::Read) != Mode::Deny;
        let instead = claim.instead_for_agents().filter(|_| may_read);
        Err(WriteError::FalseClaim { path: path.clone(), claim: claim.words, instead })
    }

    pub fn suggest_correction(&self, claim: &FalseClaim) -> Result<Option<ProposalId>, String> {
        let policy = self.policy();
        let mut places: BTreeMap<NotePath, Vec<Range<usize>>> = BTreeMap::new();
        for r in self.same_words(std::slice::from_ref(claim)).into_iter().flatten() {
            if policy.role_of(r.note.as_str()) != Some(ZoneRole::Raw) {
                places.entry(r.note).or_default().push(r.range);
            }
        }
        let mut changes = Vec::new();
        for (note, mut ranges) in places {
            let Some(before) = self.readable_text(&note) else { continue };
            ranges.retain(|r| before.get(r.clone()).is_some() && can_be_replaced_by_a_sentence(&before, r));
            if ranges.is_empty() {
                continue;
            }
            ranges.sort_by_key(|r| std::cmp::Reverse(r.start));
            let after = ranges.into_iter().fold(before.clone(), |text, range| match &claim.instead {
                Some(instead) => with_replaced(&text, range, instead),
                None => without(&text, range),
            });
            changes.push(ProposalChange::edit(&note, &before, &after));
        }
        if changes.is_empty() {
            return Ok(None);
        }
        changes.sort_by(|a, b| a.subject().cmp(&b.subject()));
        let (actor, now) = (Actor::job(TAKE_BACK_JOB, &self.device().id), self.now_ms());
        let proposal = Proposal {
            format: PROPOSAL_FORMAT,
            id: ProposalId::new(now),
            created: now,
            updated: now,
            status: ProposalStatus::Pending,
            actor: actor.clone(),
            run: None,
            title: format!("Correct “{}”", shortened(&claim.words)),
            rationale: if claim.said_by.unverified { "A command marked this sentence false." } else { "You marked this sentence false." }
                .into(),
            sources: Vec::new(),
            trust: Trust::Trusted,
            untrusted_source: None,
            changes,
            other: Other::new(),
        };
        ProposalStore::new(self.vault().clone()).save(&proposal).map_err(|e| e.to_string())?;
        let mut entry = LedgerEntry::new(actor, Op::Propose, now);
        entry.proposal = Some(proposal.id.clone());
        self.record(&entry);
        Ok(Some(proposal.id))
    }
}

impl Resting {
    fn at(note: &NotePath, text: &str, statement: Statement, by: RestsBy) -> Self {
        let line = text[..statement.range.start].matches('\n').count() + 1;
        Self { note: note.clone(), range: statement.range, line, words: statement.text, by, is_a_maybe: false, statement: statement.id }
    }
}

fn is_plain(word: &str) -> bool {
    word.chars().all(|c| c.is_ascii_alphanumeric())
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn shortened(text: &str) -> String {
    match text.char_indices().nth(LONGEST_TEXT) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Strength {
    Known,
    Maybe,
}

fn strength(claim: &FalseClaim, followed: &Followed, sentence: &Statement, note: &str) -> Option<Strength> {
    let (told, says) = (words(&claim.words), words(&sentence.text));
    let became_another = followed.by == RestsBy::Reworded && followed.through == claim.statement && !are_alike(&told, &says);
    if became_another {
        return None;
    }
    let same_subject = share_telling_words(&told, &says);
    let start = sentence.range.start;
    let line_start = note[..start].rfind('\n').map_or(0, |i| i + 1);
    let is_heading = note[line_start..start].trim_end().ends_with('#') && only_marks_before(note, line_start, start);
    match followed.by {
        _ if is_heading && !same_subject => None,
        RestsBy::ReadingIt => same_subject.then_some(Strength::Maybe),
        _ if followed.each_step_names_a_sentence || same_subject => Some(Strength::Known),
        _ => Some(Strength::Maybe),
    }
}

fn share_telling_words(a: &[String], b: &[String]) -> bool {
    let is_telling = |w: &&String| w.chars().count() >= LETTERS_OF_A_TELLING_WORD || w.chars().any(char::is_numeric);
    let telling: HashSet<&String> = a.iter().filter(is_telling).collect();
    b.iter().filter(|w| telling.contains(w)).collect::<HashSet<_>>().len() >= WORDS_IN_COMMON
}

fn with_replaced(text: &str, range: Range<usize>, new: &str) -> String {
    format!("{}{new}{}", &text[..range.start], &text[range.end..])
}

fn without(text: &str, range: Range<usize>) -> String {
    let line_start = text[..range.start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[range.end..].find('\n').map_or(text.len(), |i| range.end + i + 1);
    if only_marks_before(text, line_start, range.start) && text[range.end..line_end].trim().is_empty() {
        let follows_a_blank_line = text[..line_start].is_empty() || text[..line_start].ends_with("\n\n");
        let blank_after = usize::from(follows_a_blank_line && text[line_end..].starts_with('\n'));
        return format!("{}{}", &text[..line_start], &text[line_end + blank_after..]);
    }
    let (before, after) = (&text[..range.start], &text[range.end..]);
    let after = if before.is_empty() || before.ends_with(char::is_whitespace) { after.trim_start_matches([' ', '\t']) } else { after };
    if after.is_empty() || after.starts_with('\n') {
        format!("{}{after}", before.trim_end_matches([' ', '\t']))
    } else {
        format!("{before}{after}")
    }
}

#[cfg(test)]
#[path = "false_claims_tests.rs"]
mod tests;
