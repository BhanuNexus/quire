// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_app::agent::inbox::{InboxItem, StoredItem};
use quire_app::decor::{ActionId, WidgetId};
use quire_app::vault::NotePath;
use quire_app::workspace::NoticeLevel;
use quire_app::{Command, Workspace};

use crate::design::icon::Icon;
use crate::panels::PanelOut;
use crate::theme::Palette;

pub(crate) type ShowFn = fn(&mut egui::Ui, &mut Workspace, &mut FeatureUi, &Palette) -> PanelOut;

#[derive(Clone, Copy)]
pub(crate) struct TabDef {
    pub id: &'static str,
    pub icon: Icon,
    pub label: fn(&Workspace) -> String,
    pub available: fn(&Workspace) -> bool,
    pub show: ShowFn,
}

#[derive(Default)]
pub(crate) struct FeatureUi {
    pub inbox: crate::inbox_ui::InboxUi,
    pub activity: crate::activity_ui::ActivityUi,
    pub agents_settings: crate::agents_settings::AgentsSettingsUi,
    pub mcp: crate::mcp_ui::McpUi,
    pub timeline: crate::timeline_ui::TimelineUi,
    pub trust: crate::trust_ui::TrustSettingsUi,
    pub agent_panel: crate::agent_panel_ui::AgentPanelUi,
    pub ai_settings: crate::ai_settings_ui::AiSettingsUi,
    pub agenda: crate::agenda_ui::AgendaUi,
    pub calendar: crate::calendar_ui::CalendarUi,
    pub themes: crate::theme_ui::ThemeUi,
    pub git: crate::git_ui::GitUi,
    pub canvas: crate::canvas_ui::CanvasUi,
    pub commands: crate::commands_ui::CommandsUi,
    pub toolbar: crate::toolbar_ui::ToolbarUi,
    pub insights: crate::panels::InsightsRows,
    pub hierarchy: crate::links_ui::HierarchyUi,
    pub links_settings: crate::links_ui::LinksSettingsUi,
    pub switch: crate::lint_ui::SwitchUi,
    pub active_surface: Option<NotePath>,
}

pub(crate) const COUNT_MARK: &str = " · ";

pub(crate) const INSIGHTS: &str = "insights";

fn always(_ws: &Workspace) -> bool {
    true
}

macro_rules! label {
    ($text:literal) => {{
        fn label(_ws: &Workspace) -> String {
            $text.to_string()
        }
        label
    }};
}

fn insights_tab(ui: &mut egui::Ui, ws: &mut Workspace, st: &mut FeatureUi, pal: &Palette) -> PanelOut {
    if let Some(path) = st.active_surface.clone() {
        crate::panels::surface_insights(ui, ws, &path, pal);
        return PanelOut::default();
    }
    crate::panels::insights(ui, ws, pal, &mut st.insights)
}

pub(crate) const RIGHT_TABS: &[TabDef] = &[
    TabDef { id: INSIGHTS, icon: Icon::Insights, label: label!("Insights"), available: always, show: insights_tab },
    TabDef {
        id: "inbox",
        icon: Icon::Inbox,
        label: crate::inbox_ui::label,
        available: crate::inbox_ui::available,
        show: crate::inbox_ui::show,
    },
    TabDef {
        id: "activity",
        icon: Icon::Activity,
        label: label!("Activity"),
        available: crate::activity_ui::available,
        show: crate::activity_ui::show,
    },
    TabDef {
        id: "timeline",
        icon: Icon::History,
        label: label!("Timeline"),
        available: crate::timeline_ui::available,
        show: crate::timeline_ui::show,
    },
    TabDef {
        id: "agent",
        icon: Icon::Agent,
        label: label!("Agent"),
        available: crate::agent_panel_ui::available,
        show: crate::agent_panel_ui::show,
    },
    TabDef {
        id: "agenda",
        icon: Icon::Agenda,
        label: label!("Agenda"),
        available: crate::agenda_ui::available,
        show: crate::agenda_ui::show,
    },
    TabDef { id: "git", icon: Icon::Branch, label: crate::git_ui::label, available: crate::git_ui::available, show: crate::git_ui::show },
];

