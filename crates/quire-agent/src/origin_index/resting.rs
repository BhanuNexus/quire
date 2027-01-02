// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{HashMap, HashSet, VecDeque};

use quire_vault::{ContentHash, NotePath};

use super::{Making, NoteId, OriginIndex};
use crate::actor::SourceRef;
use crate::false_claims::FalseClaim;
use crate::origin::{How, Link};
use crate::statement::{StatementId, statements};

const MOST_FOLLOWED: usize = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RestsBy {
    SameWords,
    Reworded,
    NamingIt,
    NamingItsNote,
    ReadingIt,
}

impl RestsBy {
    const fn names_the_sentence(self) -> bool {
        matches!(self, Self::SameWords | Self::Reworded | Self::NamingIt)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Followed {
    pub note: NotePath,
    pub statement: StatementId,
    pub by: RestsBy,
    pub through: StatementId,
    pub each_step_names_a_sentence: bool,
}

impl Followed {
    fn place(&self) -> (NotePath, StatementId) {
        (self.note.clone(), self.statement.clone())
    }
}

struct Step {
    note: NotePath,
    statement: StatementId,
    each_names_a_sentence: bool,
}

pub(crate) trait KeptVersions {
    fn says(&mut self, note: &NotePath, version: &ContentHash, statement: &StatementId) -> Option<bool>;
}

struct Followers<'a> {
    naming: HashMap<&'a StatementId, Vec<(&'a Making, Option<NotePath>)>>,
    rewording: HashMap<(NoteId, &'a StatementId), Vec<&'a Making>>,
    using_note: HashMap<NotePath, Vec<UseOfNote<'a>>>,
}

struct UseOfNote<'a> {
    making: &'a Making,
    version: Option<&'a ContentHash>,
    how: Option<How>,
}

impl OriginIndex {
    fn followers(&self) -> Followers<'_> {
        let mut all = Followers { naming: HashMap::new(), rewording: HashMap::new(), using_note: HashMap::new() };
        for m in self.makings.iter().filter(|m| m.id.is_some()) {
            for was in &m.was {
                all.rewording.entry((m.note, was)).or_default().push(m);
            }
            for link in &m.links {
                let Some(statement) = &link.statement else { continue };
                let source = self.changes[m.change].sources.get(link.source);
                all.naming.entry(statement).or_default().push((m, source.and_then(SourceRef::note_path).map(|p| self.path_now(p))));
            }
            for (place, source) in self.changes[m.change].sources.iter().enumerate() {
                let link: Option<&Link> = m.links.iter().find(|l| l.source == place);
                let names_a_statement = link.is_some_and(|l| l.statement.is_some());
                if let Some(note) = source.note_path().filter(|_| !names_a_statement && (link.is_some() || source.was_read())) {
                    all.using_note.entry(self.path_now(note)).or_default().push(UseOfNote {
                        making: m,
                        version: source.version.as_ref(),
                        how: link.map(|l| l.how),
                    });
                }
            }
        }
        all
    }

    pub(crate) fn rests_on_each<'a>(
        &self,
        claims: impl Iterator<Item = &'a FalseClaim>,
        kept: &mut dyn KeptVersions,
    ) -> Vec<Vec<Followed>> {
        let followers = self.followers();
        claims.map(|c| self.rests_on(c, &followers, kept)).collect()
    }

    fn rests_on(&self, claim: &FalseClaim, followers: &Followers<'_>, kept: &mut dyn KeptVersions) -> Vec<Followed> {
        let true_instead: HashSet<StatementId> = claim.instead.as_deref().map_or_default(statements).into_iter().map(|s| s.id).collect();
        let still_holds = |f: &Followed| {
            f.statement == claim.statement
                || true_instead.contains(&f.statement)
                || self.false_claims.is_still_true(claim, &f.note, &f.statement)
        };
        let mut found: Vec<Followed> = Vec::new();
        let mut visited: HashSet<(NotePath, StatementId)> = HashSet::new();
        let holders = self.notes_that_hold(&claim.statement, &claim.note);
        let mut waiting: VecDeque<Step> =
            holders.into_iter().map(|note| Step { note, statement: claim.statement.clone(), each_names_a_sentence: true }).collect();
        let (mut less_sure, mut only_read) = (VecDeque::new(), Vec::new());
        while let Some(step) = waiting.pop_front().or_else(|| {
            let next: Followed = std::iter::from_fn(|| less_sure.pop_front()).find(|f: &Followed| visited.insert(f.place()))?;
            found.push(next.clone());
            Some(Step { note: next.note, statement: next.statement, each_names_a_sentence: false })
        }) {
            for (making, by) in self.next_from(&step, claim, followers, kept) {
                let Some(statement) = making.id.clone() else { continue };
                let each_step_names_a_sentence = step.each_names_a_sentence && by.names_the_sentence();
                let note = self.notes[making.note].path.clone();
                let followed = Followed { note, statement, by, through: step.statement.clone(), each_step_names_a_sentence };
                if found.len() >= MOST_FOLLOWED || still_holds(&followed) {
                    continue;
                }
                if by == RestsBy::ReadingIt {
                    only_read.push(followed);
                } else if !each_step_names_a_sentence {
                    less_sure.push_back(followed);
                } else if visited.insert(followed.place()) {
                    waiting.push_back(Step {
                        note: followed.note.clone(),
                        statement: followed.statement.clone(),
                        each_names_a_sentence: true,
                    });
                    found.push(followed);
                }
            }
        }
        found.extend(only_read.into_iter().filter(|f| visited.insert(f.place())));
        found
    }

    fn next_from<'a>(
        &self,
        step: &Step,
        claim: &FalseClaim,
        followers: &Followers<'a>,
        kept: &mut dyn KeptVersions,
    ) -> Vec<(&'a Making, RestsBy)> {
        let Step { note, statement, .. } = step;
        let is_the_claim = *statement == claim.statement;
        let here = self.note_at.get(note).copied();
        let reworded = here.and_then(|n| followers.rewording.get(&(n, statement))).into_iter().flatten();
        let before_the_mark = reworded.filter(|m| self.changes[m.change].at < claim.at);
        let mut next: Vec<(&Making, RestsBy)> = before_the_mark.map(|m| (*m, RestsBy::Reworded)).collect();
        let named = followers.naming.get(statement).into_iter().flatten();
        let named_here = named.filter(|(_, source)| statement.is_known_in_every_note() || source.as_ref() == Some(note));
        next.extend(named_here.map(|(m, _)| (*m, RestsBy::NamingIt)));
        for UseOfNote { making, version, how } in followers.using_note.get(note).into_iter().flatten() {
            let Some(version) = version.filter(|_| how.is_some() || is_the_claim) else { continue };
            match kept.says(note, version, statement) {
                Some(true) if how.is_some() => next.push((making, RestsBy::NamingItsNote)),
                Some(true) => next.push((making, RestsBy::ReadingIt)),
                None if is_the_claim => next.push((making, RestsBy::ReadingIt)),
                Some(false) | None => {}
            }
        }
        next
    }

    fn notes_that_hold(&self, claim: &StatementId, at: &NotePath) -> Vec<NotePath> {
        let mut notes = vec![at.clone()];
        if claim.is_known_in_every_note() {
            notes.extend(self.makings_named(claim).map(|m| self.notes[m.note].path.clone()));
        }
        let mut seen = HashSet::new();
        notes.retain(|n| seen.insert(n.clone()));
        notes
    }
}
