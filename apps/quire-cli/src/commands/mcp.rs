// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fmt::Write as _;
use std::net::IpAddr;

use quire_mcp::consent::ConsentStore;
#[cfg(unix)]
use quire_mcp::shared::{MeetingPoint, Relay};
use quire_mcp::tokens::{Kind, Scopes, TokenStore, parse_expiry};
use quire_mcp::{Server, ServerConfig, ToolRegistry};
use serde_json::{Value, json};

use super::{CliCommand, arg};

const SHARED_SERVER: &str = "shared-server";
#[cfg(unix)]
const SHARED_SERVER_STAYS_FOR: std::time::Duration = std::time::Duration::from_mins(1);

pub(crate) const COMMANDS: &[CliCommand] = &[CliCommand {
    name: "mcp",
    rank: 14,
    usage: "  quire-cli mcp       <vault> [--allow-write] [--client KEY] [--own-server]  MCP server on stdio for AI assistants (read-only by default;
                      with --allow-write, writes follow the vault's agent policy: direct in wiki/, suggestions elsewhere);
                      sessions on one vault share a server in the background, which --own-server turns off for this one
  quire-cli mcp tools [<tool>]                        the tools as JSON: names and what each does, or one with its arguments
  quire-cli mcp call  <vault> <tool> ['{…}' | -] [--text] [--allow-write] [--client KEY]   one tool call, its result as JSON;
                      the arguments are a JSON object, or - to read it from stdin
  quire-cli mcp serve-http <vault> [--port N] [--bind ADDR] [--public-url URL]   MCP over HTTP with sign-in (127.0.0.1:7311)
  quire-cli mcp requests | approve <id> | deny <id>    answer an app's request to connect over HTTP
  quire-cli mcp token create --name N --scope notes:read[,notes:propose,notes:write,notes:ask] [--expires 30d] | list | revoke <name>",
    run,
}];

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    super::flag_value(args, name)
}

fn has(args: &[String], name: &str) -> bool {
    super::has_flag(args, name)
}

fn now() -> i64 {
    quire_app::history_ops::now_ms()
}

fn run(args: &[String]) -> Result<(), String> {
    let first = arg(args, 1)?;
    let a_vault_folder_has_that_name = std::path::Path::new(first).is_dir();
    let sub = matches!(first, SHARED_SERVER | "serve-http" | "approve" | "deny" | "requests" | "token" | "tools" | "call")
        && !a_vault_folder_has_that_name;
    if !sub {
        return stdio(args);
    }
    match first {
        SHARED_SERVER => host_shared_server(args),
        "serve-http" => serve_http(args),
        "tools" => tools(args),
        "call" => call(args),
        "approve" | "deny" => {
            let id = arg(args, 2)?;
            let r = consent()?.decide(id, first == "approve", now())?;
            println!(
                "{} {} ({}) for {}.",
                if first == "approve" { "Approved" } else { "Denied" },
                r.client_name,
                r.client_host,
                r.scopes.join(", ")
            );
            Ok(())
        }
        "requests" => {
            print!("{}", requests(&consent()?, now()));
            Ok(())
        }
        _ => token(args),
    }
}

fn consent() -> Result<ConsentStore, String> {
    ConsentStore::default_store().ok_or_else(|| "no config folder on this system".to_string())
}

fn tokens() -> Result<TokenStore, String> {
    TokenStore::default_store().ok_or_else(|| "no config folder on this system".to_string())
}

fn stdio(args: &[String]) -> Result<(), String> {
    let vault = arg(args, 1)?;
    #[cfg(unix)]
    if let Some(place) = meeting_point(args, vault) {
        return through_the_shared_server(args, vault, place);
    }
    let srv = server_on_this_computer(args, vault)?;
    srv.start_pump();
    let stdin = std::io::stdin();
    srv.serve(stdin.lock(), std::io::stdout()).map_err(|e| e.to_string())
}

