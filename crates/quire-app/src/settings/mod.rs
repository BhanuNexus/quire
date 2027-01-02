// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

mod agent_panel;
mod ai_local;
mod appearance;
pub mod commands;
mod editing;
mod jobs;
mod mcp_http;
mod onboarding;
mod security;
mod tasks;
pub mod toolbar;
mod trust;
mod voice;

use std::path::{Path, PathBuf};

pub use agent_panel::AgentPanelSettings;
pub use ai_local::{AiLocalSettings, EXPERIMENTAL_ENV, PackPick};
pub use appearance::AppearanceSettings;
pub use commands::{CommandSettings, Macro};
pub use editing::EditingSettings;
pub use jobs::JobSettings;
pub use mcp_http::McpHttpSettings;
pub use onboarding::OnboardingSettings;
pub use security::SecuritySettings;
use serde::{Deserialize, Serialize};
pub use tasks::TaskSettings;
pub use toolbar::{ToolbarItem, ToolbarSettings};
pub use trust::TrustSettings;
pub use voice::VoiceSettings;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: Theme,
    pub font_size: f32,
    pub line_width: u32,
    pub indent_unit: String,
    pub autosave_ms: u64,
    pub large_file_kb: usize,
    pub show_preview: bool,
    pub show_sidebar: bool,
    pub show_insights: bool,
    pub dates_as_links: bool,
    pub inline_calculator: bool,
    pub last_vault: Option<PathBuf>,
    #[serde(alias = "assistant")]
    pub ai_provider: String,
    pub ai_base_url: String,
    #[serde(alias = "assistant_model")]
    pub ai_model: String,
    pub embeddings: String,
    pub embed_model: String,
    pub embed_base_url: String,
    pub editor: String,
    pub inline_images: bool,
    pub live_preview: bool,
    pub tour_done: bool,
    pub check_updates: bool,
    pub last_update_check: i64,
    pub skip_update_version: String,
    pub capture_shortcut: bool,
    pub spell_check: bool,
    pub spell_language: String,
    pub onboarding: OnboardingSettings,
    pub ai_local: AiLocalSettings,
    pub agent_panel: AgentPanelSettings,
    pub trust: TrustSettings,
    pub mcp_http: McpHttpSettings,
    pub editing: EditingSettings,
    pub tasks: TaskSettings,
    pub appearance: AppearanceSettings,
    pub jobs: JobSettings,
    pub voice: VoiceSettings,
    pub security: SecuritySettings,
    pub commands: CommandSettings,
    pub toolbar: ToolbarSettings,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            font_size: 16.0,
            line_width: 84,
            indent_unit: "\t".into(),
            autosave_ms: 800,
            large_file_kb: 512,
            show_preview: false,
            show_sidebar: true,
            show_insights: true,
            dates_as_links: true,
            inline_calculator: true,
            last_vault: None,
            ai_provider: "local".into(),
            ai_base_url: String::new(),
            ai_model: String::new(),
            embeddings: "lsa".into(),
            embed_model: "nomic-embed-text".into(),
            embed_base_url: String::new(),
            editor: "fast".into(),
            inline_images: true,
            live_preview: true,
            tour_done: false,
            check_updates: false,
            last_update_check: 0,
            skip_update_version: String::new(),
            capture_shortcut: true,
            spell_check: true,
            spell_language: "en_US".into(),
            onboarding: OnboardingSettings::default(),
            ai_local: AiLocalSettings::default(),
            agent_panel: AgentPanelSettings::default(),
            trust: TrustSettings::default(),
            mcp_http: McpHttpSettings::default(),
            editing: EditingSettings::default(),
            tasks: TaskSettings::default(),
            appearance: AppearanceSettings::default(),
            jobs: JobSettings::default(),
            voice: VoiceSettings::default(),
            security: SecuritySettings::default(),
            commands: CommandSettings::default(),
            toolbar: ToolbarSettings::default(),
            other: toml::Table::new(),
        }
    }
}

pub fn config_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("dev", "Quire", "Quire").map(|d| d.config_dir().to_path_buf())
}

const WRITTEN_BY_KEY: &str = "written_by";
const SETTINGS_GENERATION: &str = "0.9";
const SIDECAR_FILE: &str = "settings.v09.toml";

