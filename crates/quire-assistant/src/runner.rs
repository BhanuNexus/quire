// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use quire_agent::{Actor, AgentStore, Mode, Via};
use quire_app::index::IndexService;
use quire_app::intel::chat::{
    CancelFlag, ChatEvent, ChatMessage, ChatModel, ChatRequest, Locality, Part, Role, StopReason, ToolDef, Usage,
};
use quire_app::intel::llm::LlmError;
use quire_app::vault::{Vault, VaultEvent, VaultWatcher};
use quire_mcp::served::ServedCache;
use quire_mcp::tools::{Access, CallExt, Grant, ToolCx, ToolOutput, ToolRegistry};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    ChatOnly,
    ReadOneWrite,
    Full,
}

impl Capability {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ChatOnly => "Chat about this note",
            Self::ReadOneWrite => "Reads notes · one change per message",
            Self::Full => "Reads and edits notes",
        }
    }

    pub fn for_model(model: &dyn ChatModel, device_tier: Option<quire_ai::catalog::Tier>) -> Self {
        use quire_ai::catalog::Tier;
        if !model.supports_tools() {
            return Self::ChatOnly;
        }
        match (model.locality(), device_tier) {
            (Locality::Device, Some(Tier::Small)) => Self::ChatOnly,
            (Locality::Device, Some(Tier::Balanced)) => Self::ReadOneWrite,
            _ => Self::Full,
        }
    }
}

const CORE_TOOLS: &[&str] =
    &["search", "view", "outline", "list", "neighbors", "create", "str_replace", "append", "edit_section", "set_properties"];

pub const NO_TOKEN_LIMIT: u32 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunLimits {
    pub max_steps: u32,
    pub max_tokens: u32,
}

