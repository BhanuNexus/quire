// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ops::Range;

use quire_agent::{AgentStore, StatementOrigin, StatementTrust};
pub use quire_agent::{Doubt, FalseClaim, Resting, RestsBy};
use quire_vault::NotePath;

use crate::agent_state::Bg;
use crate::commands::Command;
use crate::workspace::{NoticeLevel, UiRequest, Workspace};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Concern {
    Unchecked,
    RestsOnFalse,
    False,
}

impl Concern {
    pub const fn about(sentence: &StatementOrigin) -> Option<Self> {
        match (&sentence.doubt, sentence.trust) {
            (Some(Doubt::False(_)), _) => Some(Self::False),
            (Some(Doubt::RestsOn(_)), _) => Some(Self::RestsOnFalse),
            (None, StatementTrust::Untrusted) => Some(Self::Unchecked),
            (None, _) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accused {
    pub note: NotePath,
    pub text: String,
    pub range: Range<usize>,
}

impl Accused {
    pub fn words(&self) -> &str {
        self.text.get(self.range.clone()).unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimTopic {
    Accuse(Accused),
    Trace(Box<FalseClaim>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimTrace {
    pub claim: FalseClaim,
    pub resting: Vec<Resting>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimStep {
    Traced(Box<ClaimTrace>),
    CorrectionSuggested,
    NothingToCorrect,
    Listed(Vec<FalseClaim>),
}

pub type ClaimWork = Bg<Result<ClaimStep, String>>;

#[derive(Default)]
pub struct FalseClaimsState {
    topic: Option<ClaimTopic>,
}

fn traced(agent: &AgentStore, claim: FalseClaim) -> ClaimStep {
    let resting = agent.what_rests_on(&claim);
    ClaimStep::Traced(Box::new(ClaimTrace { claim, resting }))
}

fn listed(agent: &AgentStore) -> ClaimStep {
    let mut claims = agent.false_claims();
    claims.sort_by_key(|claim| std::cmp::Reverse(claim.at));
    ClaimStep::Listed(claims)
}

impl Workspace {
    pub fn list_false_claims(&self, work: &mut ClaimWork) {
        self.work_on_claims(work, |agent| Ok(listed(agent)));
    }

    pub fn accuse_sentence(&mut self, range: Range<usize>, words_read: &str) {
        let accused = self.active_doc().and_then(|doc| Some(Accused { note: doc.path.clone()?, text: doc.text().to_string(), range }));
        match accused.filter(|accused| accused.words() == words_read) {
            Some(accused) => self.open_claim_topic(ClaimTopic::Accuse(accused), Command::MarkSentenceFalse),
            None => self.notify(NoticeLevel::Warn, "The note changed while you were reading. Read the sentence again first."),
        }
    }

    pub fn show_claim(&mut self, claim: FalseClaim) {
        self.open_claim_topic(ClaimTopic::Trace(Box::new(claim)), Command::ShowFalseClaims);
    }

    fn open_claim_topic(&mut self, topic: ClaimTopic, shown_by: Command) {
        self.features.false_claims.topic = Some(topic);
        self.request_ui(UiRequest::Feature(shown_by));
    }

    pub const fn take_claim_topic(&mut self) -> Option<ClaimTopic> {
        self.features.false_claims.topic.take()
    }

    pub fn mark_false(&self, accused: Accused, instead: String, work: &mut ClaimWork) {
        self.work_on_claims(work, move |agent| {
            let instead = Some(instead.as_str()).filter(|i| !i.trim().is_empty());
            let claim = agent.mark_false(&accused.note, &accused.text, accused.range.start, instead)?;
            Ok(traced(agent, claim))
        });
    }

    pub fn trace_claim(&self, claim: FalseClaim, work: &mut ClaimWork) {
        self.work_on_claims(work, move |agent| Ok(traced(agent, claim)));
    }

    pub fn say_still_true(&self, claim: FalseClaim, resting: Resting, work: &mut ClaimWork) {
        self.work_on_claims(work, move |agent| {
            agent.say_still_true(&claim, &resting.note, &resting.statement)?;
            Ok(traced(agent, claim))
        });
    }

    pub fn suggest_correction(&self, claim: FalseClaim, work: &mut ClaimWork) {
        self.work_on_claims(work, move |agent| {
            let suggested = agent.suggest_correction(&claim)?;
            Ok(if suggested.is_some() { ClaimStep::CorrectionSuggested } else { ClaimStep::NothingToCorrect })
        });
    }

    pub fn take_back_claim(&self, claim: FalseClaim, work: &mut ClaimWork) {
        self.work_on_claims(work, move |agent| agent.take_back_claim(&claim).map(|()| listed(agent)));
    }

    fn work_on_claims(&self, work: &mut ClaimWork, step: impl FnOnce(&AgentStore) -> Result<ClaimStep, String> + Send + 'static) {
        let Some(agent) = self.agent_store().cloned() else { return };
        work.start(move || step(&agent));
    }

    pub fn finished_claim_step(&mut self, work: &mut ClaimWork) -> Option<Result<ClaimStep, String>> {
        let finished = work.poll()?;
        self.origins.look_again();
        Some(finished)
    }
}

pub(crate) fn run(ws: &mut Workspace, cmd: Command) -> Option<UiRequest> {
    if cmd == Command::ShowFalseClaims {
        return Some(UiRequest::Feature(cmd));
    }
    let range = ws.sentence_at_caret().map(|sentence| sentence.range.clone());
    let text = ws.active_doc().map(crate::document::Document::text);
    let words = range.zip(text).and_then(|(range, text)| text.get(range.clone()).map(|words| (range, words.to_string())));
    match words {
        Some((range, words)) => ws.accuse_sentence(range, &words),
        None => ws.notify(NoticeLevel::Info, "Put the caret in a sentence of a saved note first"),
    }
    None
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use quire_vault::Vault;

    use super::*;
    use crate::Settings;

    const CLAIM: &str = "Refunds take thirty days to arrive.";

    fn finish(ws: &mut Workspace, work: &mut ClaimWork) -> ClaimStep {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(step) = ws.finished_claim_step(work) {
                return step.unwrap();
            }
            assert!(Instant::now() < deadline, "the step never finished");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_for_concern(ws: &mut Workspace, expected: Option<Concern>) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while ws.sentence_origins().is_empty() || ws.sentence_origins().iter().find_map(Concern::about) != expected {
            assert!(Instant::now() < deadline, "never {expected:?}");
            crate::sentence_checks::tick(ws);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_sentence_is_marked_traced_corrected_and_restored() {
        let mut ws = Workspace::new(Settings::default());
        ws.attach_vault(Vault::in_memory(&[("A.md", &format!("{CLAIM}\n")), ("B.md", &format!("- {CLAIM}\n"))]));
        ws.open_note(&"A.md".into());
        wait_for_concern(&mut ws, None);
        ws.run(Command::MarkSentenceFalse);
        let Some(ClaimTopic::Accuse(accused)) = ws.take_claim_topic() else { panic!("nothing accused") };
        assert_eq!(accused.words(), CLAIM);

        let mut work = ClaimWork::default();
        ws.mark_false(accused, "Refunds take five days.".into(), &mut work);
        let ClaimStep::Traced(trace) = finish(&mut ws, &mut work) else { panic!("not traced") };
        assert_eq!(trace.resting.iter().map(|r| r.note.as_str()).collect::<Vec<_>>(), ["A.md", "B.md"]);
        wait_for_concern(&mut ws, Some(Concern::False));

        ws.suggest_correction(trace.claim.clone(), &mut work);
        assert_eq!(finish(&mut ws, &mut work), ClaimStep::CorrectionSuggested);
        ws.take_back_claim(trace.claim, &mut work);
        assert_eq!(finish(&mut ws, &mut work), ClaimStep::Listed(Vec::new()));
        wait_for_concern(&mut ws, None);
    }
}
