// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

mod browse;
mod embed;
mod tabs;
mod vim_doc;

use std::time::{Duration, Instant};

use quire_text::vim::VimState;
use quire_vault::{VaultEvent, VaultPrefs};

pub use browse::{
    FolderLink, SortMode, display_name, folder_link, folder_note, move_note_in_order, near_spelling_detail, note_times, set_sort_mode,
    sort_mode, sorted,
};
pub use embed::{EMBED_DOC_BIT, embed_doc, embed_doc_mut, embed_doc_ref, save_embedded, unsaved_after_retry};
pub use tabs::{pin, remember_position, restore_position};
pub use vim_doc::{VimHost, collapse_insert, vim_ex, vim_undo};

use crate::Command;
use crate::decor::{Decoration, DecorationEvent, StatusItem};
use crate::document::{DocId, Document};
use crate::session::Positions;
use crate::workspace::{NoticeLevel, UiRequest, Workspace};

const PREFS_CHECK_EVERY: Duration = Duration::from_secs(5);
const VIM_MESSAGE_SHOWN_FOR: Duration = Duration::from_secs(6);

#[derive(Default)]
pub struct NavState {
    pub vim: VimState,
    vim_doc: Option<DocId>,
    vim_marks: std::collections::HashMap<DocId, quire_text::vim::Marks>,
    pub vim_message: Option<(String, Instant)>,
    pub preview: Option<DocId>,
    preview_rev: u64,
    known: Vec<DocId>,
    started: bool,
    pub open_pinned: bool,
    positions: Positions,
    positions_dirty: bool,
    last_stash: Option<Instant>,
    pub(crate) order: std::collections::BTreeMap<String, Vec<String>>,
    pub(crate) sort: std::collections::BTreeMap<String, String>,
    sort_generation: u64,
    prefs_checked: Option<(Instant, Option<std::time::SystemTime>)>,
    pub reveal_folder: Option<String>,
    pub(crate) hidden: Vec<Document>,
    pub(crate) hidden_seen: Vec<(DocId, Instant)>,
    next_hidden: u64,
    pub(crate) times: browse::TimesCache,
    pub run_macro: Option<String>,
}

impl NavState {
    pub const fn sort_generation(&self) -> u64 {
        self.sort_generation
    }
}

pub(crate) fn tick(ws: &mut Workspace, now: Instant) -> bool {
    let mut changed = crate::themes::tick(ws);
    if ws.vault().is_some() && !ws.features.nav.started {
        changed |= start(ws);
    }
    changed |= check_prefs(ws, now);
    tabs::track_vim_doc(ws);
    changed |= tabs::track_tabs(ws);
    tabs::track_positions(ws, now);
    changed |= embed::tick(ws, now);
    changed |= crate::git::tick(ws, now);
    if ws.features.nav.vim_message.as_ref().is_some_and(|(_, at)| now.duration_since(*at) > VIM_MESSAGE_SHOWN_FOR) {
        ws.features.nav.vim_message = None;
        changed = true;
    }
    changed
}

fn start(ws: &mut Workspace) -> bool {
    let st = &mut ws.features.nav;
    st.started = true;
    st.known = ws.docs.iter().map(|d| d.id).collect();
    tabs::load_positions(ws);
    read_prefs(ws);
    crate::git::start(ws);
    if ws.docs.iter().all(|d| d.path.is_none()) && !ws.settings.editing.homepage.trim().is_empty() {
        open_homepage(ws, false);
        ws.features.nav.known = ws.docs.iter().map(|d| d.id).collect();
        return true;
    }
    false
}

pub(crate) fn next_deadline(ws: &Workspace) -> Option<Instant> {
    let st = &ws.features.nav;
    [
        st.vim_message.as_ref().map(|(_, at)| *at + VIM_MESSAGE_SHOWN_FOR),
        embed::next_deadline(ws),
        crate::git::next_deadline(ws),
        st.positions_dirty.then(|| st.last_stash.map_or_else(Instant::now, |t| t + tabs::POSITIONS_STASHED_EVERY)),
    ]
    .into_iter()
    .flatten()
    .min()
}

pub(crate) const fn available(ws: &Workspace, cmd: Command) -> bool {
    match cmd {
        Command::GitCommitNow | Command::GitPull | Command::GitPush => ws.features.git.repo,
        Command::GitTrust => crate::git::untrusted(ws),
        _ => true,
    }
}