pub(crate) const SIDEBAR_TABS: &[TabDef] = &[
    TabDef {
        id: "agenda",
        icon: Icon::Agenda,
        label: label!("Agenda"),
        available: crate::agenda_ui::available,
        show: crate::agenda_ui::show,
    },
    TabDef {
        id: "calendar",
        icon: Icon::Calendar,
        label: label!("Calendar"),
        available: crate::calendar_ui::available,
        show: crate::calendar_ui::show,
    },
    TabDef {
        id: "hierarchy",
        icon: Icon::Hierarchy,
        label: label!("Hierarchy"),
        available: crate::links_ui::hierarchy_available,
        show: crate::links_ui::hierarchy,
    },
];

pub(crate) const SETTINGS_TABS: &[TabDef] = &[
    TabDef {
        id: "agents",
        icon: Icon::Agent,
        label: label!("Agents"),
        available: crate::agents_settings::available,
        show: crate::agents_settings::show,
    },
    TabDef { id: "mcp", icon: Icon::Plug, label: label!("Connections"), available: crate::mcp_ui::available, show: crate::mcp_ui::show },
    TabDef {
        id: "ai",
        icon: Icon::Spark,
        label: label!("AI"),
        available: crate::ai_settings_ui::available,
        show: crate::ai_settings_ui::show,
    },
    TabDef {
        id: "planning",
        icon: Icon::Calendar,
        label: label!("Planning"),
        available: crate::agenda_ui::available,
        show: crate::agenda_ui::settings_tab,
    },
    TabDef {
        id: "editing",
        icon: Icon::Scratch,
        label: label!("Editing"),
        available: crate::view::settings::available,
        show: crate::view::settings::show,
    },
    TabDef {
        id: "appearance",
        icon: Icon::Today,
        label: label!("Appearance"),
        available: crate::theme_ui::available,
        show: crate::theme_ui::show,
    },
    TabDef {
        id: "citations",
        icon: Icon::Quote,
        label: label!("Citations"),
        available: crate::cite_ui::settings_available,
        show: crate::cite_ui::settings_tab,
    },
    TabDef {
        id: "commands",
        icon: Icon::Terminal,
        label: label!("Commands"),
        available: crate::commands_ui::available,
        show: crate::commands_ui::show,
    },
    TabDef {
        id: "toolbar",
        icon: Icon::Toolbar,
        label: label!("Toolbar"),
        available: crate::commands_ui::available,
        show: crate::commands_ui::toolbar_tab,
    },
    TabDef {
        id: "linter",
        icon: Icon::Check,
        label: label!("Linter"),
        available: crate::lint_ui::available,
        show: crate::lint_ui::settings_tab,
    },
    TabDef {
        id: "home",
        icon: Icon::Home,
        label: label!("Home"),
        available: crate::home_ui::available,
        show: crate::home_ui::settings_tab,
    },
    TabDef {
        id: "links",
        icon: Icon::Link,
        label: label!("Links"),
        available: crate::links_ui::settings_available,
        show: crate::links_ui::settings_tab,
    },
];

#[derive(Clone, Copy)]
pub(crate) struct BannerDef {
    pub id: &'static str,
    pub available: fn(&Workspace) -> bool,
    pub show: ShowFn,
}

pub(crate) const EDITOR_BANNERS: &[BannerDef] = &[
    BannerDef { id: "review", available: crate::inbox_ui::review_ui::banner_available, show: crate::inbox_ui::review_ui::banner },
    BannerDef {
        id: "unchecked-sentences",
        available: crate::sentence_origin_ui::banner_available,
        show: crate::sentence_origin_ui::banner,
    },
    BannerDef { id: "read-log", available: Workspace::read_log_notice_is_due, show: crate::read_log_ui::notice },
    BannerDef { id: "citations", available: crate::trust_ui::banner_available, show: crate::trust_ui::banner },
    BannerDef { id: "ai-upgrade", available: crate::onboarding_ui::banner_available, show: crate::onboarding_ui::banner },
    BannerDef { id: "canvas-review", available: crate::canvas_ui::banner_available, show: crate::canvas_ui::banner },
    BannerDef { id: "drawing", available: crate::drawing_ui::banner_available, show: crate::drawing_ui::banner },
    BannerDef { id: "trail", available: crate::links_ui::trail_available, show: crate::links_ui::trail },
];

#[derive(Clone, Copy)]
pub(crate) struct HoverDef {
    pub tip: fn(&Workspace, &str, usize) -> Option<String>,
}

pub(crate) const EDITOR_HOVERS: &[HoverDef] = &[HoverDef { tip: quire_app::citations::hover_text }];