impl Default for RunLimits {
    fn default() -> Self {
        Self { max_steps: 20, max_tokens: NO_TOKEN_LIMIT }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunEvent {
    Text(String),
    Reading { done: u32, total: u32 },
    ToolStarted { id: String, name: String, summary: String },
    ToolFinished { id: String, summary: String, detail: String, is_error: bool },
    Proposed { proposal: String, path: String },
    Applied { path: String },
    Done { usage: Usage, steps: u32 },
    Stopped,
    Failed(String),
}

pub fn panel_actor(provider: &str, label: &str, model: Option<&str>, device: &str) -> Actor {
    let mut a = Actor::agent(format!("panel:{provider}"), label, Via::Panel, device);
    a.model = model.map(str::to_string);
    a
}

pub struct ToolHost {
    vault: Vault,
    index: Arc<IndexService>,
    agent: AgentStore,
    served: ServedCache,
    registry: ToolRegistry,
    watcher: Option<VaultWatcher>,
    vault_the_shared_index_must_hold: Option<std::path::PathBuf>,
}

impl ToolHost {
    pub fn open(vault: Vault, root: Option<&Path>, agent: AgentStore) -> Self {
        let index = IndexService::spawn();
        index.load(vault.clone());
        index.flush();
        let mut host = Self::with_index(vault, root, agent, Arc::new(index));
        host.vault_the_shared_index_must_hold = None;
        host
    }

    pub fn with_index(vault: Vault, root: Option<&Path>, agent: AgentStore, index: Arc<IndexService>) -> Self {
        let watcher = root.and_then(|r| VaultWatcher::start(r).ok());
        let folder = quire_app::index::vault_folder(&vault).unwrap_or_default();
        Self {
            served: ServedCache::new(vault.clone()),
            vault,
            index,
            agent,
            registry: ToolRegistry::standard(),
            watcher,
            vault_the_shared_index_must_hold: Some(folder),
        }
    }

    pub const fn vault(&self) -> &Vault {
        &self.vault
    }

    pub const fn agent(&self) -> &AgentStore {
        &self.agent
    }

    pub fn index(&self) -> &IndexService {
        &self.index
    }

    pub fn refresh(&self) {
        let Some(w) = &self.watcher else { return };
        let epoch = match &self.vault_the_shared_index_must_hold {
            Some(r) => match self.index.bound_to(r) {
                Some(e) => Some(e),
                None => return,
            },
            None => None,
        };
        let events: Vec<VaultEvent> = w.events.try_iter().collect();
        if events.is_empty() {
            return;
        }
        for ev in events {
            let links_count_as_removed = ev.regular(&self.vault);
            match links_count_as_removed {
                VaultEvent::Changed(p) => match self.vault.read_regular(&p) {
                    Ok(Some(src)) => self.index.upsert_bound(p, src, epoch),
                    Ok(None) => self.index.remove_bound(p, epoch),
                    Err(_) => {}
                },
                VaultEvent::Removed(p) => self.index.remove_bound(p, epoch),
                VaultEvent::AttachmentChanged(_) | VaultEvent::AttachmentRemoved(_) => {}
            }
        }
        self.index.flush();
    }

    pub fn defs(&self, cap: Capability, core: bool) -> Vec<ToolDef> {
        if cap == Capability::ChatOnly {
            return Vec::new();
        }
        let grant = Grant { write: true, ask: false, network: false };
        self.registry
            .offered_for(grant)
            .filter(|t| !core || CORE_TOOLS.contains(&t.spec().name))
            .filter(|t| t.spec().access == Access::Read || t.spec().access == Access::Write)
            .map(|t| {
                let s = t.spec();
                ToolDef { name: s.name.into(), description: s.description.into(), input_schema: s.input_schema.clone() }
            })
            .collect()
    }

    pub fn is_write(&self, name: &str) -> bool {
        self.registry.get(name).is_some_and(|t| t.spec().access != Access::Read)
    }

    pub fn call(&self, actor: &Actor, name: &str, args: &Value, cancel: &CancelFlag) -> ToolOutput {
        let Some(tool) = self.registry.get(name) else {
            return quire_mcp::tools::removed_tool(name)
                .unwrap_or_else(|| ToolOutput::error("not_found", format!("there is no tool called {name}")));
        };
        if matches!(tool.spec().access, Access::Network | Access::Ask) {
            return ToolOutput::error("denied_by_policy", "this tool isn't available in the agent panel");
        }
        let epoch = match &self.vault_the_shared_index_must_hold {
            Some(root) => match self.index.bound_to(root) {
                Some(e) => Some(e),
                None if !self.index.has_held_a_vault() => return ToolOutput::error("vault_opening", VAULT_OPENING),
                None => return ToolOutput::error("vault_switching", VAULT_SWITCHING),
            },
            None => None,
        };
        self.refresh();
        let cx = ToolCx::new(&self.vault, &self.index, &self.agent, actor, cancel, true).with_epoch(epoch);
        let ext = CallExt::basic(&self.served, true);
        let out = quire_mcp::tools::call_checked(tool, &cx, &ext, args);
        if epoch.is_some_and(|e| !self.index.still_bound(e)) {
            return ToolOutput::error("vault_switching", VAULT_SWITCHING);
        }
        out
    }
}

const VAULT_OPENING: &str = "Quire is still opening the vault; try again in a moment.";

const VAULT_SWITCHING: &str = "Quire switched to another vault during this conversation; start a new one to use that vault's notes.";

fn arg<'a>(args: &'a Value, k: &str) -> &'a str {
    args[k].as_str().unwrap_or_default()
}

fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.strip_suffix(".md").unwrap_or(name)
}

pub fn describe_call(name: &str, args: &Value) -> String {
    match name {
        "search" => format!("Searching notes for *{}*", arg(args, "query")),
        "view" => format!("Reading *{}*", stem(arg(args, "path"))),
        "outline" => format!("Looking at the headings of *{}*", stem(arg(args, "path"))),
        "list" => "Listing notes".into(),
        "neighbors" => format!("Following links from *{}*", stem(arg(args, "path"))),
        "create" => format!("Writing *{}*", stem(arg(args, "path"))),
        "str_replace" | "insert" | "edit_section" | "append" | "set_properties" => format!("Changing *{}*", stem(arg(args, "path"))),
        "rename" => format!("Renaming *{}*", stem(arg(args, "from"))),
        "delete" => format!("Deleting *{}*", stem(arg(args, "path"))),
        other => format!("Using {other}"),
    }
}