pub(crate) fn run(ws: &mut Workspace, cmd: Command) -> Option<UiRequest> {
    match cmd {
        Command::ToggleVim => {
            ws.settings.editing.vim = !ws.settings.editing.vim;
            ws.features.nav.vim.reset();
            ws.save_settings();
            let msg = if ws.settings.editing.vim { "Vim keys on (Esc for Normal mode, i to type)" } else { "Vim keys off" };
            ws.notify(NoticeLevel::Info, msg);
        }
        Command::ToggleTwoPaneBrowser => {
            ws.settings.editing.two_pane = !ws.settings.editing.two_pane;
            ws.settings.show_sidebar = true;
            ws.focus_mode = false;
            ws.save_settings();
        }
        Command::OpenHomepage => open_homepage(ws, true),
        Command::ChooseTheme | Command::CustomizeCommands | Command::InsertAttachment | Command::FocusToolbar | Command::GitTrust => {
            return Some(UiRequest::Feature(cmd));
        }
        Command::GitCommitNow => crate::git::commit_now(ws),
        Command::GitPull => crate::git::pull(ws),
        Command::GitPush => crate::git::push(ws),
        Command::ToggleToolbar => {
            ws.settings.toolbar.show = !ws.settings.toolbar.show;
            ws.save_settings();
        }
        _ => ws.notify(NoticeLevel::Info, format!("{} isn't available yet", cmd.info().title.trim_end_matches('…'))),
    }
    None
}

fn open_homepage(ws: &mut Workspace, asked: bool) {
    let home = ws.settings.editing.homepage.trim().to_string();
    if home.is_empty() {
        if asked {
            ws.notify(NoticeLevel::Info, "Choose a homepage note in Settings → Editing");
        }
        return;
    }
    let target = home.trim_end_matches(".md");
    let found = ws.index().read().resolve(target, None);
    match found {
        Some(p) => {
            ws.features.nav.open_pinned = true;
            ws.open_note(&p);
        }
        None => ws.notify(NoticeLevel::Warn, format!("The homepage note “{home}” wasn't found")),
    }
}

pub(crate) fn decorations(ws: &Workspace, doc: &Document, out: &mut Vec<Decoration>) {
    let _ = (ws, doc, out);
}

pub(crate) fn decoration_event(ws: &mut Workspace, ev: &DecorationEvent) {
    let _ = (ws, ev);
}

pub(crate) fn vault_event(ws: &mut Workspace, ev: &VaultEvent) {
    embed::vault_event(ws, ev);
    crate::git::vault_event(ws, ev);
}

pub(crate) fn save_hidden_docs(ws: &mut Workspace) {
    embed::save_all_hidden(ws);
}

pub(crate) fn vault_opened(ws: &mut Workspace) {
    let vim = std::mem::take(&mut ws.features.nav.vim);
    ws.features.nav = NavState { vim, ..NavState::default() };
    ws.features.nav.vim.reset();
    ws.features.git = crate::git::GitState::default();
    ws.features.themes.tag_colors.clear();
    ws.features.themes.folder_icons.clear();
}

pub(crate) fn status(ws: &Workspace, out: &mut Vec<StatusItem>) {
    use crate::commands::Owner;
    if ws.settings.editing.vim && ws.active_doc().is_some() {
        let st = &ws.features.nav;
        let text = match &st.vim_message {
            Some((m, _)) if st.vim.cmdline().is_none() => m.clone(),
            _ => st.vim.status(),
        };
        let text = if text.is_empty() { "NORMAL".to_string() } else { text };
        let warn = st.vim_message.is_some() && st.vim.cmdline().is_none();
        out.push(StatusItem {
            owner: Owner::Editor,
            text,
            tooltip: "Vim keys are on. Click to turn them off.".into(),
            command: Some(Command::ToggleVim),
            warn,
        });
    }
    crate::git::status(ws, out);
}

fn check_prefs(ws: &mut Workspace, now: Instant) -> bool {
    if !ws.features.nav.started || ws.features.nav.prefs_checked.is_some_and(|(at, _)| now.duration_since(at) < PREFS_CHECK_EVERY) {
        return false;
    }
    let mtime = ws.vault().and_then(|v| v.storage().modified(&quire_vault::NotePath::new(quire_vault::prefs::VAULT_PREFS_PATH)).ok());
    let before = ws.features.nav.prefs_checked.and_then(|(_, m)| m);
    ws.features.nav.prefs_checked = Some((now, mtime));
    if mtime != before {
        read_prefs(ws);
        return true;
    }
    false
}

