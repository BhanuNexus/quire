// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use quire_vault::VaultEvent;

use crate::Command;
use crate::decor::{Decoration, DecorationEvent, StatusItem};
use crate::document::Document;
use crate::settings::McpHttpSettings;
use crate::workspace::{UiRequest, Workspace};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentPrompt {
    pub id: String,
    pub client_name: String,
    pub client_host: String,
    pub client_id: String,
    pub verify_code: String,
    pub wants: Vec<String>,
}

pub trait McpHost: Send {
    fn pending(&mut self) -> Vec<ConsentPrompt>;
    fn decide(&mut self, id: &str, approve: bool) -> Result<(), String>;
    fn url(&self) -> String;
}

pub struct HostVault {
    pub root: std::path::PathBuf,
    pub vault: quire_vault::Vault,
    pub index: std::sync::Arc<quire_index::IndexService>,
}

pub type HostFactory = fn(&McpHttpSettings, HostVault) -> Result<Box<dyn McpHost>, String>;

static FACTORY: OnceLock<HostFactory> = OnceLock::new();

pub fn register_host_factory(f: HostFactory) {
    #[expect(clippy::let_underscore_must_use, reason = "only the first call counts")]
    let _ = FACTORY.set(f);
}

const CONSENT_POLL: Duration = Duration::from_millis(800);

#[derive(Default)]
pub struct McpState {
    host: Option<Box<dyn McpHost>>,
    started_with: Option<(McpHttpSettings, std::path::PathBuf)>,
    pub error: Option<String>,
    pub pending: Vec<ConsentPrompt>,
    next_poll: Option<Instant>,
    vault_open: bool,
}

impl std::fmt::Debug for McpState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpState")
            .field("running", &self.host.is_some())
            .field("error", &self.error)
            .field("pending", &self.pending)
            .finish_non_exhaustive()
    }
}

impl McpState {
    pub fn url(&self) -> Option<String> {
        self.host.as_ref().map(|h| h.url())
    }

    pub fn decide(&mut self, id: &str, approve: bool) -> Result<(), String> {
        let host = self.host.as_mut().ok_or("The HTTP server isn't running")?;
        host.decide(id, approve)?;
        self.pending.retain(|p| p.id != id);
        Ok(())
    }

    pub fn stop(&mut self) {
        self.host = None;
        self.started_with = None;
    }
}

pub(crate) fn tick(ws: &mut Workspace, now: Instant) -> bool {
    let want = ws.settings.mcp_http.enabled.then(|| ws.vault_root().map(std::path::Path::to_path_buf)).flatten();
    let (vault, index) = (ws.vault.clone(), ws.shared_index());
    let st = &mut ws.features.mcp;
    let mut changed = false;
    match (want, FACTORY.get()) {
        (Some(root), Some(factory)) if vault.is_some() => {
            let key = (ws.settings.mcp_http.clone(), root.clone());
            if st.started_with.as_ref() != Some(&key) {
                st.host = None;
                let Some(vault) = vault else { return changed };
                match factory(&ws.settings.mcp_http, HostVault { root, vault, index }) {
                    Ok(h) => {
                        st.host = Some(h);
                        st.error = None;
                    }
                    Err(e) => st.error = Some(e),
                }
                st.started_with = Some(key);
                changed = true;
            }
        }
        _ => {
            if st.host.is_some() || st.started_with.is_some() {
                st.stop();
                st.pending.clear();
                changed = true;
            }
        }
    }
    if let Some(h) = st.host.as_mut()
        && st.next_poll.is_none_or(|t| now >= t)
    {
        st.next_poll = Some(now + CONSENT_POLL);
        let pending = h.pending();
        if pending != st.pending {
            st.pending = pending;
            changed = true;
        }
    }
    changed
}

pub(crate) fn next_deadline(ws: &Workspace) -> Option<Instant> {
    ws.features.mcp.host.as_ref().and(ws.features.mcp.next_poll)
}

pub(crate) const fn available(ws: &Workspace, cmd: Command) -> bool {
    matches!(cmd, Command::CaptureWebPage | Command::ConnectAgent) && ws.features.mcp.vault_open
}