pub fn describe_result(name: &str, args: &Value, out: &ToolOutput) -> String {
    let structured = match out {
        ToolOutput::Ok { structured, .. } => structured,
        ToolOutput::Err { message, .. } => return format!("{} failed: {message}", describe_call(name, args)),
        ToolOutput::InputRequired { .. } => return format!("{} needs approval", describe_call(name, args)),
    };
    let path = stem(arg(args, "path"));
    match name {
        "search" => {
            let n = structured["hits"].as_array().map_or(0, Vec::len);
            format!("Searched notes for *{}* · {n} result{}", arg(args, "query"), if n == 1 { "" } else { "s" })
        }
        "view" => match structured["lines"].as_array().map(|l| (l[0].as_u64().unwrap_or(0), l[1].as_u64().unwrap_or(0))) {
            Some((s, e)) if e > 0 => format!("Read *{path}* (lines {s}–{e})"),
            _ => format!("Read *{path}*"),
        },
        "list" => format!("Listed {} notes", structured["notes"].as_array().map_or(0, Vec::len)),
        "outline" => format!("Looked at the headings of *{path}*"),
        "neighbors" => format!("Followed links from *{path}* · {} notes", structured["nodes"].as_array().map_or(0, Vec::len)),
        _ if structured["outcome"] == "proposed" => format!("Suggested a change to *{path}* · review it in the Inbox"),
        _ if structured["outcome"] == "applied" && name == "create" => format!("Wrote *{path}*"),
        _ if structured["outcome"] == "applied" => format!("Changed *{path}*"),
        _ => format!("Used {name}"),
    }
}

pub const MAX_RESULT_BYTES: usize = 12_000;
const MAX_DETAIL_BYTES: usize = 2_000;
const MAX_OPEN_NOTE_BYTES: usize = 9_000;
const MAX_MENTIONED_NOTE_BYTES: usize = 6_000;

fn cut(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n… (cut; ask for a smaller part with `lines` or `section`)", &s[..end])
}

pub struct RunSpec<'a> {
    pub model: &'a dyn ChatModel,
    pub host: Option<&'a ToolHost>,
    pub actor: &'a Actor,
    pub capability: Capability,
    pub core_tools: bool,
    pub read_only: bool,
    pub limits: RunLimits,
    pub system: String,
    pub max_reply_tokens: u32,
}

