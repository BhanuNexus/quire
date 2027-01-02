// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

pub mod arguments;
pub mod canvas;
pub mod common;
pub mod links;
pub mod read;
pub mod write;

use std::sync::{Arc, OnceLock};

use quire_agent::{Actor, AgentStore, Visibility};
use quire_app::index::{Index, IndexService};
use quire_app::intel::chat::{CancelFlag, ChatModel};
use quire_app::vault::{NotePath, Vault};
use serde_json::{Value, json};

use crate::mrtr::Sealer;
use crate::served::ServedCache;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Annotations {
    pub read_only: Option<bool>,
    pub destructive: Option<bool>,
    pub idempotent: Option<bool>,
    pub open_world: Option<bool>,
}

impl Annotations {
    pub const READ: Self = Self { read_only: Some(true), destructive: None, idempotent: None, open_world: Some(false) };
    pub const WRITE: Self = Self { read_only: Some(false), destructive: Some(true), idempotent: Some(false), open_world: Some(false) };
    pub const WRITE_IDEMPOTENT: Self =
        Self { read_only: Some(false), destructive: Some(true), idempotent: Some(true), open_world: Some(false) };
    pub const CREATE: Self = Self { read_only: Some(false), destructive: Some(false), idempotent: Some(false), open_world: Some(false) };
    pub const NETWORK_CREATE: Self =
        Self { read_only: Some(false), destructive: Some(false), idempotent: Some(false), open_world: Some(true) };

