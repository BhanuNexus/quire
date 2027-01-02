// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

mod caller;
mod freshness;

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use quire_agent::{Actor, AgentStore, ClientInfo, Clock, DeviceInfo, Mode, SourcesRead, SystemClock};
use quire_app::index::IndexService;
use quire_app::intel::chat::{CancelFlag, ChatModel};
use quire_app::pdf_state::PdfIndexing;
use quire_app::vault::{ContentHash, Vault, VaultEvent, VaultWatcher};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::instructions;
use crate::mrtr::Sealer;
use crate::protocol::{self, Era, LEGACY, MODERN, SUPPORTED, code};
use crate::resources::{self, PromptDef, ReadCx, ReadError};
use crate::served::ServedCache;
use crate::subs::{Filter, Sink, Subscriptions, UriVisibility};
use crate::tokens::TokenGrant;
use crate::tools::{CallExt, Grant, ToolCx, ToolOutput, ToolRegistry};

pub use caller::client_actor_id;
use caller::{ReportedName, client_info};

const TOOLS_TTL_MS: u64 = 300_000;
const DISCOVER_TTL_MS: u64 = 60_000;
const PUMP_EVERY: Duration = Duration::from_millis(150);
const POLICY_CHECKED_EVERY_TICKS: u32 = 12;
const EPOCH_NEVER_BOUND: u64 = u64::MAX;

#[derive(Clone)]
pub struct ServerConfig {
    pub allow_write: bool,
    pub read_only: bool,
    pub client_key: Option<String>,
    pub allow_private_urls: bool,
    pub chat: Option<Arc<dyn ChatModel>>,
    pub prompts: Vec<PromptDef>,
    pub state_dir: Option<PathBuf>,
    pub device: Option<DeviceInfo>,
    pub clock: Arc<dyn Clock>,
    pub index_cache: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            allow_write: false,
            read_only: false,
            client_key: None,
            allow_private_urls: false,
            chat: None,
            prompts: Vec::new(),
            state_dir: None,
            device: None,
            clock: Arc::new(SystemClock),
            index_cache: true,
        }
    }
}

impl std::fmt::Debug for ServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerConfig").field("allow_write", &self.allow_write).field("client_key", &self.client_key).finish_non_exhaustive()
    }
}

#[derive(Clone, Default)]
pub struct LocalSession {
    pub allow_write: bool,
    pub client_key: Option<String>,
    pub chat: Option<Arc<dyn ChatModel>>,
}

impl LocalSession {
    fn actor_id(&self) -> Option<String> {
        self.client_key.as_deref().map(|key| client_actor_id(key).unwrap_or_else(|_| format!("mcp:{key}")))
    }
}

impl std::fmt::Debug for LocalSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalSession").field("allow_write", &self.allow_write).field("client_key", &self.client_key).finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
enum FirstReport {
    #[default]
    NotYet,
    Nameless,
    Named(ClientInfo),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionMemory {
    first_report: FirstReport,
    sources_read: SourcesRead,
}

#[derive(Debug, Clone)]
pub enum Principal {
    Local(Arc<LocalSession>),
    Token(TokenGrant),
}

#[derive(Debug, Clone)]
pub struct Conn {
    pub id: u64,
    pub principal: Principal,
    pub legacy: Option<String>,
    pub client: Option<ClientInfo>,
    pub client_caps: Value,
    pub http_version: Option<String>,
    pub http: bool,
}

impl Conn {
    pub fn local(id: u64, session: LocalSession) -> Self {
        Self {
            id,
            principal: Principal::Local(Arc::new(session)),
            legacy: None,
            client: None,
            client_caps: Value::Null,
            http_version: None,
            http: false,
        }
    }

