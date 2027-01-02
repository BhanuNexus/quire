// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_base::dates;
use quire_intel::llm::Assist;
use quire_markdown::{editing, table};
use quire_text::Selection;

use super::{NoticeLevel, UiRequest, Workspace};
use crate::commands::{Command, Owner};
use crate::settings::Theme;

impl Workspace {
    pub fn run(&mut self, cmd: Command) -> Option<UiRequest> {
        use Command as C;
        if crate::format_cmds::handles(cmd) {
            return crate::format_cmds::run(self, cmd);
        }
        if cmd.owner() != Owner::Core {
            return crate::features::run(self, cmd);
        }
        match cmd {
            C::NewNote => {
                let folder = (self.settings.editing.new_note_folder != "root")
                    .then(|| self.active_doc().and_then(|d| d.path.as_ref()).map(|p| p.folder().to_string()))
                    .flatten()
                    .filter(|f| !f.is_empty());
                match folder {
                    Some(f) => {
                        if let Err(e) = self.new_note_in(&f) {
                            self.notify(NoticeLevel::Error, e);
                        }
                    }
                    None => {
                        self.new_note(None);
                    }
                }
            }
            C::NewFromTemplate => return Some(UiRequest::PickTemplate),
            C::DailyNote => {
                self.open_daily();
            }
            C::QuickOpen => return Some(UiRequest::QuickOpen),
            C::CommandPalette => return Some(UiRequest::CommandPalette),
            C::SearchVault => return Some(UiRequest::Search),
            C::ShowTasks => return Some(UiRequest::ShowTasks),
            C::OpenVault => return Some(UiRequest::OpenVault),
            C::RenameNote => return Some(UiRequest::Rename),
            C::DeleteNote => return Some(UiRequest::ConfirmDelete),
            C::EmptyTrash => return self.vault.is_some().then_some(UiRequest::Feature(cmd)),
            C::Find | C::FindReplace => {
                self.find.open = true;
                self.find.replace_mode = cmd == C::FindReplace;
                return Some(UiRequest::Find);
            }
            C::FindNext | C::FindPrev => {
                if !self.find_step(cmd == C::FindPrev) {
                    return Some(UiRequest::Find);
                }
            }
            C::VaultReplace => {
                self.find.vault_open = true;
                return Some(UiRequest::VaultReplace);
            }
            C::AskVault => {
                self.ask.open = true;
                return Some(UiRequest::Ask);
            }
            C::SelectAll => {
                if let Some(d) = self.active_doc_mut() {
                    let n = d.buffer().len_chars();
                    d.set_selection(Selection::new(0, n));
                }
            }
            C::AddNextOccurrence
            | C::SelectAllOccurrences
            | C::AddCursorAbove
            | C::AddCursorBelow
            | C::ToggleFold
            | C::FoldAll
            | C::UnfoldAll => {
                return Some(UiRequest::Editor(cmd));
            }
            C::Scratchpad => {
                self.open_scratchpad("");
            }
            C::Save => {
                if let Some(id) = self.active_doc().map(|d| d.id) {
                    self.lint_before_save(id);
                    self.save(id);
                }
            }
            C::CloseTab => {
                if let Some(id) = self.active_doc().map(|d| d.id) {
                    self.close(id);
                }
            }
            C::NextTab | C::PrevTab => {
                let n = self.docs.len();
                if let Some(a) = self.active.filter(|_| n > 0) {
                    self.active = Some(if cmd == C::NextTab { (a + 1) % n } else { (a + n - 1) % n });
                }
            }
            C::ExportHtml => {
                self.export_active_html();
            }
            C::CopyAsHtml => return self.copy_as_html(None).map(UiRequest::CopyHtml),
            #[cfg(feature = "typeset")]
            C::ExportPdf => self.export_active_pdf(),
            #[cfg(not(feature = "typeset"))]
            C::ExportPdf => self.notify(NoticeLevel::Info, "PDF export comes with the full edition of Quire (this is Quire Lite). Settings → About has the download; switching keeps your notes and settings."),
            C::Bold => self.wrap("**"),
            C::Italic => self.wrap("_"),
            C::InlineCode => self.wrap("`"),
            C::Strikethrough => self.wrap("~~"),
            C::Highlight => self.wrap("=="),
            C::Heading1 | C::Heading2 | C::Heading3 | C::Paragraph => {
                let level = match cmd {
                    C::Heading1 => 1,
                    C::Heading2 => 2,
                    C::Heading3 => 3,
                    _ => 0,
                };
                self.edit_active(|d| Some(editing::set_heading(d.buffer(), d.selection(), level)));
            }
            C::ToggleTask => {
                self.edit_active(|d| editing::toggle_task(d.buffer(), d.selection()));
            }
            C::Quote => {
                self.edit_active(|d| Some(editing::toggle_line_prefix(d.buffer(), d.selection(), "> ")));
            }
            C::FormatTable => {
                if !self.edit_active(|d| table::format_at(d.buffer(), d.selection())) {
                    self.notify(NoticeLevel::Info, "Caret isn't in a table (or it's already tidy)");
                }
            }
            C::InsertLink => self.insert_wikilink(),
            C::FollowLink => {
                if !self.follow_link_at_caret() {
                    self.notify(NoticeLevel::Info, "No link under the caret");
                }
            }
            C::InsertView => {
                let at_line_start = self.active_doc().is_some_and(|d| {
                    let b = d.buffer();
                    let s = d.selection().start();
                    s == b.line_to_char(b.char_to_line(s))
                });
                let lead = if at_line_start { "" } else { "\n" };
                self.insert_text(&format!("{lead}{}", crate::properties::VIEW_TEMPLATE));
            }
            C::ShowHistory => return Some(UiRequest::History),
            C::ShowShortcuts => return Some(UiRequest::Shortcuts),
            C::ResolveSyncConflicts => return Some(UiRequest::SyncConflicts),
            C::TakeTour => return Some(UiRequest::Tour),
            C::CheckForUpdates => self.check_for_updates(true),
            C::SyncSettings => return Some(UiRequest::SyncSettings),
            C::SyncNow => {
                if self.sync.config.is_some() {
                    self.sync_nudge();
                } else {
                    return Some(UiRequest::SyncSettings);
                }
            }
            C::NewProject => return self.vault.is_some().then_some(UiRequest::NewProject),
            C::NewInFolder => return self.vault.is_some().then_some(UiRequest::NewInFolder),
            C::MoveNote => return self.active_doc().and_then(|d| d.path.as_ref()).map(|_| UiRequest::MoveNote),
            C::ImportNotes => return Some(UiRequest::Import),
            C::SplitEditor => return Some(UiRequest::Split),
            C::QuickCapture => return self.vault.is_some().then_some(UiRequest::Capture),
            C::CopyParagraphLink => {
                if let Some(link) = self.paragraph_link() {
                    self.notify(NoticeLevel::Info, format!("Copied {link}"));
                    return Some(UiRequest::Copy(link));
                }
            }
            C::CopyNoteLink => match self.active_note_link() {
                Some(link) => {
                    self.notify(NoticeLevel::Info, format!("Copied {link}"));
                    return Some(UiRequest::Copy(link));
                }
                None => self.notify(NoticeLevel::Warn, "Only a note in a vault has a link for other apps"),
            },
            C::ShowGraph => return self.vault.is_some().then_some(UiRequest::Graph),
            C::PublishSite => return self.vault.is_some().then_some(UiRequest::Publish),
            C::OpenSettings => return Some(UiRequest::Settings),
            C::InsertDate => {
                let today = dates::today_ymd();
                self.insert_text(&today);
            }
            C::Undo => {
                if let Some(d) = self.active_doc_mut() {
                    d.undo();
                }
            }
            C::Redo => {
                if let Some(d) = self.active_doc_mut() {
                    d.redo();
                }
            }
            C::SwitchUndoBranch => {
                if let Some(d) = self.active_doc_mut() {
                    let n = d.undo_branches();
                    d.switch_undo_branch();
                    if n > 1 {
                        self.notify(NoticeLevel::Info, format!("Redo now follows another of {n} branches"));
                    }
                }
            }
            C::TogglePreview => self.settings.show_preview = !self.settings.show_preview,
            C::ToggleSidebar => self.settings.show_sidebar = !self.settings.show_sidebar,
            C::ToggleInsights => self.settings.show_insights = !self.settings.show_insights,
            C::FocusMode => self.focus_mode = !self.focus_mode,
            C::ToggleTheme => {
                self.settings.theme = match self.settings.theme {
                    Theme::Dark => Theme::Light,
                    _ => Theme::Dark,
                }
            }
            C::ToggleClassicEditor => {
                self.settings.editor = if self.settings.editor == "classic" { "fast".into() } else { "classic".into() };
                let name = self.settings.editor.clone();
                self.notify(NoticeLevel::Info, format!("Using the {name} editor"));
            }
            C::ZoomIn => self.settings.font_size = (self.settings.font_size + 1.0).min(40.0),
            C::ZoomOut => self.settings.font_size = (self.settings.font_size - 1.0).max(9.0),
            C::Summarize => self.start_assist(Assist::Summarize),
            C::EvaluateLine => self.evaluate_line(),
            C::LinkAllSuggestions => {
                let s = self.insights().link_suggestions.clone();
                let n = s.len();
                self.apply_link_suggestions(&s);
                self.notify(NoticeLevel::Info, format!("Linked {n} mention{}", if n == 1 { "" } else { "s" }));
            }
            C::OpenInbox
            | C::NextHunk
            | C::PrevHunk
            | C::AcceptHunk
            | C::AcceptAllInFile
            | C::RejectHunk
            | C::RejectAllInFile
            | C::ShowAgentActivity
            | C::UndoAgentChanges
            | C::CreateAgentInstructions
            | C::LintVault
            | C::AgentSettings
            | C::CaptureWebPage
            | C::ConnectAgent
            | C::CheckCitations
            | C::ThinkingTimeline
            | C::MarkReviewed
            | C::CheckSentence
            | C::CheckWholeNote
            | C::UndoCheck
            | C::NextUncheckedSentence
            | C::ShowSentenceOrigin
            | C::MarkSentenceFalse
            | C::ShowFalseClaims
            | C::ShowReadLog
            | C::ToggleAgentPanel
            | C::IngestIntoWiki
            | C::AiSetup
            | C::AiPack
            | C::ConnectExternalAgent
            | C::RecordVoiceNote
            | C::ShowAgenda
            | C::ShowCalendar
            | C::OpenWeeklyNote
            | C::OpenMonthlyNote
            | C::OpenYearlyNote
            | C::NextPeriod
            | C::PrevPeriod
            | C::StartReview
            | C::ReviewThisNote
            | C::AddCardIds
            | C::RenameTag
            | C::RenameProperty
            | C::ConvertTaskToNote
            | C::ConvertToView
            | C::ConvertNoteToTask
            | C::NewTask
            | C::StartStopTimer
            | C::StartPomodoro
            | C::StopTimer
            | C::TimeReport
            | C::ToggleVim
            | C::ChooseTheme
            | C::GitCommitNow
            | C::GitPull
            | C::GitPush
            | C::GitTrust
            | C::ToggleTwoPaneBrowser
            | C::OpenHomepage
            | C::NewCanvas
            | C::InsertSketch
            | C::InsertCitation
            | C::ImportBibliography
            | C::NewDrawing
            | C::EmbedNewDrawing
            | C::LockFolder
            | C::UnlockFolder
            | C::LockNow
            | C::ChangeFolderPassphrase
            | C::StopLockingFolder
            | C::AgentConnections
            | C::ShowRecoveryKey
            | C::Heading4
            | C::Heading5
            | C::Heading6
            | C::BulletList
            | C::NumberedList
            | C::InsertMarkdownLink
            | C::InsertCallout
            | C::InsertTable
            | C::InlineMath
            | C::MathBlock
            | C::CodeBlock
            | C::InsertFootnote
            | C::InsertRule
            | C::InsertAttachment
            | C::ToggleToolbar
            | C::FocusToolbar
            | C::CustomizeCommands
            | C::AddTypedLink | C::GoToParent | C::GoToNextSibling | C::GoToPrevSibling | C::ShowHierarchy
            | C::LintNote | C::LintFolder | C::OpenHome | C::PinToHome | C::UndoImport => return crate::features::run(self, cmd),
        }
        None
    }
}
