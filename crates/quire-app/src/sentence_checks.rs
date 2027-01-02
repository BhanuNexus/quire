// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quire_text::Selection;

use crate::commands::Command;
use crate::document::{DocId, Document};
use crate::false_claims::Concern;
use crate::origins::{CheckDone, CheckReceipt, StatementOrigin, StatementTrust};
use crate::workspace::{NoticeLevel, UiRequest, Workspace};

const NOTHING_TO_CHECK: &str = "Nothing in this note waits for a check";
const LOOK_FOR_RESULT_EVERY: Duration = Duration::from_millis(60);

#[derive(Default)]
pub struct SentenceChecks {
    shown: Option<KnownSentences>,
    last_check: Option<LastCheck>,
}

struct KnownSentences {
    doc: DocId,
    revision: u64,
    text: Rc<str>,
    looked_up: Arc<[StatementOrigin]>,
    sentences: Vec<StatementOrigin>,
}

struct LastCheck {
    doc: DocId,
    receipt: CheckReceipt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checking {
    SentenceAtCaret,
    WholeNote,
}

impl KnownSentences {
    fn follow_edits(&mut self, doc: &Document) {
        if self.revision == doc.revision() {
            return;
        }
        let text = doc.text();
        let edit = Edit::between(&self.text, &text);
        self.sentences.retain_mut(|sentence| {
            sentence.range = edit.moved(&sentence.range);
            !sentence.range.is_empty()
        });
        self.revision = doc.revision();
        self.text = text;
    }
}

struct Edit {
    replaced: Range<usize>,
    new_len: usize,
}

impl Edit {
    fn between(old: &str, new: &str) -> Self {
        let same_start = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b).count();
        let start = new.floor_char_boundary(same_start).min(old.floor_char_boundary(same_start));
        let same_end = old[start..].bytes().rev().zip(new[start..].bytes().rev()).take_while(|(a, b)| a == b).count();
        let old_end = old.ceil_char_boundary(old.len() - same_end);
        Self { replaced: start..old_end, new_len: new.len() - (old.len() - old_end) - start }
    }

    fn moved(&self, range: &Range<usize>) -> Range<usize> {
        let new_end = self.replaced.start + self.new_len;
        let after = |at: usize| at - self.replaced.end + new_end;
        let start = match range.start {
            at if at >= self.replaced.end => after(at),
            at if at <= self.replaced.start => at,
            _ => new_end,
        };
        let end = match range.end {
            at if at <= self.replaced.start => at,
            at if at >= self.replaced.end => after(at),
            _ => self.replaced.start,
        };
        start..end.max(start)
    }
}

impl Workspace {
    pub fn sentence_origins(&self) -> &[StatementOrigin] {
        let Some(doc) = self.active_doc() else { return &[] };
        let known = self.features.sentence_checks.shown.as_ref();
        known.filter(|k| k.doc == doc.id && k.revision == doc.revision()).map_or(&[], |k| &k.sentences)
    }

    pub fn unchecked_sentences(&self) -> impl Iterator<Item = &StatementOrigin> {
        self.sentence_origins().iter().filter(|sentence| sentence.trust == StatementTrust::Untrusted)
    }

    pub fn sentences_of_concern(&self) -> impl Iterator<Item = &StatementOrigin> {
        self.sentence_origins().iter().filter(|sentence| Concern::about(sentence).is_some())
    }

    pub fn sentences_touching(&self, bytes: &Range<usize>) -> &[StatementOrigin] {
        let sentences = self.sentence_origins();
        let first = sentences.partition_point(|sentence| sentence.range.end <= bytes.start);
        let count = sentences[first..].partition_point(|sentence| sentence.range.start < bytes.end);
        &sentences[first..first + count]
    }

    pub fn follows_one_marked_alike(&self, sentence: &StatementOrigin) -> bool {
        let sentences = self.sentence_origins();
        let place = sentences.partition_point(|other| other.range.start < sentence.range.start);
        place.checked_sub(1).is_some_and(|before| Concern::about(&sentences[before]) == Concern::about(sentence))
    }

    pub fn sentence_at_caret(&self) -> Option<&StatementOrigin> {
        let caret = self.caret_byte()?;
        let sentences = self.sentence_origins();
        sentences.iter().find(|s| s.range.contains(&caret)).or_else(|| sentences.iter().find(|s| s.range.end == caret))
    }

    fn caret_byte(&self) -> Option<usize> {
        self.active_doc().map(|doc| doc.buffer().char_to_byte(doc.selection().head))
    }

    pub fn sentences_just_checked(&self) -> Option<usize> {
        let last = self.features.sentence_checks.last_check.as_ref()?;
        self.active_doc().filter(|doc| doc.id == last.doc).map(|_| last.receipt.statements)
    }

    pub fn dismiss_last_check(&mut self) {
        self.features.sentence_checks.last_check = None;
    }