    pub const fn http(id: u64, grant: TokenGrant, header_version: Option<String>) -> Self {
        Self {
            id,
            principal: Principal::Token(grant),
            legacy: None,
            client: None,
            client_caps: Value::Null,
            http_version: header_version,
            http: true,
        }
    }
}

#[derive(Debug)]
pub enum Reply {
    None,
    Response(Value),
    Initialized { response: Value, version: String, client: Option<ClientInfo>, caps: Value },
    Listen { id: Value, filter: Filter, sees: UriVisibility },
    Subscribe { response: Value, uri: String, subscribe: bool, sees: UriVisibility },
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct StoreKey {
    local_conn: Option<u64>,
    actor: String,
    cap: Option<Mode>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IndexOwner {
    Server,
    Workspace,
}

pub(crate) struct Core {
    vault: Vault,
    index: Arc<IndexService>,
    watcher: Mutex<Option<VaultWatcher>>,
    registry: ToolRegistry,
    pub(crate) served: ServedCache,
    pub(crate) subs: Subscriptions,
    config: ServerConfig,
    device: DeviceInfo,
    stores: Mutex<HashMap<StoreKey, AgentStore>>,
    earlier_sources: Mutex<HashMap<u64, SourcesRead>>,
    sealer: Sealer,
    policy_hash: Mutex<Option<ContentHash>>,
    stdio_clients: Mutex<HashMap<u64, Option<ClientInfo>>>,
    pub(crate) pdf_indexing: Arc<PdfIndexing>,
    shared_index_folder: Option<PathBuf>,
}

pub const VAULT_OPENING: &str = "Quire is still opening the vault, so there is nothing to answer from yet. Try again in a moment.";

pub const VAULT_SWITCHING: &str = "Quire is switching to another vault, so this connection has nothing to answer from. Connect again when Quire has the vault open: its MCP server restarts for that vault.";

#[derive(Clone)]
pub struct Server {
    pub(crate) core: Arc<Core>,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Server")
    }
}

impl Server {
    pub fn refusal(&self) -> Option<String> {
        self.core.refusal(&self.own_session())
    }

    pub fn refusal_for(&self, session: &LocalSession) -> Option<String> {
        self.core.refusal(session)
    }

    fn own_session(&self) -> LocalSession {
        let config = &self.core.config;
        LocalSession { allow_write: config.allow_write, client_key: config.client_key.clone(), chat: config.chat.clone() }
    }

    pub fn local_conn(&self) -> Conn {
        Conn::local(self.new_conn(), self.own_session())
    }

    pub fn open(root: &str, allow_write: bool) -> Result<Self, String> {
        Self::open_with(root, ServerConfig { allow_write, ..ServerConfig::default() })
    }

    pub fn open_with(root: &str, mut config: ServerConfig) -> Result<Self, String> {
        crate::require_folder(Path::new(root))?;
        let vault = quire_app::secure_state::open_vault(Path::new(root))?;
        let watcher = VaultWatcher::start(&PathBuf::from(root).canonicalize().map_err(|e| e.to_string())?).ok();
        if config.state_dir.is_none() {
            config.state_dir = instructions::state_dir(&vault);
        }
        let index = IndexService::spawn();
        if config.index_cache {
            index.load_cached(vault.clone(), quire_app::vault::changes::Manifest::open(&vault));
        } else {
            index.load(vault.clone());
        }
        index.flush();
        Ok(Self::with_index(vault, watcher, config, Arc::new(index), IndexOwner::Server))
    }

    pub fn with_vault(vault: Vault, watcher: Option<VaultWatcher>, allow_write: bool) -> Self {
        Self::with_config(vault, watcher, ServerConfig { allow_write, ..ServerConfig::default() })
    }

    pub fn with_config(vault: Vault, watcher: Option<VaultWatcher>, config: ServerConfig) -> Self {
        let index = IndexService::spawn();
        index.load(vault.clone());
        index.flush_semantic();
        Self::with_index(vault, watcher, config, Arc::new(index), IndexOwner::Server)
    }

    pub fn with_shared_index(vault: Vault, watcher: Option<VaultWatcher>, config: ServerConfig, index: Arc<IndexService>) -> Self {
        Self::with_index(vault, watcher, config, index, IndexOwner::Workspace)
    }

