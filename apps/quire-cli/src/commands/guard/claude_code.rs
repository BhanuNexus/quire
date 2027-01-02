// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use quire_agent::{Actor, AgentStore, Session, ToolCall, ToolEnd, Via};
use quire_app::vault::NotePath;
use serde::Deserialize;
use serde_json::{Value, json};

use super::shell_command::{Shell, Shown, shown_by};
use super::{by_the_agent_and_maybe_by_you, note_in, removed_of_yours, sentences};

const AGENT: &str = "claude-code";
const LABEL: &str = "Claude Code";
const SETTINGS: &str = ".claude/settings.local.json";
const EVERY_EVENT: [(&str, Option<&str>); 6] = [
    ("SessionStart", None),
    ("PreToolUse", Some(CHANGES_FILES)),
    ("PostToolUse", Some(CHANGES_OR_READS)),
    ("PostToolUseFailure", Some(CHANGES_FILES)),
    ("Stop", None),
    ("SessionEnd", None),
];
const CHANGES_FILES: &str = "Edit|Write|Bash|PowerShell";
const CHANGES_OR_READS: &str = "Edit|Write|Bash|PowerShell|Read|Grep|WebFetch";
const SECONDS_TO_END: u32 = 60;

#[derive(Debug, Deserialize)]
struct Event {
    session_id: String,
    hook_event_name: String,
    #[serde(default)]
    cwd: PathBuf,
    #[serde(default)]
    tool_name: String,
    #[serde(default)]
    tool_use_id: String,
    #[serde(default)]
    tool_input: Value,
    #[serde(default)]
    tool_response: Value,
    duration_ms: Option<i64>,
}

pub(super) fn name_of(agent: &str) -> &str {
    if agent == AGENT { LABEL } else { agent }
}

pub(super) fn answer(store: &AgentStore, input: impl std::io::Read) -> Result<String, String> {
    let event: Event = serde_json::from_reader(input).map_err(|e| format!("Claude Code sent something this version can't read: {e}"))?;
    let is_open = store.open_sessions().into_iter().find(|s| s.id == event.session_id);
    let session = match (event.hook_event_name.as_str(), is_open) {
        (_, Some(open)) => open,
        ("Stop" | "SessionEnd", None) => return Ok(String::new()),
        (_, None) => store.start_session(AGENT, Some(&event.session_id))?,
    };
    store.works_for_one_session(&session);
    let claude = Actor::unverified_agent("hook:claude-code", LABEL, Via::Cli, &store.device().id);
    match event.hook_event_name.as_str() {
        "PreToolUse" => {
            if let Some(call) = event.call(store) {
                store.tool_starts(&session, &event.tool_use_id, call)?;
            }
        }
        "PostToolUse" | "PostToolUseFailure" => {
            event.note_reads(store, &claude);
            if let Some(call) = event.call(store) {
                store.tool_ended(&claude, &session, &event.tool_use_id, &call, &event.tool_end());
            }
        }
        "Stop" => {
            store.turn_ended(&session);
            return Ok(tell_what_changed(store, &session));
        }
        "SessionEnd" => drop(store.end_session(&session.id)?),
        _ => {}
    }
    Ok(String::new())
}

impl Event {
    fn call(&self, store: &AgentStore) -> Option<ToolCall> {
        match self.tool_name.as_str() {
            "Edit" | "Write" => self.named_note(store).map(ToolCall::Writes),
            "Bash" | "PowerShell" => Some(ToolCall::RunsACommand),
            _ => None,
        }
    }

    fn tool_end(&self) -> ToolEnd {
        ToolEnd {
            failed: self.hook_event_name == "PostToolUseFailure",
            ran_since: self.duration_ms.map(|took| quire_base::time::now_ms() - took),
            note_before: self.tool_response.get("originalFile").and_then(Value::as_str).map(str::to_string),
        }
    }

    fn named_note(&self, store: &AgentStore) -> Option<NotePath> {
        self.note_at(store, self.tool_input.get("file_path")?.as_str()?)
    }

    fn note_at(&self, store: &AgentStore, path: &str) -> Option<NotePath> {
        if !NotePath::new(path).is_markdown() {
            return None;
        }
        let root = store.vault().storage().absolute(&NotePath::new(""))?.canonicalize().ok()?;
        quire_agent::canonical_path(&note_in(&root, &self.cwd.join(path))?).ok()
    }

    fn note_reads(&self, store: &AgentStore, claude: &Actor) {
        let input = |key: &str| self.tool_input.get(key).and_then(Value::as_str).unwrap_or_default();
        let shell = if self.tool_name == "PowerShell" { Shell::PowerShell } else { Shell::Posix };
        let mut shown = match self.tool_name.as_str() {
            "Read" => Shown { files: vec![input("file_path").to_string()], pages: Vec::new() },
            "Grep" => Shown { files: vec![input("path").to_string()], pages: Vec::new() },
            "Bash" | "PowerShell" => shown_by(input("command"), shell),
            "WebFetch" => Shown { files: Vec::new(), pages: vec![input("url").to_string()] },
            _ => return,
        };
        if self.tool_name != "Read" {
            shown.files.extend(files_quoted_in(&self.tool_response));
        }
        for page in &shown.pages {
            store.gave_web_page(claude, page);
        }
        let notes: BTreeSet<NotePath> = shown.files.iter().flat_map(|name| self.notes_named(store, name)).collect();
        for note in notes {
            if let Ok(text) = store.vault().read(&note) {
                store.gave(claude, &note, &text);
            }
        }
    }