    pub fn mark_checked(&mut self, checking: Checking) {
        if self.unchecked_sentences().next().is_none() {
            self.notify(NoticeLevel::Info, NOTHING_TO_CHECK);
            return;
        }
        let whole = self.active_doc().map(|doc| 0..doc.buffer().len_bytes());
        let range = match checking {
            Checking::SentenceAtCaret => self.selected_bytes().or_else(|| self.sentence_at_caret().map(|s| s.range.clone())),
            Checking::WholeNote => whole,
        };
        match range {
            Some(range) => self.mark_range_checked(range),
            None => self.notify(NoticeLevel::Info, "Put the caret in a marked sentence first"),
        }
    }

    pub fn mark_words_checked(&mut self, range: Range<usize>, words_read: &str) {
        let unchanged = self.active_doc().is_some_and(|doc| doc.text().get(range.clone()) == Some(words_read));
        if unchanged {
            self.mark_range_checked(range);
        } else {
            self.notify(NoticeLevel::Warn, "The note changed while you were reading. Read the sentence again, then check it.");
        }
    }

    fn mark_range_checked(&mut self, range: Range<usize>) {
        let Some(id) = self.active_doc().map(|doc| doc.id) else { return };
        if let Err(why) = self.check_statements(id, range) {
            self.notify(NoticeLevel::Error, format!("Couldn't record your check: {why}"));
        }
    }

    fn selected_bytes(&self) -> Option<Range<usize>> {
        let doc = self.active_doc()?;
        let selection = doc.selection();
        let byte = |at| doc.buffer().char_to_byte(at);
        (!selection.is_empty()).then(|| byte(selection.start())..byte(selection.end()))
    }

    pub fn undo_last_check(&mut self) {
        let Some(last) = self.features.sentence_checks.last_check.take() else {
            self.notify(NoticeLevel::Info, "There is no check to take back");
            return;
        };
        if let Err(why) = self.take_back_check(last.receipt) {
            self.notify(NoticeLevel::Error, format!("Couldn't take the check back: {why}"));
        }
    }

    pub fn go_to_next_marked_sentence(&mut self) {
        let caret = self.caret_byte().unwrap_or_default();
        let first = self.sentences_of_concern().next();
        let next = self.sentences_of_concern().find(|sentence| sentence.range.start > caret).or(first);
        let Some(start) = next.map(|sentence| sentence.range.start) else {
            self.notify(NoticeLevel::Info, NOTHING_TO_CHECK);
            return;
        };
        if let Some(doc) = self.active_doc_mut() {
            doc.set_selection(Selection::cursor(doc.byte_to_char(start)));
        }
        self.request_ui(UiRequest::RevealCaret);
    }
}

pub(crate) fn tick(ws: &mut Workspace) -> bool {
    let check_finished = report_finished_check(ws);
    show_latest_origins(ws) | check_finished
}

fn report_finished_check(ws: &mut Workspace) -> bool {
    let Some(result) = ws.finished_check() else { return false };
    match result {
        Ok(CheckDone::Checked(Some(receipt))) => {
            let doc = ws.active_doc().filter(|doc| doc.path.as_ref() == Some(&receipt.note)).map(|doc| doc.id);
            ws.features.sentence_checks.last_check = doc.map(|doc| LastCheck { doc, receipt });
        }
        Ok(CheckDone::Checked(None)) => ws.notify(NoticeLevel::Info, "Nothing there needs a check"),
        Ok(CheckDone::TakenBack) => ws.notify(NoticeLevel::Info, "Took the check back; the marks return"),
        Ok(CheckDone::StillTrue) => ws.notify(NoticeLevel::Info, "Noted: it holds without the false sentence"),
        Err(why) => ws.notify(NoticeLevel::Error, format!("Couldn't record that: {why}")),
    }
    true
}

fn show_latest_origins(ws: &mut Workspace) -> bool {
    let Some(id) = ws.active_doc().map(|doc| doc.id) else {
        return ws.features.sentence_checks.shown.take().is_some();
    };
    let latest = ws.statement_origins(id);
    let mut shown = ws.features.sentence_checks.shown.take().filter(|known| known.doc == id);
    let Some(doc) = ws.active_doc() else { return false };
    if let Some(known) = &mut shown {
        known.follow_edits(doc);
    }
    let latest = latest.filter(|(revision, _)| *revision == doc.revision());
    let news = latest.filter(|(_, origins)| shown.as_ref().is_none_or(|known| !Arc::ptr_eq(&known.looked_up, origins)));
    let changed = news.is_some();
    if let Some((revision, origins)) = news {
        shown = Some(KnownSentences { doc: id, revision, text: doc.text(), sentences: origins.to_vec(), looked_up: origins });
    }
    ws.features.sentence_checks.shown = shown;
    changed
}

pub(crate) fn next_deadline(ws: &Workspace) -> Option<Instant> {
    ws.origins.is_working().then(|| Instant::now() + LOOK_FOR_RESULT_EVERY)
}