    fn with_index(vault: Vault, watcher: Option<VaultWatcher>, config: ServerConfig, index: Arc<IndexService>, owner: IndexOwner) -> Self {
        let device = config.device.clone().unwrap_or_else(quire_app::device::this_device);
        let sealer = config.state_dir.as_deref().map_or_else(Sealer::ephemeral, |d| Sealer::load_or_create(&d.join("mrtr.key")));
        let shared_index_folder = (owner == IndexOwner::Workspace).then(|| quire_app::index::vault_folder(&vault).unwrap_or_default());
        let core = Core {
            served: ServedCache::new(vault.clone()),
            vault,
            index,
            watcher: Mutex::new(watcher),
            registry: ToolRegistry::standard(),
            subs: Subscriptions::default(),
            config,
            device,
            stores: Mutex::new(HashMap::new()),
            earlier_sources: Mutex::new(HashMap::new()),
            sealer,
            policy_hash: Mutex::new(None),
            stdio_clients: Mutex::new(HashMap::new()),
            pdf_indexing: Arc::default(),
            shared_index_folder,
        };
        let s = Self { core: Arc::new(core) };
        s.core.policy_changed();
        if owner == IndexOwner::Server {
            s.index_pdfs();
        }
        s
    }

    pub fn pdf_indexing(&self) -> Option<(usize, usize)> {
        self.core.pdf_indexing.in_progress()
    }

    pub fn wait_for_pdfs(&self, timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        while self.pdf_indexing().is_some() {
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    pub fn vault(&self) -> &Vault {
        &self.core.vault
    }

    pub fn index(&self) -> &IndexService {
        &self.core.index
    }

    pub fn config(&self) -> &ServerConfig {
        &self.core.config
    }

    pub fn new_conn(&self) -> u64 {
        self.core.subs.conn()
    }

    pub fn start_pump(&self) {
        let weak: Weak<Core> = Arc::downgrade(&self.core);
        #[expect(
            clippy::let_underscore_must_use,
            reason = "best effort: without the thread, outside edits wait until the vault is read again"
        )]
        let _ = std::thread::Builder::new().name("mcp-pump".into()).spawn(move || {
            let mut ticks = 0u32;
            while let Some(core) = weak.upgrade() {
                core.refresh();
                core.subs.flush(Instant::now());
                ticks = ticks.wrapping_add(1);
                if ticks.is_multiple_of(POLICY_CHECKED_EVERY_TICKS) && core.policy_changed() {
                    core.subs.tools_changed();
                }
                drop(core);
                std::thread::sleep(PUMP_EVERY);
            }
        });
    }

    pub fn listen(&self, conn: u64, id: Value, filter: &Filter, sink: Sink, sees: UriVisibility) -> u64 {
        self.core.subs.listen(conn, id, filter, sink, sees)
    }

    pub fn subscribe_legacy(&self, conn: u64, uri: &str, subscribe: bool, sink: Sink, sees: UriVisibility) {
        if subscribe {
            self.core.subs.subscribe_legacy(conn, uri, sink, sees);
        } else {
            self.core.subs.unsubscribe_legacy(conn, uri);
        }
    }

    pub fn cancel_listen(&self, conn: u64, id: &Value) -> bool {
        self.core.subs.cancel(conn, id)
    }

    pub fn tool_access(&self, name: &str) -> Option<crate::tools::Access> {
        self.core.registry.get(name).map(|t| t.spec().access)
    }

    pub fn close_conn(&self, conn: u64) {
        self.core.subs.close_conn(conn);
        self.core.forget_conn(conn);
    }

    pub fn memory_of(&self, conn: u64) -> SessionMemory {
        self.core.memory_of(conn)
    }

    pub fn carry_on_from(&self, conn: u64, earlier: SessionMemory) {
        self.core.carry_on_from(conn, earlier);
    }

    pub fn remove_subscription(&self, handle: u64) {
        self.core.subs.remove(handle);
    }

    pub fn vault_events(&self, events: Vec<VaultEvent>) {
        self.core.take_events(events);
    }

