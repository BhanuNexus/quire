// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::Path;

use quire_agent::{Actor, Via};
use quire_app::intel::chat::CancelFlag;

mod client;
mod permissions;
mod vault_host;

pub use client::{AcpClient, PROTOCOL_VERSION, mcp_args};
pub use permissions::{
    ALWAYS_OK_KINDS, PermissionAnswer, PermissionOption, PermissionRequest, RISKY_KINDS, denied_by_default, may_allow_always,
};
pub use vault_host::VaultHost;

pub const WARNING: &str = "This agent is a program on your computer and runs with your permissions. Quire reviews the edits it makes through Quire, but cannot stop it from using its own tools (shell commands, other files, the network).";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AcpAgent {
    pub command: String,
    pub args: Vec<String>,
    pub label: String,
    pub env: Vec<(String, String)>,
}

impl AcpAgent {
    pub fn actor_id(&self) -> String {
        let base = Path::new(&self.command).file_stem().map_or_else(|| "agent".into(), |s| s.to_string_lossy().to_lowercase());
        let base: String = base
            .trim_end_matches("-acp")
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' })
            .collect();
        format!("acp:{}", if base.is_empty() { "agent" } else { &base })
    }

    pub fn actor(&self, device: &str) -> Actor {
        let label = if self.label.is_empty() { self.command.clone() } else { self.label.clone() };
        Actor::agent(self.actor_id(), label, Via::Acp, device)
    }
}

pub const PRESETS: &[(&str, &str)] = &[("Claude Code", "claude-code-acp"), ("Codex", "codex-acp")];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpEvent {
    Text(String),
    Thought(String),
    ToolCall { id: String, title: String, kind: String, status: String },
    ToolUpdate { id: String, status: String, detail: String },
    Plan(Vec<(String, String)>),
    Write { path: String, proposal: Option<String> },
    Refused { path: String, why: String },
    Permission { title: String, kind: String, allowed: bool },
}

pub trait AcpHost {
    fn read_text_file(&mut self, path: &str, line: Option<u64>, limit: Option<u64>) -> Result<String, String>;
    fn write_text_file(&mut self, path: &str, content: &str) -> Result<(), String>;
    fn permission(&mut self, req: &PermissionRequest, cancel: &CancelFlag) -> PermissionAnswer;
    fn event(&mut self, ev: AcpEvent);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_is_recorded_under_the_name_of_its_command() {
        let agent = AcpAgent { command: "/usr/bin/claude-code-acp".into(), ..AcpAgent::default() };
        assert_eq!(agent.actor_id(), "acp:claude-code");
    }
}