#[cfg(unix)]
fn meeting_point(args: &[String], vault: &str) -> Option<MeetingPoint> {
    let needs_its_own = has(args, "--own-server") || has(args, "--allow-private-urls") || super::no_cache();
    let root = std::path::Path::new(vault);
    let would_gain_writing = || has(args, "--allow-write") && !quire_base::fs::can_write_in(root);
    if needs_its_own || would_gain_writing() {
        return None;
    }
    MeetingPoint::of_this_program(root).ok()
}

#[cfg(unix)]
fn through_the_shared_server(args: &[String], vault: &str, place: MeetingPoint) -> Result<(), String> {
    let program = super::this_command_line()?;
    let root = std::path::Path::new(vault).canonicalize().map_err(|e| e.to_string())?;
    let meeting_name = place.name().to_string();
    let relay = Relay {
        place,
        allow_write: has(args, "--allow-write"),
        client_key: client_key(args)?,
        start_server: || start_shared_server(&program, &root, &meeting_name),
        open_own_server: || server_on_this_computer(args, vault),
    };
    relay.run(|| std::io::stdin().lock(), std::io::stdout()).map_err(|e| format!("quire mcp: {e}"))
}

#[cfg(unix)]
fn start_shared_server(program: &std::path::Path, root: &std::path::Path, meeting_name: &str) -> std::io::Result<std::process::Child> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    #[expect(
        clippy::disallowed_methods,
        reason = "Quire's own program, which serves the agent sessions the person started and ends after them"
    )]
    Command::new(program)
        .args(["mcp", SHARED_SERVER])
        .arg(root)
        .arg(meeting_name)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

#[cfg(unix)]
fn host_shared_server(args: &[String]) -> Result<(), String> {
    let vault = arg(args, 2)?;
    let place = MeetingPoint::of_this_program(std::path::Path::new(vault)).map_err(|e| e.to_string())?;
    if place.name() != arg(args, 3)? {
        return Err("quire-cli mcp: this isn't the Quire that asked for a shared server".into());
    }
    let open = || Server::open_with(vault, local_config());
    quire_mcp::shared::host(&place, open, || quire_app::ai::chat_model(&super::load_settings()), SHARED_SERVER_STAYS_FOR)
}

#[cfg(not(unix))]
fn host_shared_server(_: &[String]) -> Result<(), String> {
    Err("quire-cli mcp: each session has its own server on this system".into())
}

fn client_key(args: &[String]) -> Result<Option<String>, String> {
    let key = flag(args, "--client");
    key.map(quire_mcp::server::client_actor_id).transpose()?;
    Ok(key.map(str::to_string))
}

fn local_config() -> ServerConfig {
    ServerConfig { prompts: quire_assistant::prompts::mcp_defs(), index_cache: !super::no_cache(), ..ServerConfig::default() }
}

fn server_on_this_computer(args: &[String], vault: &str) -> Result<Server, String> {
    let cfg = ServerConfig {
        allow_write: has(args, "--allow-write"),
        client_key: client_key(args)?,
        allow_private_urls: has(args, "--allow-private-urls"),
        chat: quire_app::ai::chat_model(&super::load_settings()),
        ..local_config()
    };
    let srv = Server::open_with(vault, cfg)?;
    match srv.refusal() {
        Some(revoked_or_ai_off) => Err(format!("quire mcp: {revoked_or_ai_off}")),
        None => Ok(srv),
    }
}

fn tools(args: &[String]) -> Result<(), String> {
    let registry = ToolRegistry::standard();
    let shown = match args.get(2) {
        None => registry.all().map(|tool| json!({ "name": tool.spec().name, "title": tool.spec().title })).collect(),
        Some(name) => {
            let tool = registry.get(name).ok_or_else(|| super::usage_error(no_such_tool(name)))?;
            let spec = tool.spec();
            json!({
                "name": spec.name, "title": spec.title, "description": spec.description,
                "inputSchema": spec.input_schema, "outputSchema": spec.output_schema,
            })
        }
    };
    println!("{shown:#}");
    Ok(())
}