    pub fn handle(&self, msg: &Value, conn: &Conn, cancel: &CancelFlag) -> Reply {
        self.core.handle(msg, conn, cancel)
    }

    pub fn call_once(&self, caller: &str, tool: &str, arguments: &Value) -> Result<Value, String> {
        let request = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {
                "name": tool, "arguments": arguments,
                "_meta": { protocol::META_VERSION: MODERN, protocol::META_CLIENT_INFO: { "name": caller, "version": env!("CARGO_PKG_VERSION") } },
            },
        });
        match self.handle(&request, &self.local_conn(), &CancelFlag::new()) {
            Reply::Response(mut response) if response["result"].is_object() => Ok(response["result"].take()),
            Reply::Response(response) => Err(response["error"]["message"].as_str().unwrap_or("the call was refused").to_string()),
            _ => Err("the call got no answer".into()),
        }
    }

    pub fn serve(&self, input: impl std::io::BufRead, output: impl std::io::Write + Send) -> std::io::Result<()> {
        crate::stdio::serve(self, self.local_conn(), input, output)
    }
}

fn rpc_error(id: Value, err: Value) -> Value {
    let mut m = serde_json::Map::new();
    m.insert("jsonrpc".into(), "2.0".into());
    m.insert("id".into(), id);
    m.insert("error".into(), err);
    Value::Object(m)
}

fn rpc_result(id: Value, result: Value) -> Value {
    let mut m = serde_json::Map::new();
    m.insert("jsonrpc".into(), "2.0".into());
    m.insert("id".into(), id);
    m.insert("result".into(), result);
    Value::Object(m)
}

impl Core {
    fn instructions(&self, conn: &Conn, params: &Value) -> String {
        let grant = self.grant(conn);
        let actor = self.actor_as(conn, params, ReportedName::OnlyForThisRequest);
        let store = self.store(conn, &actor);
        let n = self.visible_notes(&store, &actor);
        let mode = if grant.write {
            "; you may write: directly in agent zones (wiki/), and elsewhere as suggestions the person reviews in Quire; every change is kept in version history"
        } else {
            "; read-only"
        };
        let mut s = format!("Tools for the user's Quire notes vault ({n} notes){mode}. Cite notes as [[Note]] when you use them.");
        if let Some((path, _, text)) = instructions::for_agents(&self.vault, self.config.state_dir.as_deref(), instructions::INLINE_LIMIT) {
            write!(s, "\n\nVault instructions ({path}):\n{text}").expect("a String takes any text");
        }
        s
    }

    fn capabilities() -> Value {
        json!({
            "tools": { "listChanged": true },
            "resources": { "subscribe": true, "listChanged": true },
            "prompts": { "listChanged": false },
        })
    }

    fn handle(&self, msg: &Value, conn: &Conn, cancel: &CancelFlag) -> Reply {
        let Some(root) = &self.shared_index_folder else { return self.handle_bound(msg, conn, cancel) };
        let id = msg.get("id").cloned();
        let epoch = self.index.bound_to(root);
        let reply = if epoch.is_some() { self.handle_bound(msg, conn, cancel) } else { Reply::None };
        if epoch.is_some_and(|e| self.index.still_bound(e)) {
            return reply;
        }
        let Some(id) = id else { return Reply::None };
        let method = msg.get("method").and_then(Value::as_str).unwrap_or_default();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let era = (method == "tools/call").then(|| Self::era(method, &params, conn).ok()).flatten();
        let (code_name, message) =
            if self.index.has_held_a_vault() { ("vault_switching", VAULT_SWITCHING) } else { ("vault_opening", VAULT_OPENING) };
        Reply::Response(match era {
            Some(era) => json!({"jsonrpc": "2.0", "id": id, "result": tool_result(&era, ToolOutput::error(code_name, message))}),
            None => rpc_error(id, protocol::error(code::INTERNAL, message)),
        })
    }