const KEYS_08: &[&str] = &[
    "theme",
    "font_size",
    "line_width",
    "indent_unit",
    "autosave_ms",
    "large_file_kb",
    "show_preview",
    "show_sidebar",
    "show_insights",
    "dates_as_links",
    "inline_calculator",
    "last_vault",
    "ai_provider",
    "assistant",
    "ai_base_url",
    "ai_model",
    "assistant_model",
    "embeddings",
    "embed_model",
    "embed_base_url",
    "editor",
    "inline_images",
    "live_preview",
    "tour_done",
    "check_updates",
    "last_update_check",
    "skip_update_version",
    "capture_shortcut",
    "spell_check",
    "spell_language",
];

#[cfg(not(test))]
pub(crate) fn state_dir() -> Option<PathBuf> {
    config_dir()
}

#[cfg(test)]
thread_local! {
    static TEST_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn state_dir() -> Option<PathBuf> {
    TEST_DIR.with_borrow(Clone::clone)
}

#[cfg(test)]
pub(crate) fn use_test_dir(dir: &Path) {
    TEST_DIR.set(Some(dir.to_path_buf()));
}

pub fn sidecar_path(path: &Path) -> PathBuf {
    path.with_file_name(SIDECAR_FILE)
}

fn older_than_09(written_by: Option<&toml::Value>) -> bool {
    let Some(v) = written_by.and_then(toml::Value::as_str) else { return true };
    let mut parts = v.split('.').map(|p| p.trim().parse::<u64>().unwrap_or(0));
    let (major, minor) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    (major, minor) < (0, 9)
}

impl Settings {
    pub fn path() -> Option<PathBuf> {
        state_dir().map(|d| d.join("settings.toml"))
    }

    pub fn load_from(path: &Path) -> Self {
        Self::load_from_reporting(path).0
    }

    pub fn load_from_reporting(path: &Path) -> (Self, Option<String>) {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Self::default(), None),
            Err(e) => return (Self::default(), Some(Self::unreadable(path, &e))),
        };
        let parsed = toml::from_str::<toml::Table>(&text).and_then(|mut t| {
            if older_than_09(t.get(WRITTEN_BY_KEY))
                && let Ok(side) = std::fs::read_to_string(sidecar_path(path))
                && let Ok(side) = toml::from_str::<toml::Table>(&side)
            {
                for (k, v) in side {
                    if !KEYS_08.contains(&k.as_str()) && k != WRITTEN_BY_KEY && !t.contains_key(&k) {
                        t.insert(k, v);
                    }
                }
            }
            t.remove(WRITTEN_BY_KEY);
            toml::Value::Table(t).try_into::<Self>()
        });
        match parsed {
            Ok(s) => (s, None),
            Err(e) => (Self::default(), Some(Self::unreadable(path, &e))),
        }
    }

    fn unreadable(path: &Path, e: &dyn std::fmt::Display) -> String {
        let copy = crate::atomic::keep_unreadable(path)
            .map_or_else(|| "no copy of it could be made".to_string(), |k| format!("a copy of it is at {}", k.display()));
        format!("Couldn't read the settings file {} ({e}). Quire is using the default settings; {copy}.", path.display())
    }

    pub fn load() -> Self {
        Self::load_reporting().0
    }

    pub fn load_reporting() -> (Self, Option<String>) {
        Self::path().map_or_default(|p| Self::load_from_reporting(&p))
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        let body = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        let mut newer: toml::Table = toml::Table::try_from(self).map_err(std::io::Error::other)?;
        newer.retain(|k, _| !KEYS_08.contains(&k));
        newer.remove(WRITTEN_BY_KEY);
        let side = format!(
            "# Settings Quire 0.8 doesn't know, kept here in case it saves settings.toml.\n{}",
            toml::to_string_pretty(&newer).map_err(std::io::Error::other)?
        );
        crate::atomic::write(&sidecar_path(path), side.as_bytes(), false)?;
        crate::atomic::write(path, format!("written_by = \"{SETTINGS_GENERATION}\"\n{body}").as_bytes(), false)
    }

    pub fn save(&self) -> std::io::Result<()> {
        match Self::path() {
            Some(p) => self.save_to(&p),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod compat;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_from_another_version_or_edition_survive_a_save() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.toml");
        std::fs::write(&p, "font_size = 18.0\nfuture_option = true\n\n[future_section]\nlevel = 3\n").unwrap();
        let mut s = Settings::load_from(&p);
        assert_eq!(s.font_size, 18.0);
        s.font_size = 19.0;
        s.save_to(&p).unwrap();
        let back = std::fs::read_to_string(&p).unwrap();
        assert!(back.contains("future_option = true") && back.contains("[future_section]") && back.contains("level = 3"), "{back}");
        assert_eq!(Settings::load_from(&p).font_size, 19.0);
    }

    #[test]
    fn commands_and_toolbar_keep_what_this_version_does_not_know() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.toml");
        std::fs::write(
            &p,
            "[commands]\npinned = [\"Bold\", \"FutureCommand\"]\nfuture = 1\n[commands.keys]\nBold = [\"Ctrl+Alt+B\"]\nFutureCommand = [\"F7\"]\n\
             [[commands.macros]]\nname = \"Tidy\"\nsteps = [\"FormatTable\", \"Save\"]\ncolor = \"red\"\n\
             [toolbar]\nshow = true\n[[toolbar.items]]\ncommand = \"Bold\"\nicon = \"B\"\nshape = \"round\"\n",
        )
        .unwrap();
        let s = Settings::load_from(&p);
        assert!(s.toolbar.show && !s.toolbar.floating);
        assert_eq!(s.toolbar.items().len(), 1);
        assert_eq!(s.commands.macros[0].steps, ["FormatTable", "Save"]);
        s.save_to(&p).unwrap();
        let back = Settings::load_from(&p);
        assert_eq!(back, s);
        let text = std::fs::read_to_string(&p).unwrap();
        for kept in ["FutureCommand", "future = 1", "color = \"red\"", "shape = \"round\""] {
            assert!(text.contains(kept), "{kept} in {text}");
        }
        assert!(Settings::default().toolbar.items().len() > 10);
        assert_eq!(Settings::default().toolbar.floating_items().len(), toolbar::FLOATING_ITEMS.len());
    }

    #[test]
    fn the_floating_toolbar_has_its_own_buttons() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.toml");
        std::fs::write(&p, "[toolbar]\nfloating = true\n[[toolbar.floating_items]]\ncommand = \"Bold\"\n[[toolbar.floating_items]]\ncommand = \"macro:Tidy\"\nicon = \"T\"\n").unwrap();
        let mut s = Settings::load_from(&p);
        assert_eq!(s.toolbar.floating_items().iter().map(|i| i.command.as_str()).collect::<Vec<_>>(), ["Bold", "macro:Tidy"]);
        assert!(s.toolbar.items.is_none(), "the main bar keeps its defaults");
        *s.toolbar.stored_mut(toolbar::Bar::Floating) = Some(Vec::new());
        s.save_to(&p).unwrap();
        let back = Settings::load_from(&p);
        assert!(back.toolbar.floating_items().is_empty(), "present and empty: no buttons");
        assert!(std::fs::read_to_string(&p).unwrap().contains("floating_items = []"));
    }

    #[test]
    fn an_unreadable_settings_file_is_kept_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.toml");
        std::fs::write(&p, "font_size = \"not a number\"\n").unwrap();
        let (s, problem) = Settings::load_from_reporting(&p);
        assert_eq!(s.font_size, Settings::default().font_size);
        let problem = problem.expect("the problem is reported");
        assert!(problem.contains("default settings") && problem.contains("settings.toml.unreadable"), "{problem}");
        assert_eq!(Settings::load_from_reporting(&dir.path().join("missing.toml")).1, None);
        s.save_to(&p).unwrap();
        let kept = std::fs::read_to_string(dir.path().join("settings.toml.unreadable")).unwrap();
        assert!(kept.contains("not a number"));
        std::fs::write(&p, b"font_size = 18.0 # \xff\n").unwrap();
        assert!(Settings::load_from_reporting(&p).1.is_some_and(|m| m.contains("settings.toml.unreadable")));
        assert!(std::fs::read(dir.path().join("settings.toml.unreadable")).unwrap().starts_with(b"font_size = 18.0"));
    }

    #[test]
    fn round_trips_and_tolerates_missing_keys() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.toml");
        let mut s = Settings { font_size: 18.0, ..Default::default() };
        s.last_vault = Some("/notes".into());
        s.save_to(&p).unwrap();
        assert_eq!(Settings::load_from(&p), s);
        std::fs::write(&p, "font_size = 20.0\n").unwrap();
        let partial = Settings::load_from(&p);
        assert_eq!(partial.font_size, 20.0);
        assert_eq!(partial.autosave_ms, 800);
        std::fs::write(&p, "assistant = \"anthropic\"\nassistant_model = \"claude-x\"\n").unwrap();
        let old = Settings::load_from(&p);
        assert_eq!((old.ai_provider.as_str(), old.ai_model.as_str()), ("anthropic", "claude-x"));
    }
}