    pub fn to_json(self) -> Value {
        let mut m = serde_json::Map::new();
        for (k, v) in [
            ("readOnlyHint", self.read_only),
            ("destructiveHint", self.destructive),
            ("idempotentHint", self.idempotent),
            ("openWorldHint", self.open_world),
        ] {
            if let Some(v) = v {
                m.insert(k.into(), v.into());
            }
        }
        Value::Object(m)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
    Ask,
    Network,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolSpec {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
    pub output_schema: Option<Value>,
    pub annotations: Annotations,
    pub access: Access,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceLink {
    pub uri: String,
    pub name: String,
    pub mime_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolOutput {
    Ok { text: String, structured: Value, links: Vec<ResourceLink> },
    Err { code: &'static str, message: String, structured: Value },
    InputRequired { requests: Value, state: String },
}

impl ToolOutput {
    pub fn text(s: impl Into<String>) -> Self {
        Self::Ok { text: s.into(), structured: Value::Null, links: Vec::new() }
    }

    pub fn error(code: &'static str, message: impl Into<String>) -> Self {
        Self::Err { code, message: message.into(), structured: Value::Null }
    }

    pub fn ok(text: impl Into<String>, structured: Value) -> Self {
        Self::Ok { text: text.into(), structured, links: Vec::new() }
    }

    #[must_use]
    pub fn with_links(mut self, more: Vec<ResourceLink>) -> Self {
        if let Self::Ok { links, .. } = &mut self {
            links.extend(more);
        }
        self
    }

    pub const fn is_error(&self) -> bool {
        matches!(self, Self::Err { .. })
    }
}

pub struct ToolCx<'a> {
    pub vault: &'a Vault,
    pub index: &'a IndexService,
    pub agent: &'a AgentStore,
    pub actor: &'a Actor,
    pub cancel: &'a CancelFlag,
    pub allow_write: bool,
    visibility: OnceLock<Arc<Visibility>>,
    epoch: Option<u64>,
}

impl<'a> ToolCx<'a> {
    pub fn new(
        vault: &'a Vault,
        index: &'a IndexService,
        agent: &'a AgentStore,
        actor: &'a Actor,
        cancel: &'a CancelFlag,
        allow_write: bool,
    ) -> Self {
        Self { vault, index, agent, actor, cancel, allow_write, visibility: OnceLock::new(), epoch: None }
    }

    #[must_use]
    pub const fn with_epoch(mut self, epoch: Option<u64>) -> Self {
        self.epoch = epoch;
        self
    }

    pub fn upsert(&self, path: NotePath, source: String) {
        self.index.upsert_bound(path, source, self.epoch);
    }

    pub fn remove(&self, path: NotePath) {
        self.index.remove_bound(path, self.epoch);
    }

    pub fn visibility(&self) -> &Arc<Visibility> {
        if let Some(v) = self.visibility.get() {
            return v;
        }
        let ix = self.index.read();
        self.visibility_in(&ix)
    }

    pub fn visibility_in(&self, ix: &Index) -> &Arc<Visibility> {
        self.visibility.get_or_init(|| {
            let mut folders: Vec<&str> = ix.records().filter_map(|r| r.path.as_str().rsplit_once('/').map(|(f, _)| f)).collect();
            folders.sort_unstable();
            folders.dedup();
            let vis = self.agent.visibility(self.actor, folders);
            let vis = if vis.needs_tags() { vis.with_tags(ix.records().map(|r| (r.path.clone(), r.tags.clone())).collect()) } else { vis };
            Arc::new(vis)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grant {
    pub write: bool,
    pub ask: bool,
    pub network: bool,
}

impl Grant {
    pub const READ: Self = Self { write: false, ask: false, network: false };

    pub const fn stdio(allow_write: bool) -> Self {
        Self { write: allow_write, ask: true, network: allow_write }
    }

    pub const fn allows(self, access: Access) -> bool {
        match access {
            Access::Read => true,
            Access::Write => self.write,
            Access::Ask => self.ask,
            Access::Network => self.write && self.network,
        }
    }
}

pub struct CallExt<'a> {
    pub served: &'a ServedCache,
    pub grant: Grant,
    pub approve_in_client: bool,
    pub input_responses: Option<&'a Value>,
    pub request_state: Option<&'a str>,
    pub sealer: Option<&'a Sealer>,
    pub chat: Option<Arc<dyn ChatModel>>,
    pub allow_private_urls: bool,
    pub method: &'a str,
    pub state_dir: Option<&'a std::path::Path>,
    pub pdf_indexing: Option<(usize, usize)>,
}

impl<'a> CallExt<'a> {
    pub const fn basic(served: &'a ServedCache, allow_write: bool) -> Self {
        Self {
            served,
            grant: Grant { write: allow_write, ask: false, network: allow_write },
            approve_in_client: false,
            input_responses: None,
            request_state: None,
            sealer: None,
            chat: None,
            allow_private_urls: false,
            method: "tools/call",
            state_dir: None,
            pdf_indexing: None,
        }
    }
}

pub trait Tool: Send + Sync {
    fn spec(&self) -> &ToolSpec;
    fn call(&self, cx: &ToolCx<'_>, args: &Value) -> ToolOutput;

    fn call_with(&self, cx: &ToolCx<'_>, ext: &CallExt<'_>, args: &Value) -> ToolOutput {
        let _ = ext;
        self.call(cx, args)
    }
}

pub fn call_checked(tool: &dyn Tool, cx: &ToolCx<'_>, ext: &CallExt<'_>, args: &Value) -> ToolOutput {
    match arguments::check(tool.spec(), args) {
        Ok(()) => tool.call_with(cx, ext, &arguments::with_whole_numbers(tool.spec(), args)),
        Err(refused) => refused,
    }
}

pub struct FnTool {
    pub spec: ToolSpec,
    pub run: fn(&ToolCx<'_>, &Value) -> ToolOutput,
}

impl Tool for FnTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn call(&self, cx: &ToolCx<'_>, args: &Value) -> ToolOutput {
        (self.run)(cx, args)
    }
}

pub struct ExtTool {
    pub spec: ToolSpec,
    pub run: fn(&ToolCx<'_>, &CallExt<'_>, &Value) -> ToolOutput,
}

impl Tool for ExtTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn call(&self, cx: &ToolCx<'_>, args: &Value) -> ToolOutput {
        let served = ServedCache::new(cx.vault.clone());
        (self.run)(cx, &CallExt::basic(&served, cx.allow_write), args)
    }

    fn call_with(&self, cx: &ToolCx<'_>, ext: &CallExt<'_>, args: &Value) -> ToolOutput {
        (self.run)(cx, ext, args)
    }
}

pub fn schema(props: &Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": props, "required": required })
}

pub struct RemovedTool {
    pub old: &'static str,
    pub use_instead: &'static str,
}

pub const REMOVED_TOOLS: &[RemovedTool] = &[
    RemovedTool { old: "search_notes", use_instead: "search" },
    RemovedTool { old: "read_note", use_instead: "view" },
    RemovedTool { old: "list_notes", use_instead: "list" },
    RemovedTool { old: "backlinks", use_instead: "neighbors" },
    RemovedTool { old: "ask_notes", use_instead: "ask" },
    RemovedTool { old: "list_tags", use_instead: "tags" },
    RemovedTool { old: "create_note", use_instead: "create" },
    RemovedTool { old: "append_to_note", use_instead: "append" },
    RemovedTool { old: "replace_in_note", use_instead: "str_replace" },
];

pub fn removed_tool(name: &str) -> Option<ToolOutput> {
    let RemovedTool { old, use_instead } = REMOVED_TOOLS.iter().find(|t| t.old == name)?;
    Some(ToolOutput::Err {
        code: "not_found",
        message: format!(
            "No tool called “{old}”: it was removed in Quire 0.14. Use `{use_instead}` instead (see \"Removed tool names\" in docs/agents.md). Call tools/list for the names."
        ),
        structured: json!({ "removed": old, "use": use_instead }),
    })
}

pub struct ToolRegistry {
    tools: Vec<Box<dyn Tool>>,
}

impl ToolRegistry {
    pub fn standard() -> Self {
        let mut tools: Vec<Box<dyn Tool>> = Vec::new();
        tools.extend(read::tools_before_canvas());
        tools.extend(canvas::tools());
        tools.extend(write::tools());
        tools.extend(links::tools());
        Self { tools }
    }

    pub fn offered(&self, allow_write: bool) -> impl Iterator<Item = &dyn Tool> {
        self.offered_for(Grant::stdio(allow_write))
    }

    pub fn offered_for(&self, grant: Grant) -> impl Iterator<Item = &dyn Tool> {
        self.tools.iter().map(AsRef::as_ref).filter(move |t| grant.allows(t.spec().access))
    }

    pub fn get(&self, name: &str) -> Option<&dyn Tool> {
        self.tools.iter().map(AsRef::as_ref).find(|t| t.spec().name == name)
    }

    pub fn all(&self) -> impl Iterator<Item = &dyn Tool> {
        self.tools.iter().map(AsRef::as_ref)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_is_fixed_and_names_unique() {
        let r = ToolRegistry::standard();
        let names: Vec<&str> = r.all().map(|t| t.spec().name).collect();
        assert_eq!(&names[..3], ["vault_info", "search", "view"]);
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len(), "names are unique");
        assert!(r.offered(false).all(|t| !matches!(t.spec().access, Access::Write | Access::Network)));
        assert!(r.offered(true).count() > r.offered(false).count());
        assert_eq!(Annotations::READ.to_json(), json!({"readOnlyHint": true, "openWorldHint": false}));
    }

    #[test]
    fn every_0_9_tool_is_there_in_the_designs_order() {
        let r = ToolRegistry::standard();
        let names: Vec<&str> = r.all().map(|t| t.spec().name).collect();
        let canvas: Vec<&str> = canvas::tools().iter().map(|t| t.spec().name).collect();
        let ours: Vec<&str> = names.iter().copied().filter(|n| !canvas.contains(n)).collect();
        assert_eq!(
            ours,
            [
                "vault_info",
                "search",
                "view",
                "outline",
                "list",
                "neighbors",
                "recent_activity",
                "ask",
                "history",
                "read_version",
                "diff",
                "tags",
                "properties",
                "query_view",
                "tasks",
                "proposals",
                "false_claims",
                "begin_run",
                "create",
                "str_replace",
                "insert",
                "edit_section",
                "append",
                "set_properties",
                "rename",
                "delete",
                "save_answer",
                "capture_url",
                "revert",
                "links",
                "hierarchy",
                "add_link",
            ]
        );
        for t in r.all() {
            let s = t.spec();
            assert_eq!(s.input_schema["type"], "object", "{}", s.name);
            assert!(s.description.len() > 80 && s.description.contains("Example"), "{} needs a description agents can use", s.name);
            assert!(s.output_schema.is_some(), "{} has an output schema", s.name);
        }
    }
}