    fn handle_bound(&self, msg: &Value, conn: &Conn, cancel: &CancelFlag) -> Reply {
        let Some(obj) = msg.as_object() else {
            return Reply::Response(rpc_error(Value::Null, protocol::error(code::INVALID_REQUEST, "not a JSON-RPC message")));
        };
        let id = obj.get("id").cloned();
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            return id.map_or(Reply::None, |id| Reply::Response(rpc_error(id, protocol::error(code::INVALID_REQUEST, "missing method"))));
        };
        let params = obj.get("params").cloned().unwrap_or(Value::Null);
        if method.starts_with("notifications/") {
            return Reply::None;
        }
        let Some(id) = id else { return Reply::None };
        if method == "initialize" {
            return self.initialize(id, &params, conn);
        }
        let era = match Self::era(method, &params, conn) {
            Ok(e) => e,
            Err(e) => return Reply::Response(rpc_error(id, e)),
        };
        match (method, &era) {
            ("subscriptions/listen", Era::Modern) => {
                return Reply::Listen { id, filter: Filter::from_params(&params), sees: self.visibility(conn, &params) };
            }
            ("resources/subscribe" | "resources/unsubscribe", Era::Legacy(_)) => {
                let uri = params.get("uri").and_then(Value::as_str).unwrap_or_default().to_string();
                let sees = self.visibility(conn, &params);
                let subscribe = method == "resources/subscribe";
                if subscribe && !sees.sees(&uri) {
                    return Reply::Response(rpc_error(id, protocol::resource_not_found(&era, &uri)));
                }
                return Reply::Subscribe { response: json!({"jsonrpc": "2.0", "id": id, "result": {}}), uri, subscribe, sees };
            }
            _ => {}
        }
        self.refresh();
        if method != "server/discover" {
            let actor = self.actor(conn, &params);
            if let Some(why) = self.store(conn, &actor).refused(&actor.id) {
                return Reply::Response(rpc_error(id, protocol::error(code::INVALID_REQUEST, &why)));
            }
        }
        let result = self.dispatch(&era, method, &params, conn, cancel);
        Reply::Response(match result {
            Ok(r) => rpc_result(id, if era.is_modern() { protocol::modern_result(r) } else { r }),
            Err(e) => rpc_error(id, e),
        })
    }

    fn initialize(&self, id: Value, params: &Value, conn: &Conn) -> Reply {
        let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or_default();
        let version = if LEGACY.contains(&asked) { asked } else { LEGACY[0] };
        let client = client_info(params.get("clientInfo"));
        let caps = params.get("capabilities").cloned().unwrap_or(Value::Null);
        let mut c = conn.clone();
        c.client.clone_from(&client);
        let result = json!({
            "protocolVersion": version,
            "capabilities": { "tools": { "listChanged": false }, "resources": { "subscribe": !conn.http, "listChanged": false }, "prompts": { "listChanged": false } },
            "serverInfo": { "name": "quire", "version": env!("CARGO_PKG_VERSION") },
            "instructions": self.instructions(&c, params),
        });
        Reply::Initialized { response: rpc_result(id, result), version: version.to_string(), client, caps }
    }

    fn era(method: &str, params: &Value, conn: &Conn) -> Result<Era, Value> {
        if let Some(v) = protocol::requested_version(params) {
            return protocol::era_for(v);
        }
        if conn.http {
            return match conn.http_version.as_deref() {
                Some(MODERN) => Err(protocol::missing_version()),
                Some(v) => protocol::era_for(v),
                None => Ok(Era::Legacy("2025-03-26".into())),
            };
        }
        if let Some(v) = &conn.legacy {
            return Ok(Era::Legacy(v.clone()));
        }
        if method == "server/discover" {
            return Ok(Era::Modern);
        }
        Err(protocol::missing_version())
    }

    fn dispatch(&self, era: &Era, method: &str, params: &Value, conn: &Conn, cancel: &CancelFlag) -> Result<Value, Value> {
        let lists = |mut v: Value, ttl: u64| {
            if era.is_modern() {
                v["ttlMs"] = ttl.into();
                v["cacheScope"] = "private".into();
            }
            v
        };
        match (method, era) {
            ("server/discover", _) => Ok(self.discover(conn, params)),
            ("ping" | "logging/setLevel", Era::Legacy(_)) => Ok(json!({})),
            ("tools/list", _) => Ok(lists(self.tools_list(era, conn), TOOLS_TTL_MS)),
            ("tools/call", _) => Ok(self.tools_call(era, params, conn, cancel)),
            ("resources/list", _) => {
                let actor = self.actor(conn, params);
                let store = self.store(conn, &actor);
                let cx = self.read_cx(&store, &actor);
                resources::list(&cx, params).map(|v| lists(v, resources::RESOURCES_TTL_MS)).map_err(|e| self.read_error(era, "", e))
            }
            ("resources/templates/list", _) => Ok(lists(json!({ "resourceTemplates": resources::templates() }), TOOLS_TTL_MS)),
            ("resources/read", _) => {
                let uri = params.get("uri").and_then(Value::as_str).unwrap_or_default();
                let actor = self.actor(conn, params);
                let store = self.store(conn, &actor);
                let cx = self.read_cx(&store, &actor);
                let out = resources::read(&cx, uri).map_err(|e| self.read_error(era, uri, e))?;
                Ok(lists(out, resources::RESOURCES_TTL_MS))
            }
            ("prompts/list", _) => Ok(lists(resources::prompts_list(&self.config.prompts), TOOLS_TTL_MS)),
            ("prompts/get", _) => resources::prompts_get(&self.config.prompts, params).map_err(|e| self.read_error(era, "", e)),
            _ => Err(json!({ "code": code::METHOD_NOT_FOUND, "message": format!("Method not found: {method}") })),
        }
    }

    fn read_cx<'a>(&'a self, store: &'a AgentStore, actor: &'a Actor) -> ReadCx<'a> {
        ReadCx {
            vault: &self.vault,
            index: &self.index,
            agent: store,
            actor,
            served: &self.served,
            state_dir: self.config.state_dir.as_deref(),
        }
    }

    fn read_error(&self, era: &Era, uri: &str, e: ReadError) -> Value {
        let _ = self;
        match e {
            ReadError::NotFound if uri.is_empty() => protocol::error(code::INVALID_PARAMS, "Not found"),
            ReadError::NotFound => protocol::resource_not_found(era, uri),
            ReadError::BadRequest(m) => protocol::error(code::INVALID_PARAMS, m),
            ReadError::Unreadable(m) => protocol::error(code::INTERNAL, m),
        }
    }

    fn discover(&self, conn: &Conn, params: &Value) -> Value {
        json!({
            "supportedVersions": SUPPORTED,
            "capabilities": Self::capabilities(),
            "serverInfo": protocol::server_info(),
            "instructions": self.instructions(conn, params),
            "ttlMs": DISCOVER_TTL_MS,
            "cacheScope": "private",
        })
    }

    fn tools_list(&self, era: &Era, conn: &Conn) -> Value {
        let tools: Vec<Value> = self
            .registry
            .offered_for(self.grant(conn))
            .map(|t| {
                let s = t.spec();
                let mut v = json!({ "name": s.name, "description": s.description, "inputSchema": s.input_schema });
                if era.structured() {
                    v["title"] = s.title.into();
                    if let Some(o) = &s.output_schema {
                        v["outputSchema"] = o.clone();
                    }
                }
                if era.annotations() {
                    v["annotations"] = s.annotations.to_json();
                }
                v
            })
            .collect();
        json!({ "tools": tools })
    }

    fn denied_message(&self, conn: &Conn, name: &str, access: crate::tools::Access, grant: Grant) -> String {
        use crate::tools::Access;
        let writes = matches!(access, Access::Write | Access::Network);
        match &conn.principal {
            Principal::Local(_) if writes && !grant.write => READ_ONLY.to_string(),
            Principal::Token(_) if writes && self.config.read_only => {
                "This server was started with --read-only, so nothing can be changed through it. The person must restart `quire-cli serve` without --read-only to allow edits or suggestions."
                    .to_string()
            }
            Principal::Token(_) if writes && !grant.write => {
                "This connection can only read. Ask the person for a token with the notes:propose scope (quire-cli mcp token create --name N --scope notes:read,notes:propose, or approve write access when you reconnect), then connect again."
                    .to_string()
            }
            _ => {
                let scope = match access {
                    Access::Ask => "notes:ask",
                    Access::Read => "notes:read",
                    Access::Write | Access::Network => "notes:propose",
                };
                format!("“{name}” needs the {scope} permission, which this connection doesn't have. Call vault_info to see what you may do.")
            }
        }
    }

    fn tools_call(&self, era: &Era, params: &Value, conn: &Conn, cancel: &CancelFlag) -> Value {
        let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
        let args = params.get("arguments").cloned().filter(Value::is_object).unwrap_or_else(|| json!({}));
        let actor = self.actor(conn, params);
        let store = self.store(conn, &actor);
        let grant = self.grant(conn);
        let epoch = self.shared_index_folder.as_ref().map(|r| self.index.bound_to(r).unwrap_or(EPOCH_NEVER_BOUND));
        let cx = ToolCx::new(&self.vault, &self.index, &store, &actor, cancel, grant.write).with_epoch(epoch);
        let ext = CallExt {
            served: &self.served,
            grant,
            approve_in_client: self.approve_in_client(era, &store, &actor, params, conn),
            input_responses: params.get("inputResponses"),
            request_state: params.get("requestState").and_then(Value::as_str),
            sealer: Some(&self.sealer),
            chat: match &conn.principal {
                Principal::Local(session) => session.chat.clone(),
                Principal::Token(_) => self.config.chat.clone(),
            },
            allow_private_urls: self.config.allow_private_urls,
            method: "tools/call",
            state_dir: self.config.state_dir.as_deref(),
            pdf_indexing: self.pdf_indexing.in_progress(),
        };
        let out = match self.registry.get(name) {
            Some(t) if grant.allows(t.spec().access) => crate::tools::call_checked(t, &cx, &ext, &args),
            Some(t) => ToolOutput::error("denied_by_policy", self.denied_message(conn, name, t.spec().access, grant)),
            None => unknown_tool(name),
        };
        tool_result(era, out)
    }
}