pub(crate) fn hover_tip(ws: &Workspace, line: &str, byte: usize) -> Option<String> {
    EDITOR_HOVERS.iter().find_map(|h| (h.tip)(ws, line, byte))
}

pub(crate) type InboxAct = Box<dyn FnOnce(&mut Workspace, &mut PanelOut)>;

#[derive(Clone, Copy)]
pub(crate) struct InboxKindDef {
    pub handles: fn(&InboxItem) -> bool,
    pub body: fn(&mut egui::Ui, &Workspace, &StoredItem, &Palette),
    pub actions: fn(&mut egui::Ui, &Workspace, &StoredItem, &Palette) -> Option<InboxAct>,
}

pub(crate) const INBOX_KINDS: &[InboxKindDef] =
    &[InboxKindDef { handles: crate::trust_ui::is_trust_item, body: crate::trust_ui::inbox_body, actions: crate::trust_ui::inbox_actions }];

pub(crate) fn offered<'a>(table: &'a [TabDef], ws: &Workspace) -> Vec<&'a TabDef> {
    table.iter().filter(|t| (t.available)(ws)).collect()
}

pub(crate) type MakeOverlay = fn(&mut Workspace) -> Box<dyn crate::overlays::OverlayView>;

pub(crate) enum UiTarget {
    Right(&'static str),
    Sidebar(&'static str),
    Settings(&'static str),
    Overlay(MakeOverlay),
    Surface(fn() -> Box<dyn crate::surfaces::Surface>),
}

pub(crate) const fn ui_target(cmd: Command) -> Option<UiTarget> {
    Some(match cmd {
        Command::OpenInbox | Command::LintVault => UiTarget::Right("inbox"),
        Command::ShowAgentActivity => UiTarget::Right("activity"),
        Command::UndoAgentChanges => UiTarget::Overlay(crate::activity_ui::RevertOverlay::make),
        Command::AgentSettings | Command::AgentConnections => UiTarget::Settings("agents"),
        Command::ShowSentenceOrigin => UiTarget::Overlay(crate::sentence_origin_ui::OriginDialog::make),
        Command::MarkSentenceFalse | Command::ShowFalseClaims => UiTarget::Overlay(crate::false_claims_ui::FalseClaimsDialog::make),
        Command::ShowReadLog => UiTarget::Overlay(crate::read_log_ui::ReadLogDialog::make),
        Command::EmptyTrash => UiTarget::Overlay(crate::trash_ui::EmptyTrashDialog::make),
        Command::ConnectAgent => UiTarget::Settings("mcp"),
        Command::CaptureWebPage => UiTarget::Overlay(crate::mcp_ui::CaptureDialog::make),
        Command::ThinkingTimeline => UiTarget::Right("timeline"),
        Command::ToggleAgentPanel => UiTarget::Right("agent"),
        Command::AiSetup => UiTarget::Overlay(crate::onboarding_ui::OnboardingOverlay::make),
        Command::AiPack => UiTarget::Overlay(crate::pack_ui::PackOverlay::make),
        Command::IngestIntoWiki => UiTarget::Overlay(crate::agent_panel_ui::ingest_ui::IngestDialog::make),
        Command::ConnectExternalAgent => UiTarget::Overlay(crate::agent_panel_ui::acp_ui::ConnectOverlay::make),
        Command::RecordVoiceNote => UiTarget::Overlay(crate::voice_ui::VoiceDialog::make),
        Command::ShowAgenda => UiTarget::Sidebar("agenda"),
        Command::ShowCalendar => UiTarget::Sidebar("calendar"),
        Command::RenameTag | Command::RenameProperty => UiTarget::Overlay(crate::meta_refactor_ui::RefactorOverlay::make),
        Command::StartReview | Command::ReviewThisNote => UiTarget::Overlay(crate::srs_ui::ReviewOverlay::make),
        Command::NewTask => UiTarget::Overlay(crate::task_ui::NewTaskDialog::make),
        Command::TimeReport => UiTarget::Overlay(crate::task_ui::TimeReportOverlay::make),
        Command::ChooseTheme => UiTarget::Settings("appearance"),
        Command::GitTrust => UiTarget::Overlay(crate::git_ui::TrustDialog::make),
        Command::InsertCitation => UiTarget::Overlay(crate::cite_ui::CitePicker::make),
        Command::ImportBibliography => UiTarget::Overlay(crate::cite_ui::ImportDialog::make),
        Command::LockFolder => UiTarget::Overlay(crate::lock_ui::LockDialog::make_lock),
        Command::UnlockFolder => UiTarget::Overlay(crate::lock_ui::LockDialog::make_unlock),
        Command::ChangeFolderPassphrase => UiTarget::Overlay(crate::lock_ui::LockDialog::make_change),
        Command::StopLockingFolder => UiTarget::Overlay(crate::lock_ui::LockDialog::make_stop),
        Command::ShowRecoveryKey => UiTarget::Overlay(crate::lock_ui::LockDialog::make_show_key),
        Command::CustomizeCommands => UiTarget::Settings("commands"),
        Command::AddTypedLink => UiTarget::Overlay(crate::links_ui::AddLinkDialog::make),
        Command::ShowHierarchy => UiTarget::Sidebar("hierarchy"),
        Command::LintFolder => UiTarget::Overlay(crate::lint_ui::LintFolderDialog::make),
        Command::OpenHome => UiTarget::Surface(crate::home_ui::HomeSurface::make),
        _ => return None,
    })
}

pub(crate) fn tab_offered(table: &[TabDef], id: &str, ws: &Workspace) -> bool {
    table.iter().any(|t| t.id == id && (t.available)(ws))
}

pub(crate) fn not_available(ws: &mut Workspace, cmd: Command) {
    ws.notify(NoticeLevel::Info, format!("{} isn't available yet", cmd.info().title.trim_end_matches('…')));
}

pub(crate) fn paint_widget(ui: &mut egui::Ui, ws: &Workspace, id: WidgetId, pal: &Palette) -> (f32, Option<ActionId>) {
    match id.owner {
        quire_app::Owner::Agent => crate::inbox_ui::review_ui::paint_widget(ui, ws, id, pal),
        quire_app::Owner::Trust => crate::trust_ui::paint_widget(ui, ws, id, pal),
        quire_app::Owner::Plan => crate::agenda_ui::paint_widget(ui, ws, id, pal),
        quire_app::Owner::Core => (0.0, None),
        _ => {
            let _ = (ui, ws, id, pal);
            (0.0, None)
        }
    }
}

pub(crate) fn has_surface(path: &NotePath) -> bool {
    !path.is_markdown() && open_surface(path).is_some()
}

pub(crate) fn open_surface(path: &NotePath) -> Option<Box<dyn crate::surfaces::Surface>> {
    let ext = path.as_str().rsplit_once('.').map_or_default(|(_, e)| e.to_ascii_lowercase());
    match ext.as_str() {
        "base" => Some(Box::new(crate::base_surface::BaseSurface::new(path))),
        "canvas" => Some(Box::new(crate::canvas_ui::CanvasSurface::new(path))),
        "pdf" => Some(Box::new(crate::pdf_ui::PdfSurface::new(path))),
        "svg" => Some(Box::new(crate::canvas_ui::SketchSurface::new(path))),
        "excalidraw" => Some(Box::new(crate::drawing_edit::DrawingEditor::new(path))),
        "qenc" => Some(Box::new(crate::lock_ui::LockedSurface::new(path))),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) fn layout_samples(ws: &mut Workspace) -> Vec<(&'static str, crate::overlays::Overlay)> {
    use crate::overlays::Overlay;
    use crate::trash_ui::EmptyTrashDialog;
    let empty_trash = |dialog: EmptyTrashDialog| Overlay::Feature(Box::new(dialog));
    let mut samples = vec![
        ("shortcuts (feature overlay)", Overlay::Feature(Box::new(crate::overlays::ShortcutsOverlay::default()))),
        ("undo agent changes", Overlay::Feature(crate::activity_ui::RevertOverlay::make(ws))),
        ("undo agent changes: plan", Overlay::Feature(Box::new(crate::activity_ui::RevertOverlay::sample()))),
        ("where a sentence comes from", Overlay::Feature(Box::new(crate::sentence_origin_ui::OriginDialog::sample()))),
        ("what agents have read", Overlay::Feature(Box::new(crate::read_log_ui::ReadLogDialog::sample(false)))),
        ("what agents have read: erase?", Overlay::Feature(Box::new(crate::read_log_ui::ReadLogDialog::sample(true)))),
        ("empty trash", empty_trash(EmptyTrashDialog::sample_of(&[("Scan.pdf", 2_310_000_000), ("Old plan.md", 4_000)], false))),
        ("empty trash: nothing there", empty_trash(EmptyTrashDialog::sample_of(&[], false))),
        ("empty trash: empty folders", empty_trash(EmptyTrashDialog::sample_of(&[], true))),
        (
            "empty trash: error",
            empty_trash(EmptyTrashDialog::sample(Err("io error on /home/sam/Notes/.trash: Permission denied (os error 13)".into()))),
        ),
        ("mcp: consent", crate::mcp_ui::layout_sample(0)),
        ("mcp: consent, error", crate::mcp_ui::layout_sample(1)),
        ("capture web page", crate::mcp_ui::layout_sample(2)),
        ("capture web page, error", crate::mcp_ui::layout_sample(3)),
        ("ask", Overlay::Feature(Box::new(crate::ask_ui::AskOverlay::sample(crate::ask_ui::samples::empty)))),
        ("ask: what do you expect", Overlay::Feature(Box::new(crate::ask_ui::AskOverlay::sample(crate::ask_ui::samples::expect)))),
        ("ask: evidence", Overlay::Feature(Box::new(crate::ask_ui::AskOverlay::sample(crate::ask_ui::samples::evidence)))),
        ("ask: answer", Overlay::Feature(Box::new(crate::ask_ui::AskOverlay::sample(crate::ask_ui::samples::answer)))),
        ("ask: not found", Overlay::Feature(Box::new(crate::ask_ui::AskOverlay::sample(crate::ask_ui::samples::not_found)))),
        ("set up AI: choose", Overlay::Feature(crate::onboarding_ui::OnboardingOverlay::make(ws))),
        ("set up AI: chosen", Overlay::Feature(Box::new(crate::onboarding_ui::OnboardingOverlay::sample(1)))),
        ("set up AI: on this computer", Overlay::Feature(Box::new(crate::onboarding_ui::OnboardingOverlay::sample(2)))),
        (
            "on-device AI: 16 GB",
            Overlay::Feature(Box::new(crate::pack_ui::PackOverlay::sample(Some(16), false, Some(41_000_000_000), false))),
        ),
        (
            "on-device AI: 8 GB, Lite, short of space",
            Overlay::Feature(Box::new(crate::pack_ui::PackOverlay::sample(Some(8), true, Some(2_100_000_000), false))),
        ),
        ("on-device AI: under 8 GB", Overlay::Feature(Box::new(crate::pack_ui::PackOverlay::sample(Some(4), false, None, false)))),
        ("on-device AI: not in this build", Overlay::Feature(Box::new(crate::pack_ui::PackOverlay::sample(None, false, None, true)))),
        ("external agent: warning", Overlay::Feature(Box::new(crate::agent_panel_ui::acp_ui::ConnectOverlay::sample(false)))),
        ("external agent: acknowledged", Overlay::Feature(Box::new(crate::agent_panel_ui::acp_ui::ConnectOverlay::sample(true)))),
        ("external agent: run a command?", Overlay::Feature(Box::new(crate::agent_panel_ui::acp_ui::PermissionOverlay::sample("execute")))),
        ("external agent: read files?", Overlay::Feature(Box::new(crate::agent_panel_ui::acp_ui::PermissionOverlay::sample("read")))),
        ("ingest: choose", Overlay::Feature(Box::new(crate::agent_panel_ui::ingest_ui::IngestDialog::sample(0)))),
        ("ingest: running", Overlay::Feature(Box::new(crate::agent_panel_ui::ingest_ui::IngestDialog::sample(1)))),
        ("ingest: done", Overlay::Feature(Box::new(crate::agent_panel_ui::ingest_ui::IngestDialog::sample(2)))),
        ("voice: ready", Overlay::Feature(Box::new(crate::voice_ui::VoiceDialog::sample(0)))),
        ("voice: recording", Overlay::Feature(Box::new(crate::voice_ui::VoiceDialog::sample(1)))),
        ("voice: transcribing", Overlay::Feature(Box::new(crate::voice_ui::VoiceDialog::sample(2)))),
        ("voice: failed", Overlay::Feature(Box::new(crate::voice_ui::VoiceDialog::sample(3)))),
        ("rename tag", Overlay::Feature(Box::new(crate::meta_refactor_ui::RefactorOverlay::sample(false, false)))),
        ("rename tag: preview", Overlay::Feature(Box::new(crate::meta_refactor_ui::RefactorOverlay::sample(false, true)))),
        ("change a property value: preview", Overlay::Feature(Box::new(crate::meta_refactor_ui::RefactorOverlay::sample(true, true)))),
        ("review: question", Overlay::Feature(Box::new(crate::srs_ui::ReviewOverlay::sample(false, false)))),
        ("review: answer", Overlay::Feature(Box::new(crate::srs_ui::ReviewOverlay::sample(true, false)))),
        ("review: done", Overlay::Feature(Box::new(crate::srs_ui::ReviewOverlay::sample(false, true)))),
        ("new note from template: questions", Overlay::Feature(Box::new(crate::template_prompt_ui::TemplateDialog::sample()))),
        ("new task", Overlay::Feature(Box::new(crate::task_ui::NewTaskDialog::sample(false)))),
        ("new task: error", Overlay::Feature(Box::new(crate::task_ui::NewTaskDialog::sample(true)))),
        ("time this week", Overlay::Feature(crate::task_ui::TimeReportOverlay::make(ws))),
        ("trust a git repository", Overlay::Feature(Box::new(crate::git_ui::TrustDialog::sample(false, false, false)))),
        ("trust a git repository: automatic settings", Overlay::Feature(Box::new(crate::git_ui::TrustDialog::sample(true, false, false)))),
        ("trust a git repository: error", Overlay::Feature(Box::new(crate::git_ui::TrustDialog::sample(true, true, false)))),
        ("trust a git repository: git folder elsewhere", Overlay::Feature(Box::new(crate::git_ui::TrustDialog::sample(true, false, true)))),
        ("diagram, full screen", Overlay::Feature(Box::new(crate::diagram_ui::DiagramOverlay::new("graph TD; A-->B".into())))),
        ("insert citation: no library", Overlay::Feature(Box::new(crate::cite_ui::CitePicker::sample(false)))),
        ("insert citation", Overlay::Feature(Box::new(crate::cite_ui::CitePicker::sample(true)))),
        ("import bibliography", Overlay::Feature(Box::new(crate::cite_ui::ImportDialog::sample(false)))),
        ("import bibliography: dry run", Overlay::Feature(Box::new(crate::cite_ui::ImportDialog::sample(true)))),
        ("lock a folder", Overlay::Feature(Box::new(crate::lock_ui::LockDialog::sample(0)))),
        ("unlock a folder: wrong passphrase", Overlay::Feature(Box::new(crate::lock_ui::LockDialog::sample(1)))),
        ("change a folder's passphrase", Overlay::Feature(Box::new(crate::lock_ui::LockDialog::sample(2)))),
        ("stop locking a folder", Overlay::Feature(Box::new(crate::lock_ui::LockDialog::sample(3)))),
        ("locked folder: recovery key", Overlay::Feature(Box::new(crate::lock_ui::LockDialog::sample(4)))),
        ("show a locked folder's recovery key", Overlay::Feature(Box::new(crate::lock_ui::LockDialog::sample(5)))),
        ("unlock with the recovery key", Overlay::Feature(Box::new(crate::lock_ui::LockDialog::sample(6)))),
        (
            "quit with unsaved locked notes",
            Overlay::Feature(Box::new(crate::lock_ui::QuitDialog::new(vec!["2026-11-08".into(), "Letter to Sam".into()], Vec::new()))),
        ),
        (
            "quit with canvases that can't be saved",
            Overlay::Feature(Box::new(crate::lock_ui::QuitDialog::new(
                Vec::new(),
                vec!["Project board.canvas".into(), "Sketch 2026-11-08.svg".into()],
            ))),
        ),
        (
            "quit with locked notes and canvases",
            Overlay::Feature(Box::new(crate::lock_ui::QuitDialog::new(vec!["Letter to Sam".into()], vec!["Project board.canvas".into()]))),
        ),
        ("add typed link: type", Overlay::Feature(Box::new(crate::links_ui::AddLinkDialog::sample(0)))),
        ("add typed link: note", Overlay::Feature(Box::new(crate::links_ui::AddLinkDialog::sample(1)))),
        ("tidy a folder: choose", Overlay::Feature(Box::new(crate::lint_ui::LintFolderDialog::sample(0)))),
        ("tidy a folder: review", Overlay::Feature(Box::new(crate::lint_ui::LintFolderDialog::sample(1)))),
        ("tidy a folder: done", Overlay::Feature(Box::new(crate::lint_ui::LintFolderDialog::sample(2)))),
    ];
    let false_claims = crate::false_claims_ui::FalseClaimsDialog::samples();
    samples.extend(false_claims.into_iter().map(|(name, dialog)| (name, Overlay::Feature(Box::new(dialog)))));
    samples
}
