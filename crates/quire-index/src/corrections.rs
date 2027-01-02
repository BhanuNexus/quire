// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::fulltext::{DocId, Query};
use crate::index::Index;
use crate::scope::{DocStats, ScopeRead};
use crate::tokenize::{fold_str, stem_owned};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Correction {
    pub written: String,
    pub read_as: Vec<String>,
}

impl std::fmt::Display for Correction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "No note has “{}”. Searched for “{}” instead.", self.written, self.read_as.join("” or “"))
    }
}

fn word_with_term<'a>(text: &'a str, term: &str) -> Option<&'a str> {
    text.split(|c: char| !c.is_alphanumeric()).find(|word| stem_owned(fold_str(word)) == term)
}

impl Index {
    pub fn corrections(&self, query: &str) -> Vec<Correction> {
        self.corrections_in(query, ScopeRead::Full)
    }

    pub fn corrections_in(&self, query: &str, scope: ScopeRead<'_>) -> Vec<Correction> {
        let stats = scope.notes();
        let plan = self.fulltext.plan(&Query::parse(query), stats);
        plan.corrected()
            .map(|(term, corrections)| Correction {
                written: word_with_term(query, term).unwrap_or(term).to_string(),
                read_as: corrections.map(|c| self.as_a_note_writes_it(c, stats)).collect(),
            })
            .collect()
    }

    fn as_a_note_writes_it(&self, term: &str, stats: Option<&DocStats>) -> String {
        let mut docs: Vec<(DocId, f32)> = Vec::new();
        if let Some(id) = self.fulltext.term_id(term) {
            self.fulltext.members(id, stats, &mut docs);
        }
        let note = docs.first().and_then(|(id, _)| self.get(self.fulltext.path_of(*id)?));
        let written = note.and_then(|note| {
            word_with_term(&note.title, term).map(str::to_string).or_else(|| word_with_term(&self.plain_of(note), term).map(str::to_string))
        });
        written.unwrap_or_else(|| term.to_string())
    }
}

impl crate::actor::Scoped<'_> {
    pub fn corrections(&self, query: &str) -> Vec<Correction> {
        self.index().corrections_in(query, self.scope())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NoteRecord;
    use quire_vault::NotePath;

    fn index() -> Index {
        let mut index = Index::new();
        for (path, text) in
            [("Cluster.md", "# Cluster\nMove the Kubernetes nodes.\n"), ("Kitchen.md", "# Kitchen\nA bicycle and two budgets.\n")]
        {
            index.insert_record(NoteRecord::from_source(NotePath::new(path), text), text.to_string());
        }
        index.recount();
        index.refresh();
        index
    }

    #[test]
    fn a_word_no_note_has_is_told_with_what_was_searched_instead() {
        let told = index().corrections("move kubrenetes");
        assert_eq!(told, [Correction { written: "kubrenetes".into(), read_as: vec!["Kubernetes".into()] }]);
        assert_eq!(told[0].to_string(), "No note has “kubrenetes”. Searched for “Kubernetes” instead.");
    }

    #[test]
    fn words_that_notes_have_and_words_like_none_are_not_corrected() {
        for query in ["kubernetes", "budget", "kuber", "zeppelin", "\"kubrenetes\"", ""] {
            assert_eq!(index().corrections(query), [], "{query}");
        }
    }
}