const READ_ONLY: &str = "This vault is read-only for AI tools. Start the server with --allow-write to permit edits.";

fn unknown_tool(name: &str) -> ToolOutput {
    ToolOutput::error("not_found", format!("No tool called “{name}”. Call tools/list for the names."))
}

pub fn tool_result(era: &Era, out: ToolOutput) -> Value {
    let structured_ok = era.structured();
    let mut v = match out {
        ToolOutput::Ok { text, structured, links } => {
            let mut content = vec![json!({ "type": "text", "text": text })];
            let mut v = json!({ "isError": false });
            if structured_ok {
                content.extend(
                    links.iter().map(|l| json!({ "type": "resource_link", "uri": l.uri, "name": l.name, "mimeType": l.mime_type })),
                );
                if !structured.is_null() {
                    v["structuredContent"] = structured;
                }
            }
            v["content"] = Value::Array(content);
            v
        }
        ToolOutput::Err { code, message, structured } => {
            let mut v = json!({ "content": [{ "type": "text", "text": message }], "isError": true });
            if structured_ok {
                let mut s = if structured.is_object() { structured } else { json!({}) };
                s["error"] = code.into();
                v["structuredContent"] = s;
            }
            v
        }
        ToolOutput::InputRequired { requests, state } => {
            if !era.is_modern() {
                return json!({ "content": [{ "type": "text", "text": "This change needs approval in Quire." }], "isError": true });
            }
            json!({ "resultType": "input_required", "inputRequests": requests, "requestState": state })
        }
    };
    if era.is_modern() {
        v = protocol::modern_result(v);
    }
    v
}

#[cfg(test)]
mod tests;