#[expect(clippy::unnecessary_wraps, reason = "the features hub's signature: other owners return `None` for some commands")]
pub(crate) fn run(ws: &Workspace, cmd: Command) -> Option<UiRequest> {
    let _ = ws;
    Some(UiRequest::Feature(cmd))
}

pub(crate) fn decorations(ws: &Workspace, doc: &Document, out: &mut Vec<Decoration>) {
    let _ = (ws, doc, out);
}

pub(crate) fn decoration_event(ws: &mut Workspace, ev: &DecorationEvent) {
    let _ = (ws, ev);
}

pub(crate) fn vault_event(ws: &mut Workspace, ev: &VaultEvent) {
    let _ = (ws, ev);
}

pub(crate) fn vault_opened(ws: &mut Workspace) {
    ws.features.mcp.vault_open = ws.vault_root().is_some();
    ws.features.mcp.stop();
    ws.features.mcp.pending.clear();
    ws.features.mcp.error = None;
}

pub(crate) fn status(ws: &Workspace, out: &mut Vec<StatusItem>) {
    let st = &ws.features.mcp;
    if let Some(p) = st.pending.first() {
        out.push(StatusItem {
            owner: crate::Owner::Mcp,
            text: format!("{} wants access", p.client_name),
            tooltip: format!("{} ({}) asks to use your notes. Click to approve or deny.", p.client_name, p.client_host),
            command: Some(Command::ConnectAgent),
            warn: true,
        });
    } else if let Some(e) = &st.error {
        out.push(StatusItem {
            owner: crate::Owner::Mcp,
            text: "MCP server off".into(),
            tooltip: format!("The MCP server over HTTP couldn't start: {e}"),
            command: Some(Command::ConnectAgent),
            warn: true,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(Vec<ConsentPrompt>);

    impl McpHost for Fake {
        fn pending(&mut self) -> Vec<ConsentPrompt> {
            self.0.clone()
        }
        fn decide(&mut self, id: &str, _approve: bool) -> Result<(), String> {
            self.0.retain(|p| p.id != id);
            Ok(())
        }
        fn url(&self) -> String {
            "http://127.0.0.1:7311/mcp".into()
        }
    }

    #[expect(clippy::unnecessary_wraps, reason = "matches the HostFactory signature")]
    fn fake(_s: &McpHttpSettings, _v: HostVault) -> Result<Box<dyn McpHost>, String> {
        Ok(Box::new(Fake(vec![ConsentPrompt {
            id: "r1".into(),
            client_name: "App".into(),
            client_host: "a.example".into(),
            client_id: "https://a.example/client.json".into(),
            verify_code: "ABCD-EFGH".into(),
            wants: vec![],
        }])))
    }

    #[test]
    fn the_server_follows_the_settings_and_shows_requests() {
        register_host_factory(fake);
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::new(crate::Settings::default());
        ws.open_vault(dir.path()).unwrap();
        let t = Instant::now();
        assert!(!tick(&mut ws, t), "off by default");
        assert!(ws.features.mcp.url().is_none());
        ws.settings.mcp_http.enabled = true;
        assert!(tick(&mut ws, t));
        assert_eq!(ws.features.mcp.url().as_deref(), Some("http://127.0.0.1:7311/mcp"));
        assert_eq!(ws.features.mcp.pending.len(), 1);
        let mut items = Vec::new();
        status(&ws, &mut items);
        assert_eq!(items[0].text, "App wants access");
        assert_eq!(items[0].command, Some(Command::ConnectAgent));
        ws.features.mcp.decide("r1", true).unwrap();
        assert!(ws.features.mcp.pending.is_empty(), "{:?}", ws.features.mcp.pending);
        ws.settings.mcp_http.enabled = false;
        assert!(tick(&mut ws, t + CONSENT_POLL));
        assert!(ws.features.mcp.url().is_none());
        assert!(available(&ws, Command::CaptureWebPage));
        assert!(matches!(run(&ws, Command::CaptureWebPage), Some(UiRequest::Feature(Command::CaptureWebPage))));
    }
}