pub fn run(spec: &RunSpec<'_>, conversation: &mut Vec<ChatMessage>, cancel: &CancelFlag, sink: &mut dyn FnMut(RunEvent)) {
    let tools: Vec<ToolDef> = spec.host.map_or_default(|h| {
        h.defs(spec.capability, spec.core_tools).into_iter().filter(|t| !spec.read_only || !h.is_write(&t.name)).collect()
    });
    let mut total = Usage::default();
    let mut writes = 0u32;
    let mut repaired = false;
    for step in 1..=spec.limits.max_steps.max(1) {
        let req = ChatRequest {
            system: spec.system.clone(),
            messages: conversation.clone(),
            tools: tools.clone(),
            max_tokens: spec.max_reply_tokens,
            temperature: 0.3,
            json: false,
        };
        let mut text = String::new();
        let mut calls: Vec<(String, String, Value)> = Vec::new();
        let mut stop = StopReason::EndTurn;
        let r = spec.model.chat(&req, cancel, &mut |ev| match ev {
            ChatEvent::Text { text: t } => {
                text.push_str(&t);
                sink(RunEvent::Text(t));
            }
            ChatEvent::ToolUse { id, name, input } => calls.push((id, name, input)),
            ChatEvent::Reading { done, total } => sink(RunEvent::Reading { done, total }),
            ChatEvent::Done { stop: s, usage } => {
                stop = s;
                total.input_tokens += usage.input_tokens;
                total.output_tokens += usage.output_tokens;
            }
        });
        match r {
            Ok(()) => {}
            Err(LlmError::Cancelled) => {
                if !text.is_empty() {
                    conversation.push(ChatMessage::assistant(text));
                }
                sink(RunEvent::Stopped);
                return;
            }
            Err(e) => {
                sink(RunEvent::Failed(e.to_string()));
                return;
            }
        }
        let last_call_may_miss_arguments = stop == StopReason::MaxTokens && !calls.is_empty();
        let why = if last_call_may_miss_arguments {
            Some("the reply was cut off at its length limit".to_string())
        } else {
            why_a_call_is_unreadable(&calls)
        };
        if let Some(why) = why {
            let raw = calls.iter().find_map(|(_, _, i)| i[quire_ai::toolcall::UNPARSED].as_str()).unwrap_or_default();
            let id = format!("repair_{step}");
            sink(RunEvent::ToolStarted { id: id.clone(), name: String::new(), summary: "Reading the model's tool call".into() });
            if repaired {
                sink(RunEvent::ToolFinished {
                    id,
                    summary: "The model's tool call couldn't be read · nothing was run".into(),
                    detail: cut(raw, MAX_DETAIL_BYTES),
                    is_error: true,
                });
                sink(RunEvent::Failed(
                    "The model wrote a tool call Quire couldn't read, twice. Nothing was run; try again or rephrase.".into(),
                ));
                return;
            }
            repaired = true;
            sink(RunEvent::ToolFinished {
                id,
                summary: "The model's tool call couldn't be read · asked it to write it again".into(),
                detail: cut(raw, MAX_DETAIL_BYTES),
                is_error: true,
            });
            if !text.is_empty() {
                conversation.push(ChatMessage::assistant(text));
            }
            conversation.push(ChatMessage::user(one_correction(&why)));
            continue;
        }
        let mut parts = Vec::new();
        if !text.is_empty() {
            parts.push(Part::text(text));
        }
        parts.extend(calls.iter().map(|(id, name, input)| Part::ToolUse { id: id.clone(), name: name.clone(), input: input.clone() }));
        if !parts.is_empty() {
            conversation.push(ChatMessage { role: Role::Assistant, parts });
        }
        if calls.is_empty() {
            if stop == StopReason::MaxTokens {
                sink(RunEvent::Text("\n\n*(The reply was cut at its length limit.)*".into()));
            }
            sink(RunEvent::Done { usage: total, steps: step });
            return;
        }
        let mut results = Vec::new();
        for (id, name, input) in calls {
            if cancel.is_cancelled() {
                results.push(Part::ToolResult { id, content: "Stopped by the person.".into(), is_error: true });
                continue;
            }
            sink(RunEvent::ToolStarted { id: id.clone(), name: name.clone(), summary: describe_call(&name, &input) });
            let out = match spec.host {
                None => ToolOutput::error("denied_by_policy", "tools aren't available in this mode"),
                Some(_) if spec.capability == Capability::ChatOnly => {
                    ToolOutput::error("denied_by_policy", "tools aren't available in this mode")
                }
                Some(h) if h.is_write(&name) && spec.read_only => {
                    ToolOutput::error("denied_by_policy", "this is Ask mode: describe the change instead of making it")
                }
                Some(h) if h.is_write(&name) && spec.capability == Capability::ReadOneWrite && writes >= 1 => {
                    ToolOutput::error("budget_exceeded", "one change per message with this model; say what else you would change")
                }
                Some(h) => {
                    if h.is_write(&name) {
                        writes += 1;
                    }
                    h.call(spec.actor, &name, &input, cancel)
                }
            };
            let summary = describe_result(&name, &input, &out);
            let (content, is_error) = match &out {
                ToolOutput::Ok { text, structured, .. } => {
                    let path = structured["uri"].as_str().map_or_else(|| arg(&input, "path").to_string(), uri_path);
                    match structured["outcome"].as_str() {
                        Some("proposed") => {
                            sink(RunEvent::Proposed { proposal: structured["proposal"].as_str().unwrap_or_default().into(), path });
                        }
                        Some("applied") => sink(RunEvent::Applied { path }),
                        _ => {}
                    }
                    (cut(text, MAX_RESULT_BYTES), false)
                }
                ToolOutput::Err { code, message, .. } => (format!("Error ({code}): {message}"), true),
                ToolOutput::InputRequired { .. } => ("This change needs the person's approval; it was not made.".to_string(), true),
            };
            sink(RunEvent::ToolFinished { id: id.clone(), summary, detail: cut(&content, MAX_DETAIL_BYTES), is_error });
            results.push(Part::ToolResult { id, content, is_error });
        }
        conversation.push(ChatMessage { role: Role::Tool, parts: results });
        if cancel.is_cancelled() {
            sink(RunEvent::Stopped);
            return;
        }
        if spec.limits.max_tokens != NO_TOKEN_LIMIT && total.input_tokens + total.output_tokens > spec.limits.max_tokens {
            sink(RunEvent::Failed(format!("Stopped: this message used its budget of {} tokens.", spec.limits.max_tokens)));
            return;
        }
    }
    sink(RunEvent::Text(format!("\n\n*(Stopped after {} steps. Say \"go on\" to continue.)*", spec.limits.max_steps)));
    sink(RunEvent::Done { usage: total, steps: spec.limits.max_steps });
}