fn read_prefs(ws: &mut Workspace) {
    let Some(vault) = ws.vault().cloned() else { return };
    let prefs = VaultPrefs::load(&vault);
    browse::read_prefs(ws, &prefs);
    crate::themes::read_prefs(ws, &prefs);
    crate::git::read_prefs(ws, &prefs);
    crate::links_state::read_prefs(ws, &prefs);
    let mtime = vault.storage().modified(&quire_vault::NotePath::new(quire_vault::prefs::VAULT_PREFS_PATH)).ok();
    ws.features.nav.prefs_checked = Some((Instant::now(), mtime));
}

pub fn edit_prefs(ws: &mut Workspace, f: impl FnOnce(&mut VaultPrefs) -> Result<(), quire_vault::PrefsError>) -> Result<(), String> {
    let Some(vault) = ws.vault().cloned() else { return Err("Open a vault first".into()) };
    let mut prefs = VaultPrefs::load(&vault);
    f(&mut prefs).map_err(|e| e.to_string())?;
    prefs.save(&vault).map_err(|e| e.to_string())?;
    read_prefs(ws);
    Ok(())
}

pub fn vim_say(ws: &mut Workspace, msg: impl Into<String>) {
    ws.features.nav.vim_message = Some((msg.into(), Instant::now()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;
    use crate::vault::Vault;

    pub(super) fn ws_with(files: &[(&str, &str)]) -> Workspace {
        let mut ws = Workspace::new(Settings::default());
        ws.attach_vault(Vault::in_memory(files));
        ws.index().flush();
        ws
    }

    #[test]
    fn a_setting_that_cant_be_saved_is_told() {
        let dir = tempfile::tempdir().unwrap();
        crate::settings::use_test_dir(dir.path());
        let mut ws = ws_with(&[("A.md", "# A\n")]);
        let told = |ws: &Workspace| ws.notices.iter().filter(|n| n.text.contains("Couldn't save your settings")).count();
        ws.run(Command::ToggleToolbar);
        assert_eq!(told(&ws), 0);
        let file = dir.path().join("settings.toml");
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir_all(&file).unwrap();
        ws.run(Command::ToggleToolbar);
        assert_eq!(told(&ws), 1);
    }

    #[test]
    fn editor_commands_are_offered_and_do_something() {
        let mut ws = ws_with(&[("A.md", "# A\n")]);
        for c in [Command::ToggleVim, Command::ChooseTheme, Command::ToggleTwoPaneBrowser, Command::OpenHomepage] {
            assert!(ws.command_available(c), "{c:?}");
        }
        assert!(!ws.command_available(Command::GitCommitNow), "not a git repository");
        ws.run(Command::ToggleVim);
        assert!(ws.settings.editing.vim);
        ws.open_note(&"A.md".into());
        assert_eq!(ws.status_items().first().map(|s| s.text.as_str()), Some("NORMAL"));
        ws.run(Command::ToggleVim);
        assert!(!ws.settings.editing.vim && ws.status_items().is_empty());
        assert_eq!(ws.run(Command::ChooseTheme), Some(UiRequest::Feature(Command::ChooseTheme)));
        let n = ws.notices.len();
        ws.run(Command::OpenHomepage);
        assert!(ws.notices.len() > n, "says where to set one");
    }

    fn ws_with_a_homepage() -> Workspace {
        let mut settings = Settings::default();
        settings.editing.homepage = "Home".into();
        let mut ws = Workspace::new(settings);
        ws.attach_vault(Vault::in_memory(&[("Home.md", "# Home\n"), ("B.md", "b")]));
        ws.index().flush();
        ws
    }

    #[test]
    fn the_homepage_opens_when_nothing_was_restored() {
        let mut ws = ws_with_a_homepage();
        ws.tick(Instant::now());
        assert_eq!(ws.active_doc().and_then(|d| d.path.as_ref()).map(|p| p.as_str().to_string()), Some("Home.md".into()));
    }

    #[test]
    fn the_homepage_stays_closed_when_a_session_was_restored() {
        let mut ws = ws_with_a_homepage();
        ws.open_note(&"B.md".into());
        ws.tick(Instant::now());
        assert_eq!(ws.docs().len(), 1);
    }
}