pub(crate) fn run(ws: &mut Workspace, cmd: Command) -> Option<UiRequest> {
    match cmd {
        Command::CheckSentence => ws.mark_checked(Checking::SentenceAtCaret),
        Command::CheckWholeNote => ws.mark_checked(Checking::WholeNote),
        Command::UndoCheck => ws.undo_last_check(),
        Command::NextUncheckedSentence => ws.go_to_next_marked_sentence(),
        Command::ShowSentenceOrigin if ws.sentence_at_caret().is_none() => {
            ws.notify(NoticeLevel::Info, "Put the caret in a sentence of a saved note first");
        }
        Command::ShowSentenceOrigin | Command::ShowReadLog => return Some(UiRequest::Feature(cmd)),
        _ => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;
    use quire_agent::{Actor, Change, ChangeSet, Via};
    use quire_vault::Vault;

    const CLAIM: &str = "Refunds take 999 days to arrive.";

    fn note_with_an_unchecked_claim() -> Workspace {
        let mut ws = Workspace::new(Settings::default());
        ws.attach_vault(Vault::in_memory(&[("raw/page.md", &format!("{CLAIM}\n"))]));
        let agent = ws.agent_store().unwrap().clone();
        let reader = Actor::agent("mcp:reader", "Reader", Via::McpStdio, &agent.device().id);
        agent.gave(&reader, &"raw/page.md".into(), &format!("{CLAIM}\n"));
        let text = format!("# Refunds\n\n{CLAIM}\n");
        agent.submit(&reader, ChangeSet::one(Change::Create { path: "wiki/A.md".into(), text })).unwrap();
        ws.open_note(&"wiki/A.md".into());
        ws
    }

    fn tick_until(ws: &mut Workspace, done: impl Fn(&Workspace) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(ws) {
            assert!(Instant::now() < deadline, "it never happened");
            tick(ws);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn unchecked_texts(ws: &Workspace) -> Vec<String> {
        let text = ws.active_doc().unwrap().text();
        ws.unchecked_sentences().map(|sentence| text[sentence.range.clone()].to_string()).collect()
    }

    fn has_unchecked(ws: &Workspace) -> bool {
        ws.unchecked_sentences().next().is_some()
    }

    #[test]
    fn a_check_ends_the_mark_and_taking_it_back_returns_it() {
        let mut ws = note_with_an_unchecked_claim();
        tick_until(&mut ws, has_unchecked);
        ws.go_to_next_marked_sentence();
        assert_eq!(ws.sentence_at_caret().map(|s| s.trust), Some(StatementTrust::Untrusted));

        ws.run(Command::CheckSentence);
        tick_until(&mut ws, |ws| ws.sentences_just_checked() == Some(1) && unchecked_texts(ws).len() == 1);
        ws.run(Command::CheckWholeNote);
        tick_until(&mut ws, |ws| !ws.sentence_origins().is_empty() && !has_unchecked(ws));

        ws.run(Command::UndoCheck);
        tick_until(&mut ws, has_unchecked);
        assert_eq!(ws.sentences_just_checked(), None);
    }

    #[test]
    fn words_that_changed_while_being_read_are_not_checked() {
        let mut ws = note_with_an_unchecked_claim();
        tick_until(&mut ws, has_unchecked);
        let range = ws.unchecked_sentences().last().unwrap().range.clone();
        let changed = ws.active_doc().unwrap().text().replace("999", "111");
        ws.active_doc_mut().unwrap().replace_minimally(&changed);

        ws.mark_words_checked(range.clone(), CLAIM);
        assert!(!ws.origins.is_working(), "no check was started");
        assert!(ws.notices.last().unwrap().text.contains("changed"));

        ws.mark_words_checked(range, &CLAIM.replace("999", "111"));
        assert!(ws.origins.is_working());
    }

    #[test]
    fn marks_stay_on_their_words_while_typing() {
        let mut ws = note_with_an_unchecked_claim();
        tick_until(&mut ws, |ws| unchecked_texts(ws).contains(&CLAIM.to_string()));
        for text in [format!("# Refunds for é\n\n{CLAIM}\n"), format!("# Refunds for é\n\n{CLAIM} More.\n")] {
            ws.active_doc_mut().unwrap().replace_minimally(&text);
            show_latest_origins(&mut ws);
        }
        assert!(unchecked_texts(&ws).contains(&CLAIM.to_string()), "{:?}", unchecked_texts(&ws));
    }

    #[test]
    fn an_edit_moves_the_ranges_after_it_and_shrinks_those_it_cuts() {
        let edit = Edit::between("one two three", "one 2 three");
        assert_eq!((edit.replaced.clone(), edit.new_len), (4..7, 1));
        assert_eq!(edit.moved(&(0..3)), 0..3);
        assert_eq!(edit.moved(&(8..13)), 6..11);
        assert_eq!(edit.moved(&(0..13)), 0..11);
        assert!(edit.moved(&(4..6)).is_empty());
        let accents = Edit::between("é", "è");
        assert_eq!((accents.replaced, accents.new_len), (0..2, 2));
    }
}