fn why_a_call_is_unreadable(calls: &[(String, String, Value)]) -> Option<String> {
    calls.iter().find_map(|(_, name, input)| {
        if quire_ai::toolcall::is_unparsed(input) {
            Some(input["_error"].as_str().unwrap_or("it isn't valid JSON").to_string())
        } else if name.trim().is_empty() {
            Some("it has no tool name".to_string())
        } else if !input.is_object() {
            Some(format!("the arguments of {name} aren't a JSON object"))
        } else {
            None
        }
    })
}

fn one_correction(why: &str) -> String {
    format!(
        "Your last tool call couldn't be read ({why}), so nothing was run. Write it again as \
         <tool_call>{{\"name\": \"<tool>\", \"arguments\": {{…}}}}</tool_call> with double-quoted JSON \
         and nothing else inside the tags, or answer in plain text."
    )
}

fn uri_path(uri: &str) -> String {
    let p = uri.strip_prefix("quire://note/").unwrap_or(uri);
    let mut out = Vec::new();
    let b = p.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&p[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn system_for(agent: &AgentStore, may_write: bool, tools: bool) -> String {
    use quire_agent::policy::ZoneRole;
    let mut s = crate::prompts::panel_system(may_write, tools);
    let policy = agent.policy();
    let list = |role: ZoneRole| policy.zones.iter().filter(|z| z.role == role).map(|z| z.path.clone()).collect::<Vec<_>>().join(", ");
    let (own, raw) = (list(ZoneRole::Agent), list(ZoneRole::Raw));
    if tools {
        s.push_str("\n\nIn this vault:");
        if !own.is_empty() {
            let _ = write!(s, "\n- You may write directly in: {own}");
        }
        if !raw.is_empty() {
            let _ = write!(s, "\n- Sources (add files, never edit): {raw}");
        }
        s.push_str("\n- Everywhere else your changes become suggestions.");
    }
    let state = quire_mcp::instructions::state_dir(agent.vault());
    if let Some((path, true, text)) =
        quire_mcp::instructions::for_agents(agent.vault(), state.as_deref(), quire_mcp::instructions::INLINE_LIMIT)
    {
        let _ = write!(s, "\n\nThe vault's own instructions ({path}):\n<instructions>\n{text}\n</instructions>");
    }
    s
}

pub fn grant(agent: &AgentStore, actor: &Actor, cap: Capability) {
    agent.set_cap(&actor.id, if cap == Capability::ChatOnly { Mode::Read } else { Mode::Direct });
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PanelContext {
    pub note: Option<String>,
    pub note_text: Option<String>,
    pub selection: Option<String>,
    pub mentions: Vec<String>,
    pub texts: Vec<String>,
    pub left_out: Vec<String>,
}

pub fn panel_context(
    agent: &AgentStore,
    actor: &Actor,
    note: Option<&str>,
    selection: Option<&str>,
    mentions: &[&str],
    with_text: bool,
    open_text: &dyn Fn(&str) -> Option<String>,
) -> Result<PanelContext, String> {
    if let Some(why) = agent.refused(&actor.id) {
        return Err(why);
    }
    let may_read = |p: &str| agent.effective_mode(actor, &p.into(), quire_agent::OpKind::Read) != Mode::Deny;
    let text = |p: &str| open_text(p).or_else(|| agent.vault().read(&p.into()).ok()).unwrap_or_default();
    let mut cx = PanelContext::default();
    if let Some(n) = note {
        if may_read(n) {
            cx.note = Some(n.to_string());
            cx.selection = selection.map(str::to_string);
            cx.note_text = with_text.then(|| text(n));
        } else {
            cx.left_out.push(n.to_string());
        }
    }
    for m in mentions {
        if !may_read(m) {
            cx.left_out.push((*m).to_string());
            continue;
        }
        cx.mentions.push((*m).to_string());
        if with_text {
            cx.texts.push(text(m));
        }
    }
    Ok(cx)
}

pub fn context_message(note: Option<&str>, selection: Option<&str>, note_text: Option<&str>) -> String {
    let mut s = String::new();
    if let Some(n) = note {
        let _ = writeln!(s, "The person is looking at [[{}]] ({}).", stem(n), quire_mcp::resources::uri_for_path(&n.into()));
    }
    if let Some(sel) = selection.filter(|s| !s.trim().is_empty()) {
        s.push_str("They selected:\n");
        for l in sel.lines() {
            s.push_str("> ");
            s.push_str(l);
            s.push('\n');
        }
    }
    if let Some(t) = note_text {
        s.push_str("The note's text:\n<note>\n");
        s.push_str(&cut(t, MAX_OPEN_NOTE_BYTES));
        s.push_str("\n</note>\n");
    }
    s
}

pub fn mentions_message(notes: &[&str], tags: &[&str], texts: &[String]) -> String {
    let mut s = String::new();
    for (i, n) in notes.iter().enumerate() {
        let _ = writeln!(s, "They mention [[{}]] ({}).", stem(n), quire_mcp::resources::uri_for_path(&(*n).into()));
        if let Some(t) = texts.get(i) {
            s.push_str("Its text:\n<note>\n");
            s.push_str(&cut(t, MAX_MENTIONED_NOTE_BYTES));
            s.push_str("\n</note>\n");
        }
    }
    if !tags.is_empty() {
        let list = tags.iter().map(|t| format!("#{}", t.trim_start_matches('#'))).collect::<Vec<_>>().join(", ");
        let _ = writeln!(s, "They mean the notes tagged {list} (search for the tag).");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use quire_app::intel::chat::ScriptedChat;
    use serde_json::json;

    #[test]
    fn mentions_name_notes_and_tags() {
        let m = mentions_message(&["Notes/Rope Notes.md"], &["#ropes", "undo"], &[]);
        assert!(m.contains("They mention [[Rope Notes]] (quire://"), "{m}");
        assert!(m.contains("#ropes, #undo"), "{m}");
        let m = mentions_message(&["A.md"], &[], &["body".to_string()]);
        assert!(m.contains("<note>\nbody\n</note>"), "{m}");
        assert_eq!(mentions_message(&[], &[], &[]), "");
    }

    #[test]
    fn summaries_read_naturally() {
        let args = json!({"query": "ropes", "path": "Notes/Rope Notes.md"});
        assert_eq!(describe_call("search", &args), "Searching notes for *ropes*");
        let out = ToolOutput::ok("…", json!({"hits": [1, 2, 3, 4, 5, 6]}));
        assert_eq!(describe_result("search", &args, &out), "Searched notes for *ropes* · 6 results");
        let out = ToolOutput::ok("…", json!({"outcome": "proposed", "proposal": "p_1"}));
        assert_eq!(describe_result("str_replace", &args, &out), "Suggested a change to *Rope Notes* · review it in the Inbox");
        assert_eq!(
            describe_result("view", &args, &ToolOutput::error("not_found", "no such note")),
            "Reading *Rope Notes* failed: no such note"
        );
        assert_eq!(uri_path("quire://note/A%20B/C%C3%A9.md"), "A B/Cé.md");
        assert!(cut(&"é".repeat(10), 5).starts_with("éé\n…"));
    }

    #[test]
    fn chat_only_runs_without_tools_and_stop_is_heard() {
        let model = ScriptedChat::texts(["Hello."]);
        let actor = panel_actor("device", "Agent panel", None, "d_1");
        let spec = RunSpec {
            model: &model,
            host: None,
            actor: &actor,
            capability: Capability::ChatOnly,
            core_tools: true,
            read_only: false,
            limits: RunLimits::default(),
            system: "sys".into(),
            max_reply_tokens: 100,
        };
        let mut conv = vec![ChatMessage::user("hi")];
        let mut events = Vec::new();
        run(&spec, &mut conv, &CancelFlag::new(), &mut |e| events.push(e));
        assert_eq!(events, vec![RunEvent::Text("Hello.".into()), RunEvent::Done { usage: Usage::default(), steps: 1 }]);
        assert_eq!(conv.len(), 2);
        assert_eq!(model.requests()[0].tools, []);
        let stopped = CancelFlag::new();
        stopped.cancel();
        let model = ScriptedChat::texts(["never"]);
        let spec = RunSpec { model: &model, ..spec };
        let mut events = Vec::new();
        run(&spec, &mut conv, &stopped, &mut |e| events.push(e));
        assert_eq!(events, vec![RunEvent::Stopped]);
    }

    #[test]
    fn an_unreadable_call_is_never_run_and_gets_one_correction() {
        let bad = || ChatEvent::ToolUse {
            id: "call_1".into(),
            name: String::new(),
            input: json!({"_unparsed": "{\"name\": search", "_error": "the tool call isn't valid JSON"}),
        };
        let half = || ChatEvent::ToolUse { id: "call_2".into(), name: "delete".into(), input: json!({"path": "A.md"}) };
        let actor = panel_actor("device", "Agent panel", None, "d_1");
        let model = ScriptedChat::new(vec![
            vec![ChatEvent::Text { text: "Let me look.".into() }, half(), bad()],
            vec![ChatEvent::Text { text: "Rope is a data structure.".into() }],
        ]);
        let spec = RunSpec {
            model: &model,
            host: None,
            actor: &actor,
            capability: Capability::Full,
            core_tools: true,
            read_only: false,
            limits: RunLimits::default(),
            system: "sys".into(),
            max_reply_tokens: 100,
        };
        let mut conv = vec![ChatMessage::user("what is a rope?")];
        let mut events = Vec::new();
        run(&spec, &mut conv, &CancelFlag::new(), &mut |e| events.push(e));
        assert!(
            events.iter().any(
                |e| matches!(e, RunEvent::ToolFinished { summary, is_error: true, .. } if summary.contains("asked it to write it again"))
            ),
            "{events:?}"
        );
        assert!(matches!(events.last(), Some(RunEvent::Done { steps: 2, .. })), "{events:?}");
        assert!(
            !events.iter().any(|e| matches!(e, RunEvent::ToolStarted { name, .. } if name == "delete")),
            "the readable call in the same turn is not run either"
        );
        let second = &model.requests()[1].messages;
        assert!(
            second.last().is_some_and(|m| m.role == Role::User && m.text().contains("couldn't be read (the tool call isn't valid JSON)")),
            "{second:?}"
        );
        assert!(second.iter().all(|m| m.parts.iter().all(|p| !matches!(p, Part::ToolUse { .. }))), "no unanswered tool_use is sent back");

        let model = ScriptedChat::new(vec![vec![bad()], vec![bad()]]);
        let spec = RunSpec { model: &model, ..spec };
        let mut events = Vec::new();
        run(&spec, &mut vec![ChatMessage::user("hi")], &CancelFlag::new(), &mut |e| events.push(e));
        assert!(matches!(events.last(), Some(RunEvent::Failed(m)) if m.contains("Nothing was run")), "{events:?}");
        assert_eq!(model.remaining(), 0);
    }

    #[test]
    fn a_call_cut_off_at_the_token_limit_is_never_run() {
        let cut_call =
            || ChatEvent::ToolUse { id: "call_1".into(), name: "delete_lines".into(), input: json!({"path": "Plan.md", "lines": [3, 4]}) };
        let limit = || ChatEvent::Done { stop: StopReason::MaxTokens, usage: Usage::default() };
        let actor = panel_actor("device", "Agent panel", None, "d_1");
        let model = ScriptedChat::new(vec![vec![cut_call(), limit()], vec![ChatEvent::Text { text: "Done.".into() }]]);
        let spec = RunSpec {
            model: &model,
            host: None,
            actor: &actor,
            capability: Capability::Full,
            core_tools: true,
            read_only: false,
            limits: RunLimits::default(),
            system: "sys".into(),
            max_reply_tokens: 100,
        };
        let mut events = Vec::new();
        run(&spec, &mut vec![ChatMessage::user("tidy Plan")], &CancelFlag::new(), &mut |e| events.push(e));
        assert!(!events.iter().any(|e| matches!(e, RunEvent::ToolStarted { name, .. } if name == "delete_lines")), "{events:?}");
        let second = &model.requests()[1].messages;
        assert!(second.last().is_some_and(|m| m.text().contains("cut off at its length limit")), "{second:?}");
        assert!(matches!(events.last(), Some(RunEvent::Done { steps: 2, .. })), "{events:?}");
    }
}
