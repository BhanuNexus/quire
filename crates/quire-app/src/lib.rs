#![warn(clippy::let_underscore_must_use, clippy::map_err_ignore)]
// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Application layer. Frontends render [`Workspace`] state and send it
//! [`Command`]s; nothing here knows which UI toolkit is in use.

#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly"))]

pub mod agent_state;
pub mod ai;
pub mod app_links;
pub mod ask_state;
pub mod assistant_state;
pub mod atomic;
pub mod attach;
pub mod bases;
pub mod bookmarks;
pub mod canvas_state;
pub mod capture;
pub mod citations;
pub mod clipper;
pub mod commands;
pub mod connections;
pub mod copy_html;
pub mod datefmt;
pub mod decor;
pub mod device;
pub mod document;
pub mod drawings;
mod dropped;
#[cfg(feature = "typeset")]
pub mod export_pdf;
pub mod features;
pub mod find;
// 0.11 editor: formatting commands on every cursor, and the shortcuts in effect.
mod find_state;
pub mod format_cmds;
pub mod geo;
pub mod git;
pub mod git_trust;
pub mod graph;
pub mod handoff;
pub mod history_ops;
// 0.12 switching tools: imports with a record, and the Markdown linter's app side.
pub mod import_run;
pub mod jobs;
pub mod keymap;
// 0.12: typed links and hierarchy.
pub mod known_vaults;
pub mod link_preview;
pub mod links_state;
pub mod links_web;
mod manifest_verify;
pub mod mcp_state;
pub mod meta_refactor;
pub mod nav;
pub mod onboarding;
pub mod origins;
pub mod outside_links;
pub mod pdf_state;
pub mod periodic;
pub mod projects;
pub mod properties;
pub mod publish;
pub mod read_log;
pub mod remind_bg;
pub mod reminders;
pub mod sanitize;
pub mod secrets;
pub mod secure_state;
pub mod sentence_checks;
pub mod session;
pub mod settings;
pub mod single_file;
pub mod srs_state;
pub mod suggest;
pub mod switch_state;
pub mod sync;
pub mod task_timer;
pub mod tasks_state;
pub mod templates_ui_state;
pub mod themes;
pub mod trust_jobs;
pub mod updates;
pub mod vault_sync;
pub mod voice;
pub mod word_goal;
pub mod workspace;

pub use ask_state::AskState;
pub use commands::{COMMANDS, Command, CommandInfo, KeyCombo, Owner};
pub use document::{DocId, Document, PendingMerge};
pub use find_state::FindState;
pub use session::Session;
pub use settings::{Settings, Theme};
pub use workspace::{Notice, NoticeLevel, Workspace};

// Re-export the layers below so frontends need one dependency.
pub use quire_agent as agent;
pub use quire_index as index;
pub use quire_intel as intel;
pub use quire_markdown as markdown;
pub use quire_plan as plan;
pub use quire_text as text;
pub use quire_vault as vault;

/// Local, human-readable time for a Unix-millisecond timestamp.
pub fn local_time_fmt(ms: i64) -> String {
    quire_base::dates::fmt_local_ms(ms, "%Y-%m-%d %H:%M").unwrap_or_default()
}