fn no_such_tool(name: &str) -> String {
    format!("quire-cli mcp: no tool called “{name}”. Run `quire-cli mcp tools` for the names.")
}

fn call(args: &[String]) -> Result<(), String> {
    let (vault, tool) = (arg(args, 2)?, arg(args, 3)?);
    if ToolRegistry::standard().get(tool).is_none() {
        return Err(super::usage_error(no_such_tool(tool)));
    }
    let given = args.get(4).filter(|word| *word == "-" || !word.starts_with("--"));
    let arguments = tool_arguments(given.map(String::as_str), std::io::stdin().lock()).map_err(super::usage_error)?;
    let result = server_on_this_computer(args, vault)?.call_once("quire-cli", tool, &arguments)?;
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    let failed = result["isError"] == true;
    if has(args, "--text") && !failed {
        println!("{text}");
        return Ok(());
    }
    println!("{:#}", as_one_object(&result["structuredContent"], text, failed));
    if failed { Err(format!("{tool}: {text}")) } else { Ok(()) }
}

fn tool_arguments(given: Option<&str>, mut stdin: impl std::io::Read) -> Result<Value, String> {
    let text = match given {
        None => return Ok(json!({})),
        Some("-") => {
            let mut text = String::new();
            stdin.read_to_string(&mut text).map_err(|e| format!("quire-cli mcp: couldn't read the arguments from stdin: {e}"))?;
            text
        }
        Some(text) => text.to_string(),
    };
    match serde_json::from_str(&text) {
        Ok(Value::Object(fields)) => Ok(Value::Object(fields)),
        Ok(_) => Err("quire-cli mcp: the arguments must be one JSON object, such as '{\"query\": \"rope\"}'".into()),
        Err(e) => Err(format!("quire-cli mcp: the arguments aren't JSON: {e}. Put them in single quotes, or use - and stdin.")),
    }
}

fn as_one_object(structured: &Value, text: &str, failed: bool) -> Value {
    match structured {
        Value::Object(fields) if failed => {
            let mut fields = fields.clone();
            fields.insert("message".into(), text.into());
            Value::Object(fields)
        }
        Value::Object(_) => structured.clone(),
        _ => json!({ "text": text }),
    }
}