    fn notes_named(&self, store: &AgentStore, name: &str) -> Vec<NotePath> {
        let Some((folder, pattern)) = glob(name) else {
            return self.note_at(store, name).filter(|n| store.vault().exists(n)).into_iter().collect();
        };
        let Some(any_note) = self.note_at(store, &format!("{folder}/x.md")) else { return Vec::new() };
        let folder = any_note.as_str().trim_end_matches("x.md");
        let matching = |n: &NotePath| n.as_str().strip_prefix(folder).is_some_and(|rest| matches(pattern, rest));
        store.vault().notes().unwrap_or_default().into_iter().filter(matching).collect()
    }
}

fn files_quoted_in(output: &Value) -> Vec<String> {
    match output {
        Value::String(text) => text.lines().flat_map(starts_before_a_colon).collect(),
        Value::Array(all) => all.iter().flat_map(files_quoted_in).collect(),
        Value::Object(fields) => fields.values().flat_map(files_quoted_in).collect(),
        _ => Vec::new(),
    }
}

fn starts_before_a_colon(line: &str) -> impl Iterator<Item = String> + '_ {
    const ONE_MAY_FOLLOW_A_DRIVE_LETTER: usize = 2;
    line.match_indices(':').take(ONE_MAY_FOLLOW_A_DRIVE_LETTER).map(|(colon, _)| line[..colon].to_string())
}

fn glob(name: &str) -> Option<(&str, &str)> {
    let star = name.find(['*', '?'])?;
    Some(name[..star].rfind('/').map_or((".", name), |slash| (&name[..slash], &name[slash + 1..])))
}

pub(super) fn matches(pattern: &str, name: &str) -> bool {
    let (Some(first), Some(last)) = (pattern.split(['*', '?']).next(), pattern.rsplit(['*', '?']).next()) else { return false };
    let same_folder = pattern.contains('/') || pattern.contains("**") || !name.contains('/');
    same_folder && name.len() >= first.len() + last.len() && name.starts_with(first) && name.ends_with(last)
}

fn tell_what_changed(store: &AgentStore, session: &Session) -> String {
    if !store.changed_since_last_told(session) {
        return String::new();
    }
    let (by_claude, _) = by_the_agent_and_maybe_by_you(store.session_changes(session));
    if by_claude.is_empty() {
        return String::new();
    }
    let notes = format!("{} note{}", by_claude.len(), if by_claude.len() == 1 { "" } else { "s" });
    let removed = match removed_of_yours(&by_claude) {
        0 => String::new(),
        n => format!(" and removed or reworded {} that may be yours", sentences(n)),
    };
    let message =
        format!("Quire Guard: this session changed {notes}{removed}. See it: quire-cli guard report. Take it back: quire-cli guard undo.");
    json!({ "systemMessage": message }).to_string()
}

fn is_ours(handler: &Value) -> bool {
    let args = handler.get("args").and_then(Value::as_array);
    args.is_some_and(|a| a.first().and_then(Value::as_str) == Some("guard") && a.get(1).and_then(Value::as_str) == Some("hook"))
}

fn without_ours(settings: &mut Value) -> bool {
    let Some(events) = settings.get_mut("hooks").and_then(Value::as_object_mut) else { return false };
    let mut found = false;
    for groups in events.values_mut().filter_map(Value::as_array_mut) {
        groups.retain_mut(|group| {
            let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) else { return true };
            let before = handlers.len();
            handlers.retain(|h| !is_ours(h));
            found |= handlers.len() < before;
            !(handlers.is_empty() && before > 0)
        });
    }
    events.retain(|_, groups| groups.as_array().is_none_or(|g| !g.is_empty()));
    if events.is_empty()
        && let Some(all) = settings.as_object_mut()
    {
        all.remove("hooks");
    }
    found
}

pub(super) fn install(root: &Path, program: &Path) -> Result<(), String> {
    let mut settings = read_settings(root)?.unwrap_or_else(|| json!({}));
    without_ours(&mut settings);
    let program = program.to_str().ok_or("this program's path isn't plain text")?;
    for (event, matcher) in EVERY_EVENT {
        let mut handler = json!({ "type": "command", "command": program, "args": ["guard", "hook", "${CLAUDE_PROJECT_DIR}"] });
        if event == "SessionEnd" {
            handler["timeout"] = SECONDS_TO_END.into();
        }
        let mut group = json!({ "hooks": [handler] });
        if let Some(matcher) = matcher {
            group["matcher"] = matcher.into();
        }
        let unexpected = || format!("{SETTINGS} has hooks in a form this version doesn't know; nothing was changed");
        let events = settings.as_object_mut().ok_or_else(unexpected)?.entry("hooks").or_insert_with(|| json!({}));
        let groups = events.as_object_mut().ok_or_else(unexpected)?.entry(event).or_insert_with(|| json!([]));
        groups.as_array_mut().ok_or_else(unexpected)?.push(group);
    }
    write_settings(root, &settings)
}

pub(super) fn uninstall(root: &Path) -> Result<bool, String> {
    let Some(mut settings) = read_settings(root)? else { return Ok(false) };
    let found = without_ours(&mut settings);
    if found {
        write_settings(root, &settings)?;
    }
    Ok(found)
}

fn read_settings(root: &Path) -> Result<Option<Value>, String> {
    let file = root.join(SETTINGS);
    match std::fs::read_to_string(&file) {
        Ok(text) => {
            serde_json::from_str(&text).map(Some).map_err(|e| format!("{} isn't valid JSON ({e}); nothing was changed", file.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", file.display())),
    }
}

fn write_settings(root: &Path, settings: &Value) -> Result<(), String> {
    let named = root.join(SETTINGS);
    let file = named.canonicalize().unwrap_or(named);
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(root.join(".claude")).map_err(|e| format!("{}: {e}", file.display()))?;
    quire_base::fs::write_atomic(&file, format!("{text}\n").as_bytes(), quire_base::fs::Options::STATE)
        .map_err(|e| format!("{}: {e}", file.display()))
}
