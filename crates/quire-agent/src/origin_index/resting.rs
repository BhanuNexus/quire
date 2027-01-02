// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{HashMap, HashSet, VecDeque};

use quire_vault::{ContentHash, NotePath};

use super::{Making, NoteId, OriginIndex};
use crate::false_claims::FalseClaim;
use crate::origin::{How, Link};
use crate::statement::StatementId;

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
    pub const fn is_on_record(self) -> bool {
        !matches!(self, Self::ReadingIt)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Followed {
    pub note: NotePath,
    pub statement: StatementId,
    pub by: RestsBy,
    pub through: StatementId,
}

pub(crate) trait KeptVersions {
    fn says(&mut self, note: &NotePath, version: &ContentHash, statement: &StatementId) -> Option<bool>;
}

struct Followers<'a> {
    naming: HashMap<&'a StatementId, Vec<&'a Making>>,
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
            for statement in m.links.iter().filter_map(|l| l.statement.as_ref()) {
                all.naming.entry(statement).or_default().push(m);
            }
            for (place, source) in self.changes[m.change].sources.iter().enumerate() {
                let link: Option<&Link> = m.links.iter().find(|l| l.source == place);
                let names_a_statement = link.is_some_and(|l| l.statement.is_some());
                if let Some(note) = source.note_path().filter(|_| !names_a_statement && (link.is_some() || source.was_read())) {
                    all.using_note.entry(note).or_default().push(UseOfNote {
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
        let (claimed_false_at, at, claim) = (claim.at, &claim.note, &claim.statement);
        let mut found = Vec::new();
        let mut maybes = Vec::new();
        let mut visited: HashSet<(NotePath, StatementId)> = HashSet::from([(at.clone(), claim.clone())]);
        let mut waiting: VecDeque<(NotePath, StatementId)> =
            self.notes_that_hold(claim, at).into_iter().map(|n| (n, claim.clone())).collect();
        while let Some((note, statement)) = waiting.pop_front() {
            let here = self.note_at.get(&note).copied();
            let mut next: Vec<(&Making, RestsBy)> = Vec::new();
            let reworded = here.and_then(|n| followers.rewording.get(&(n, &statement))).into_iter().flatten();
            next.extend(reworded.filter(|m| self.changes[m.change].at < claimed_false_at).map(|m| (*m, RestsBy::Reworded)));
            next.extend(followers.naming.get(&statement).into_iter().flatten().map(|m| (*m, RestsBy::NamingIt)));
            for UseOfNote { making, version, how } in followers.using_note.get(&note).into_iter().flatten() {
                let is_the_claim = statement == *claim;
                let Some(version) = version.filter(|_| how.is_some() || is_the_claim) else { continue };
                match kept.says(&note, version, &statement) {
                    Some(true) if how.is_some() => next.push((making, RestsBy::NamingItsNote)),
                    Some(true) => next.push((making, RestsBy::ReadingIt)),
                    None if is_the_claim => next.push((making, RestsBy::ReadingIt)),
                    Some(false) | None => {}
                }
            }
            next.sort_by_key(|(_, by)| *by);
            for (m, by) in next {
                let (Some(id), path) = (&m.id, &self.notes[m.note].path) else { continue };
                let followed = Followed { note: path.clone(), statement: id.clone(), by, through: statement.clone() };
                if id == claim {
                    continue;
                }
                if !by.is_on_record() {
                    maybes.push(followed);
                } else if found.len() < MOST_FOLLOWED && visited.insert((path.clone(), id.clone())) {
                    found.push(followed);
                    waiting.push_back((path.clone(), id.clone()));
                }
            }
        }
        found.extend(maybes.into_iter().filter(|m| visited.insert((m.note.clone(), m.statement.clone()))));
        found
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