fn serve_http(args: &[String]) -> Result<(), String> {
    let vault = arg(args, 2)?;
    let port: u16 = flag(args, "--port").map_or(Ok(7311), |p| p.parse().map_err(|_| format!("--port takes a number, not “{p}”")))?;
    let bind: IpAddr = flag(args, "--bind")
        .map_or_else(|| Ok(IpAddr::from([127, 0, 0, 1])), |b| b.parse().map_err(|_| format!("--bind takes an IP address, not “{b}”")))?;
    let mut cfg = quire_mcp::http::HttpConfig::local(port).ok_or("no config folder on this system")?;
    cfg.bind = bind;
    cfg.public_url = flag(args, "--public-url").unwrap_or_default().to_string();
    if !bind.is_loopback() {
        eprintln!(
            "Warning: listening on {bind} lets other computers reach this vault. Every request still needs a token; use HTTPS (a reverse proxy) for anything beyond your own network."
        );
    }
    let srv = Server::open_with(
        vault,
        ServerConfig {
            allow_write: true,
            allow_private_urls: has(args, "--allow-private-urls"),
            prompts: quire_assistant::prompts::mcp_defs(),
            chat: quire_app::ai::chat_model(&super::load_settings()),
            index_cache: !super::no_cache(),
            ..ServerConfig::default()
        },
    )?;
    let http = quire_mcp::http::HttpServer::start(srv, cfg)?;
    let consent = consent()?;
    eprintln!("Quire MCP is listening at {}", http.urls().resource);
    eprintln!("Clients sign in with OAuth (approve them here or in the app), or use a token from `quire-cli mcp token create`.");
    let mut seen = std::collections::HashSet::new();
    #[expect(clippy::infinite_loop, reason = "the server runs until the process is stopped")]
    loop {
        for r in consent.pending(now()) {
            if seen.insert(r.id.clone()) {
                eprintln!(
                    "\n{} (calls itself {}) asks for {}.\n  Its browser page shows the code {}: approve only if it matches.\n  Approve: quire-cli mcp approve {}\n  Deny:    quire-cli mcp deny {}",
                    r.client_host,
                    r.client_name,
                    r.scopes().describe().join("; "),
                    r.verify_code(),
                    r.id,
                    r.id
                );
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

fn requests(store: &ConsentStore, now: i64) -> String {
    let list = store.pending(now);
    if list.is_empty() {
        return "No requests waiting.\n".into();
    }
    let mut s = String::new();
    for r in list {
        let code = if r.verify_code().is_empty() { String::new() } else { format!("  code {}", r.verify_code()) };
        let _ = writeln!(s, "{}  {} (calls itself {}){code}  {}", r.id, r.client_host, r.client_name, r.scopes.join(", "));
    }
    s
}

fn token(args: &[String]) -> Result<(), String> {
    let store = tokens()?;
    match arg(args, 2)? {
        "create" => {
            let name = flag(args, "--name").ok_or("token create needs --name")?;
            let scopes = Scopes::parse(flag(args, "--scope").unwrap_or("notes:read"))?;
            let expires = parse_expiry(flag(args, "--expires").unwrap_or("90d"), now())?;
            let t = store.create_personal(name, scopes, expires, now())?;
            println!("{t}");
            eprintln!(
                "This is the only time the token is shown. Give it to the app as a bearer token; revoke it with `quire-cli mcp token revoke {name}`."
            );
            Ok(())
        }
        "list" => {
            print!("{}", token_list(&store, now()));
            Ok(())
        }
        "revoke" => {
            let n = store.revoke(arg(args, 3)?)?;
            if n == 0 {
                return Err(format!("no token or app named {}", arg(args, 3)?));
            }
            println!("Revoked.");
            Ok(())
        }
        other => Err(super::unknown_subcommand(args, "token command", other)),
    }
}

fn token_list(store: &TokenStore, now: i64) -> String {
    let rows = store.summary(now);
    if rows.is_empty() {
        return "No tokens.\n".into();
    }
    let mut s = String::new();
    for r in rows {
        let (kind, who) = if r.kind == Kind::Personal { ("token", r.name.clone()) } else { ("app", format!("{} ({})", r.name, r.client)) };
        let used = r.last_used.map_or_else(|| "never used".into(), |t| format!("used {}", quire_app::local_time_fmt(t)));
        let exp = r.expires.map_or_else(|| "no expiry".into(), |t| format!("until {}", quire_app::local_time_fmt(t)));
        let _ = writeln!(s, "{kind:<5} {who}  {}  {used}, {exp}", r.scopes.join(","));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_and_requests_are_listed() {
        let dir = tempfile::tempdir().unwrap();
        let st = TokenStore::in_dir(dir.path());
        assert_eq!(token_list(&st, 0), "No tokens.\n");
        st.create_personal("laptop", Scopes::parse("notes:propose").unwrap(), None, 0).unwrap();
        let l = token_list(&st, 1);
        assert!(l.starts_with("token laptop  notes:read,notes:propose  never used, no expiry"), "{l}");
        let c = ConsentStore::in_dir(dir.path());
        assert_eq!(requests(&c, 0), "No requests waiting.\n");
        let id = c.create("https://a.example/c.json", "App", "a.example", "http://127.0.0.1:1/cb", &["notes:read"], "r", 0).unwrap();
        assert!(requests(&c, 1).starts_with(&format!("{id}  a.example (calls itself App)  notes:read")));
    }
}
