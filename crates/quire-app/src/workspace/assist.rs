// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::Arc;

use crossbeam_channel::Receiver;
use quire_intel::llm::{Assist, LlmError, build_request};
use quire_text::{EditKind, Selection, Transaction};

use super::Workspace;
use crate::document::DocId;

pub struct AssistResult {
    pub doc: DocId,
    pub task: Assist,
    pub selection: Selection,
    pub output: Result<String, String>,
}

pub(super) type PendingAssist = (DocId, Selection, Assist, Receiver<Result<String, LlmError>>);

const NOTES_FOR_A_QUESTION: usize = 6;
const MAX_CHARS_PER_NOTE: usize = 4000;

impl Workspace {
    pub fn assistant_name(&self) -> &str {
        self.assistant.name()
    }

    pub fn assist_pending(&self) -> bool {
        self.pending_assist.is_some()
    }

    pub fn start_assist(&mut self, task: Assist) {
        if crate::secure_state::refuse_ai_for_active(self) {
            return;
        }
        let Some(doc) = self.active_doc() else { return };
        let sel = doc.selection();
        let text = if sel.is_empty() { doc.text().to_string() } else { doc.buffer().slice(sel.range()) };
        let text = if let Assist::Ask { .. } = task { self.context_for_question(&text) } else { text };
        let rx = quire_intel::llm::spawn(Arc::clone(&self.assistant), task.clone(), build_request(&task, &text));
        self.pending_assist = Some((doc.id, sel, task, rx));
    }

    fn context_for_question(&self, question: &str) -> String {
        let ix = self.index.read();
        ix.search(question, NOTES_FOR_A_QUESTION)
            .into_iter()
            .filter_map(|h| {
                Some(format!("## [[{}]]\n{}\n", h.path.stem(), ix.source(&h.path)?.chars().take(MAX_CHARS_PER_NOTE).collect::<String>()))
            })
            .collect()
    }

    pub(super) fn poll_assist(&mut self) -> bool {
        let Some((_, _, _, rx)) = &self.pending_assist else {
            return false;
        };
        let Ok(res) = rx.try_recv() else { return false };
        let (doc, selection, task, _) = self.pending_assist.take().expect("checked above");
        self.assist_result = Some(AssistResult { doc, task, selection, output: res.map_err(|e| e.to_string()) });
        true
    }

    pub fn accept_assist(&mut self, replace: bool) {
        let Some(res) = self.assist_result.take() else {
            return;
        };
        let Ok(text) = res.output else { return };
        let Some(i) = self.doc_pos(res.doc) else {
            return;
        };
        self.active = Some(i);
        let doc = &mut self.docs[i];
        let sel = res.selection.clamp(doc.buffer().len_chars());
        let tx = if replace && !sel.is_empty() {
            Transaction::replace(sel.start(), sel.end(), text)
        } else {
            let at = if sel.is_empty() { doc.buffer().len_chars() } else { sel.end() };
            Transaction::insert(at, format!("\n\n{text}\n"))
        };
        doc.apply_own(tx, EditKind::Other);
    }
}
