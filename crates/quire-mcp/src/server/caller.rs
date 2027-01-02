// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::sync::{Arc, MutexGuard, PoisonError};

use quire_agent::{Actor, AgentStore, ClientInfo, Mode, SourcesRead, Via};
use quire_app::vault::{ContentHash, NotePath};
use serde_json::Value;

use super::{Conn, Core, FirstReport, LocalSession, Principal, SessionMemory, StoreKey};
use crate::protocol::{Era, META_CLIENT_CAPS, META_CLIENT_INFO};
use crate::subs::UriVisibility;
use crate::tools::Grant;
use crate::{instructions, resources};

const MAX_CLIENT_NAME_CHARS: usize = 80;
const MAX_CLIENT_VERSION_CHARS: usize = 40;
const MAX_TRACE_CHARS: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReportedName {
    FixFromNowOn,
    OnlyForThisRequest,
}

impl Core {
    pub(super) fn actor(&self, conn: &Conn, params: &Value) -> Actor {
        self.actor_as(conn, params, ReportedName::FixFromNowOn)
    }

    pub(super) fn actor_as(&self, conn: &Conn, params: &Value, reported: ReportedName) -> Actor {
        let meta = params.get("_meta");
        let mut client =
            client_info(meta.and_then(|m| m.get(META_CLIENT_INFO).or_else(|| m.get("clientInfo")))).or_else(|| conn.client.clone());
        let mut a = match &conn.principal {
            Principal::Local(session) => {
                if let Some((key, id)) = session.client_key.as_ref().zip(session.actor_id()) {
                    let label = client.as_ref().map_or_else(|| key.clone(), |c| c.name.clone());
                    Actor::agent(id, label, Via::McpStdio, &self.device.id)
                } else {
                    let mut pinned = self.stdio_clients.lock().unwrap_or_else(PoisonError::into_inner);
                    client = match pinned.get(&conn.id) {
                        Some(first) => first.clone(),
                        None if reported == ReportedName::FixFromNowOn => pinned.entry(conn.id).or_insert_with(|| client.take()).clone(),
                        None => client.take(),
                    };
                    drop(pinned);
                    let name = client.as_ref().map_or_else(|| "unknown".to_string(), |c| c.name.clone());
                    let key: String = name
                        .to_lowercase()
                        .chars()
                        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '-' })
                        .collect();
                    Actor::unverified_agent(&format!("mcp:{key}"), name, Via::McpStdio, &self.device.id)
                }
            }
            Principal::Token(t) => {
                let label = client.as_ref().map_or_else(|| t.label.clone(), |c| c.name.clone());
                Actor::agent(t.actor_id.clone(), label, Via::McpHttp, &self.device.id)
            }
        };
        a.client = client;
        a.trace = meta.and_then(|m| m.get("traceparent")).and_then(Value::as_str).map(|s| s.chars().take(MAX_TRACE_CHARS).collect());
        a
    }

    pub(super) fn grant(&self, conn: &Conn) -> Grant {
        match &conn.principal {
            Principal::Local(session) => Grant::stdio(session.allow_write && !self.config.read_only),
            Principal::Token(t) if self.config.read_only => Grant { write: false, network: false, ..t.scopes.grant() },
            Principal::Token(t) => t.scopes.grant(),
        }
    }

    pub(super) fn cap(&self, conn: &Conn) -> Option<Mode> {
        match &conn.principal {
            Principal::Local(session) => (!session.allow_write || self.config.read_only).then_some(Mode::Read),
            Principal::Token(_) if self.config.read_only => Some(Mode::Read),
            Principal::Token(t) => t.scopes.cap(),
        }
    }

    pub(super) fn store(&self, conn: &Conn, actor: &Actor) -> AgentStore {
        let cap = self.cap(conn);
        let local_conn = matches!(conn.principal, Principal::Local(_)).then_some(conn.id);
        let mut stores = self.stores.lock().unwrap_or_else(PoisonError::into_inner);
        stores
            .entry(StoreKey { local_conn, actor: actor.id.clone(), cap })
            .or_insert_with(|| {
                let s = AgentStore::open(&self.vault, self.device.clone(), Arc::clone(&self.config.clock));
                if let Some(d) = &self.config.state_dir {
                    s.set_state_dir(Some(d.clone()));
                }
                if let Some(c) = cap {
                    s.set_cap(&actor.id, c);
                }
                if let Some(earlier) = local_conn.and_then(|id| self.earlier_sources().get(&id).map(|read| read.of(actor))) {
                    s.carry_on_from(earlier);
                }
                s
            })
            .clone()
    }

    fn earlier_sources(&self) -> MutexGuard<'_, HashMap<u64, SourcesRead>> {
        self.earlier_sources.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn memory_of(&self, conn: u64) -> SessionMemory {
        let first_report = match self.stdio_clients.lock().unwrap_or_else(PoisonError::into_inner).get(&conn) {
            None => FirstReport::NotYet,
            Some(None) => FirstReport::Nameless,
            Some(Some(client)) => FirstReport::Named(client.clone()),
        };
        let mut sources_read = self.earlier_sources().get(&conn).cloned().unwrap_or_default();
        let stores = self.stores.lock().unwrap_or_else(PoisonError::into_inner);
        for (_, store) in stores.iter().filter(|(key, _)| key.local_conn == Some(conn)) {
            sources_read.join(store.sources_read());
        }
        SessionMemory { first_report, sources_read }
    }

    pub(super) fn carry_on_from(&self, conn: u64, earlier: SessionMemory) {
        let first = match earlier.first_report {
            FirstReport::NotYet => None,
            FirstReport::Nameless => Some(None),
            FirstReport::Named(client) => Some(Some(client)),
        };
        if let Some(client) = first {
            self.stdio_clients.lock().unwrap_or_else(PoisonError::into_inner).insert(conn, client);
        }
        self.earlier_sources().insert(conn, earlier.sources_read);
    }

    pub(super) fn forget_conn(&self, conn: u64) {
        self.stdio_clients.lock().unwrap_or_else(PoisonError::into_inner).remove(&conn);
        self.earlier_sources().remove(&conn);
        self.stores.lock().unwrap_or_else(PoisonError::into_inner).retain(|key, _| key.local_conn != Some(conn));
    }

    pub(super) fn visibility(&self, conn: &Conn, params: &Value) -> UriVisibility {
        let actor = self.actor(conn, params);
        let store = self.store(conn, &actor);
        UriVisibility(Arc::new(move |uri: &str| resources::uri_visible(&store, &actor, uri)))
    }

    pub(super) fn visible_notes(&self, store: &AgentStore, actor: &Actor) -> usize {
        let (paths, folders) = {
            let ix = self.index.read();
            let paths: Vec<NotePath> = ix.records().map(|r| r.path.clone()).collect();
            let mut folders: Vec<String> = paths.iter().filter_map(|p| p.as_str().rsplit_once('/').map(|(f, _)| f.to_string())).collect();
            folders.sort_unstable();
            folders.dedup();
            (paths, folders)
        };
        let vis = store.visibility(actor, folders.iter().map(String::as_str));
        if !vis.needs_tags() {
            return paths.iter().filter(|p| vis.allows_with_tags(p, &[])).count();
        }
        let tagged: Vec<(NotePath, Vec<String>)> = self.index.read().records().map(|r| (r.path.clone(), r.tags.clone())).collect();
        tagged.iter().filter(|(p, tags)| vis.allows_with_tags(p, tags)).count()
    }

    pub(crate) fn refusal(&self, session: &LocalSession) -> Option<String> {
        let id = session.actor_id();
        let store = AgentStore::open(&self.vault, self.device.clone(), Arc::clone(&self.config.clock));
        if let Some(d) = &self.config.state_dir {
            store.set_state_dir(Some(d.clone()));
        }
        store.refused(id.as_deref().unwrap_or(""))
    }

    pub(super) fn approve_in_client(&self, era: &Era, store: &AgentStore, actor: &Actor, params: &Value, conn: &Conn) -> bool {
        if !era.is_modern() || actor.unverified {
            return false;
        }
        let caps = params.get("_meta").and_then(|m| m.get(META_CLIENT_CAPS)).unwrap_or(&conn.client_caps);
        if caps.get("elicitation").is_none() {
            return false;
        }
        let text = self.vault.storage().read(&NotePath::new(quire_agent::policy::POLICY_PATH)).unwrap_or_default();
        instructions::approved_value(self.config.state_dir.as_deref(), "approved_policy", &ContentHash::of(&text))
            && store.policy().clients.get(&actor.id).is_some_and(|c| c.approve_in_client)
    }
}

pub fn client_actor_id(key: &str) -> Result<String, String> {
    let (prefix, bare) = match key.split_once(':') {
        Some((p @ ("acp" | "mcp"), b)) => (p, b),
        Some(_) => ("", ""),
        None => ("mcp", key),
    };
    if bare.is_empty() || !bare.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
        return Err(format!("--client takes a short key like claude-code (or acp:claude-code), not “{key}”"));
    }
    Ok(format!("{prefix}:{bare}"))
}

pub(super) fn client_info(v: Option<&Value>) -> Option<ClientInfo> {
    let c = v?;
    Some(ClientInfo {
        name: c.get("name")?.as_str()?.chars().take(MAX_CLIENT_NAME_CHARS).collect(),
        version: c.get("version").and_then(Value::as_str).unwrap_or_default().chars().take(MAX_CLIENT_VERSION_CHARS).collect(),
        self_reported: true,
    })
}
