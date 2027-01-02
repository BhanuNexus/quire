// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde_json::Value;

pub const IM_START: &str = "<|im_start|>";
pub const IM_END: &str = "<|im_end|>";
pub const STOP_TOKENS: &[&str] = &["<|im_end|>", "<|endoftext|>"];

const TOOLS_PREAMBLE: &str = "# Tools\n\nYou may call one or more functions to assist with the user query.\n\nYou are provided with function signatures within <tools></tools> XML tags:\n<tools>";
const TOOLS_POSTAMBLE: &str = "</tools>\n\nFor each function call, return a json object with function name and arguments within <tool_call></tool_call> XML tags:\n<tool_call>\n{\"name\": <function-name>, \"arguments\": <args-json-object>}\n</tool_call>";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Prompt {
    text: String,
    specials: Vec<(usize, usize)>,
}

const STRUCTURE_TAGS: [&str; 18] = [
    "<tool_call>",
    "</tool_call>",
    "<tool_response>",
    "</tool_response>",
    "<think>",
    "</think>",
    "<tools>",
    "</tools>",
    "<function=",
    "</function>",
    "<parameter=",
    "</parameter>",
    "<|fim_prefix|>",
    "<|fim_middle|>",
    "<|fim_suffix|>",
    "<|fim_pad|>",
    "<|repo_name|>",
    "<|file_sep|>",
];

const ZWSP: char = '\u{200B}';

fn zero_width_run_before_a_tag(s: &str, at: usize) -> Option<(usize, usize)> {
    let start = at + 1;
    let rest = s.get(start..)?;
    let end = start + rest.len() - rest.trim_start_matches(ZWSP).len();
    let after = &s[end..];
    STRUCTURE_TAGS.iter().any(|t| after.starts_with(&t[1..])).then_some((start, end))
}

fn escape_content(s: &str, out: &mut String) {
    let mut done = 0;
    for (at, _) in s.match_indices('<') {
        if let Some((start, _)) = zero_width_run_before_a_tag(s, at) {
            out.push_str(&s[done..start]);
            out.push(ZWSP);
            done = start;
        }
    }
    out.push_str(&s[done..]);
}

pub fn unescape_content(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains(ZWSP) {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut done = 0;
    for (at, _) in s.match_indices('<') {
        if let Some((start, end)) = zero_width_run_before_a_tag(s, at)
            && end > start
        {
            out.push_str(&s[done..start]);
            done = start + ZWSP.len_utf8();
        }
    }
    if done == 0 {
        return std::borrow::Cow::Borrowed(s);
    }
    out.push_str(&s[done..]);
    std::borrow::Cow::Owned(out)
}

fn escaped_tag_suffix(s: &str) -> usize {
    let Some(at) = s.rfind('<') else { return 0 };
    let tail = s[at + 1..].trim_start_matches(ZWSP);
    if STRUCTURE_TAGS.iter().any(|t| t[1..].starts_with(tail) && t.len() - 1 > tail.len()) { s.len() - at } else { 0 }
}

pub fn unescape_value(v: &mut Value) {
    match v {
        Value::String(s) => {
            if let std::borrow::Cow::Owned(o) = unescape_content(s) {
                *s = o;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(unescape_value),
        Value::Object(map) => map.values_mut().for_each(unescape_value),
        _ => {}
    }
}

impl Prompt {
    fn push_str(&mut self, s: &str) {
        self.text.push_str(s);
    }

    fn push(&mut self, c: char) {
        self.text.push(c);
    }

    fn special(&mut self, s: &str) {
        let at = self.text.len();
        self.text.push_str(s);
        self.specials.push((at, self.text.len()));
    }

    fn content(&mut self, s: &str) {
        escape_content(s, &mut self.text);
    }

    pub fn push_unescaped_document(&mut self, s: &str) {
        self.text.push_str(s);
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn pieces(&self) -> Vec<(bool, &str)> {
        let mut out = Vec::new();
        let mut at = 0;
        for &(a, b) in &self.specials {
            if a > at {
                out.push((false, &self.text[at..a]));
            }
            out.push((true, &self.text[a..b]));
            at = b;
        }
        if at < self.text.len() {
            out.push((false, &self.text[at..]));
        }
        out
    }
}

fn parts(m: &Value) -> impl Iterator<Item = &Value> {
    m["parts"].as_array().into_iter().flatten()
}

fn text_of(m: &Value) -> String {
    parts(m).filter(|p| p["type"] == "text").filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("")
}

pub fn render(system: &str, messages: &[Value], tools: &[Value], json_mode: bool) -> Prompt {
    let mut sys = system.trim().to_string();
    for m in messages.iter().filter(|m| m["role"] == "system") {
        let t = text_of(m);
        if !t.is_empty() {
            if !sys.is_empty() {
                sys.push_str("\n\n");
            }
            sys.push_str(&t);
        }
    }
    if json_mode {
        if !sys.is_empty() {
            sys.push_str("\n\n");
        }
        sys.push_str("Reply with one JSON value only: no prose, no code fence.");
    }
    let mut out = Prompt::default();
    if !tools.is_empty() {
        out.special(IM_START);
        out.push_str("system\n");
        if !sys.is_empty() {
            out.content(&sys);
            out.push_str("\n\n");
        }
        out.push_str(TOOLS_PREAMBLE);
        for t in tools {
            out.push('\n');
            out.content(&format!(
                "{{\"type\": \"function\", \"function\": {{\"name\": {}, \"description\": {}, \"parameters\": {}}}}}",
                t["name"], t["description"], t["input_schema"]
            ));
        }
        out.push('\n');
        out.push_str(TOOLS_POSTAMBLE);
        out.special(IM_END);
        out.push('\n');
    } else if !sys.is_empty() {
        out.special(IM_START);
        out.push_str("system\n");
        out.content(&sys);
        out.special(IM_END);
        out.push('\n');
    }
    let mut in_tool_turn = false;
    for m in messages.iter().filter(|m| m["role"] != "system") {
        let role = m["role"].as_str().unwrap_or("user");
        if role == "tool" {
            if !in_tool_turn {
                out.special(IM_START);
                out.push_str("user");
                in_tool_turn = true;
            }
            for p in parts(m) {
                let content = match p["type"].as_str() {
                    Some("tool_result") => {
                        let c = p["content"].as_str().unwrap_or_default();
                        if p["is_error"] == true { format!("Error: {c}") } else { c.to_string() }
                    }
                    Some("text") => p["text"].as_str().unwrap_or_default().to_string(),
                    _ => continue,
                };
                out.push_str("\n<tool_response>\n");
                out.content(&content);
                out.push_str("\n</tool_response>");
            }
            continue;
        }
        if in_tool_turn {
            out.special(IM_END);
            out.push('\n');
            in_tool_turn = false;
        }
        out.special(IM_START);
        out.push_str(if role == "assistant" { "assistant" } else { "user" });
        out.push('\n');
        out.content(&text_of(m));
        if role == "assistant" {
            let mut first = text_of(m).is_empty();
            for p in parts(m).filter(|p| p["type"] == "tool_use") {
                if !first {
                    out.push('\n');
                }
                first = false;
                out.push_str("<tool_call>\n");
                out.content(&format!("{{\"name\": {}, \"arguments\": {}}}", p["name"], p["input"]));
                out.push_str("\n</tool_call>");
            }
        }
        out.special(IM_END);
        out.push('\n');
    }
    if in_tool_turn {
        out.special(IM_END);
        out.push('\n');
    }
    out.special(IM_START);
    out.push_str("assistant\n<think>\n\n</think>\n\n");
    out
}

pub fn render_qwen35(system: &str, messages: &[Value], tools: &[Value], json_mode: bool) -> Prompt {
    let sys = system_text(system, messages, json_mode);
    let mut out = Prompt::default();
    if !tools.is_empty() {
        out.special(IM_START);
        out.push_str("system\n# Tools\n\nYou have access to the following functions:\n\n<tools>");
        for t in tools {
            out.push('\n');
            let mut line = String::from("{\"type\": \"function\", \"function\": {\"name\": ");
            py_json(&t["name"], &mut line);
            line.push_str(", \"description\": ");
            py_json(&t["description"], &mut line);
            line.push_str(", \"parameters\": ");
            py_json(&t["input_schema"], &mut line);
            line.push_str("}}");
            out.content(&line);
        }
        out.push_str("\n</tools>");
        out.push_str(QWEN35_TOOL_RULES);
        let sys = sys.trim();
        if !sys.is_empty() {
            out.push_str("\n\n");
            out.content(sys);
        }
        out.special(IM_END);
        out.push('\n');
    } else if !sys.is_empty() {
        out.special(IM_START);
        out.push_str("system\n");
        out.content(sys.trim());
        out.special(IM_END);
        out.push('\n');
    }
    let turns: Vec<(&str, &Value)> = messages
        .iter()
        .filter(|m| m["role"] != "system")
        .flat_map(|m| {
            let role = match m["role"].as_str() {
                Some("assistant") => "assistant",
                Some("tool") => "tool",
                _ => "user",
            };
            if role == "tool" {
                parts(m).filter(|p| p["type"] == "tool_result" || p["type"] == "text").map(|p| ("tool", p)).collect::<Vec<_>>()
            } else {
                vec![(role, m)]
            }
        })
        .collect();
    let last_query = turns.iter().rposition(|(role, _)| *role == "user");
    for (i, (role, m)) in turns.iter().enumerate() {
        match *role {
            "tool" => {
                if i == 0 || turns[i - 1].0 != "tool" {
                    out.special(IM_START);
                    out.push_str("user");
                }
                let content = match m["type"].as_str() {
                    Some("tool_result") => {
                        let c = m["content"].as_str().unwrap_or_default();
                        if m["is_error"] == true { format!("Error: {c}") } else { c.to_string() }
                    }
                    _ => m["text"].as_str().unwrap_or_default().to_string(),
                };
                out.push_str("\n<tool_response>\n");
                out.content(content.trim());
                out.push_str("\n</tool_response>");
                if turns.get(i + 1).is_none_or(|(r, _)| *r != "tool") {
                    out.special(IM_END);
                    out.push('\n');
                }
            }
            "assistant" => {
                let text = text_of(m);
                let mut content = text.trim();
                let mut reasoning = "";
                if let Some(end) = content.find("</think>") {
                    let before = &content[..end];
                    reasoning = before.rsplit("<think>").next().unwrap_or(before).trim_start_matches('\n');
                    content = content[content.rfind("</think>").map_or(0, |e| e + "</think>".len())..].trim_start_matches('\n');
                }
                let reasoning = reasoning.trim_end_matches('\n').trim();
                out.special(IM_START);
                out.push_str("assistant\n");
                if last_query.is_some_and(|q| i > q) {
                    out.push_str("<think>\n");
                    out.content(reasoning);
                    out.push_str("\n</think>\n\n");
                }
                out.content(content);
                for (n, call) in parts(m).filter(|p| p["type"] == "tool_use").enumerate() {
                    let name = call["name"].as_str().unwrap_or_default();
                    if n > 0 {
                        out.push('\n');
                    } else if !content.trim().is_empty() {
                        out.push_str("\n\n");
                    }
                    out.push_str("<tool_call>\n<function=");
                    out.content(name);
                    out.push_str(">\n");
                    for (k, v) in call["input"].as_object().into_iter().flatten() {
                        out.push_str("<parameter=");
                        out.content(k);
                        out.push_str(">\n");
                        let mut value = String::new();
                        py_str(v, &mut value);
                        out.content(&value);
                        out.push_str("\n</parameter>\n");
                    }
                    out.push_str("</function>\n</tool_call>");
                }
                out.special(IM_END);
                out.push('\n');
            }
            _ => {
                out.special(IM_START);
                out.push_str("user\n");
                out.content(text_of(m).trim());
                out.special(IM_END);
                out.push('\n');
            }
        }
    }
    out.special(IM_START);
    out.push_str("assistant\n<think>\n\n</think>\n\n");
    out
}

fn system_text(system: &str, messages: &[Value], json_mode: bool) -> String {
    let mut sys = system.trim().to_string();
    for m in messages.iter().filter(|m| m["role"] == "system") {
        let t = text_of(m);
        if !t.is_empty() {
            if !sys.is_empty() {
                sys.push_str("\n\n");
            }
            sys.push_str(&t);
        }
    }
    if json_mode {
        if !sys.is_empty() {
            sys.push_str("\n\n");
        }
        sys.push_str("Reply with one JSON value only: no prose, no code fence.");
    }
    sys
}

const QWEN35_TOOL_RULES: &str = "\n\nIf you choose to call a function ONLY reply in the following format with NO suffix:\n\n<tool_call>\n<function=example_function_name>\n<parameter=example_parameter_1>\nvalue_1\n</parameter>\n<parameter=example_parameter_2>\nThis is the value for the second parameter\nthat can span\nmultiple lines\n</parameter>\n</function>\n</tool_call>\n\n<IMPORTANT>\nReminder:\n- Function calls MUST follow the specified format: an inner <function=...></function> block must be nested within <tool_call></tool_call> XML tags\n- Required parameters MUST be specified\n- You may provide optional reasoning for your function call in natural language BEFORE the function call, but NOT after\n- If there is no function call available, answer the question like normal with your current knowledge and do not tell the user about function calls\n</IMPORTANT>";

fn py_json(v: &Value, out: &mut String) {
    match v {
        Value::Array(items) => {
            out.push('[');
            for (i, x) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                py_json(x, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (i, (k, x)) in map.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&Value::String(k.clone()).to_string());
                out.push_str(": ");
                py_json(x, out);
            }
            out.push('}');
        }
        other => out.push_str(&other.to_string()),
    }
}

fn py_str(v: &Value, out: &mut String) {
    match v {
        Value::Object(_) | Value::Array(_) => py_json(v, out),
        Value::String(s) => out.push_str(s),
        Value::Bool(b) => out.push_str(if *b { "True" } else { "False" }),
        Value::Null => out.push_str("None"),
        Value::Number(n) => out.push_str(&n.to_string()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    ToolCall { id: String, name: String, input: Value },
    BadCall { id: String, raw: String, error: String },
}

#[derive(Debug, Default)]
pub struct ReplyParser {
    pending: String,
    in_call: bool,
    in_think: bool,
    calls: usize,
    started: bool,
    tools: Vec<String>,
    tool_defs: Vec<Value>,
    holding_bare_json: bool,
    imagining_a_result: bool,
}

const OPEN_CALL: &str = "<tool_call>";
const CLOSE_CALL: &str = "</tool_call>";
const OPEN_THINK: &str = "<think>";
const CLOSE_THINK: &str = "</think>";
const OPEN_RESPONSE: &str = "<tool_response>";
const CUT_OFF: &str = "the reply was cut off at its length limit";

const TAGS: [&str; 4] = [OPEN_CALL, OPEN_THINK, CLOSE_THINK, OPEN_RESPONSE];

impl ReplyParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_tools(tools: Vec<String>) -> Self {
        Self { tools, ..Self::default() }
    }

    pub fn with_tool_defs(defs: &[Value]) -> Self {
        let tools = defs.iter().filter_map(|t| t["name"].as_str().map(str::to_string)).collect();
        Self { tools, tool_defs: defs.to_vec(), ..Self::default() }
    }

    pub const fn calls(&self) -> usize {
        self.calls
    }

    pub fn push(&mut self, delta: &str) -> Vec<Piece> {
        if self.imagining_a_result {
            return Vec::new();
        }
        self.pending.push_str(delta);
        let mut out = Vec::new();
        loop {
            if self.in_think {
                let Some(i) = self.pending.find(CLOSE_THINK) else {
                    let keep = longest_prefix_suffix(&self.pending, CLOSE_THINK);
                    self.pending.drain(..self.pending.len() - keep);
                    return out;
                };
                self.pending.drain(..i + CLOSE_THINK.len());
                self.in_think = false;
                continue;
            }
            if self.in_call {
                let close = self.pending.find(CLOSE_CALL);
                let reopen = self.pending.find(OPEN_CALL);
                let (end, skip, closed_by_the_model) = match (close, reopen) {
                    (Some(c), Some(o)) if o < c => (o, 0, false),
                    (Some(c), _) => (c, CLOSE_CALL.len(), true),
                    (None, Some(o)) => (o, 0, false),
                    (None, None) => return out,
                };
                let body = self.pending[..end].to_string();
                self.pending.drain(..end + skip);
                self.in_call = false;
                self.read_block(&body, closed_by_the_model, &mut out);
                continue;
            }
            if !self.started && !self.tools.is_empty() {
                let lead = self.pending.trim_start();
                if lead.is_empty() {
                    return out;
                }
                if lead.starts_with('{') || lead.starts_with('[') || lead.starts_with("```") {
                    self.holding_bare_json = true;
                }
            }
            if self.holding_bare_json {
                if !self.pending.contains(OPEN_CALL) {
                    return out;
                }
                self.holding_bare_json = false;
            }
            let next = TAGS.iter().filter_map(|t| self.pending.find(t).map(|i| (i, *t))).min_by_key(|(i, _)| *i);
            if let Some((i, tag)) = next {
                let text = self.pending[..i].to_string();
                self.emit_text(&text, &mut out);
                self.pending.drain(..i + tag.len());
                match tag {
                    OPEN_CALL => self.in_call = true,
                    OPEN_THINK => self.in_think = true,
                    OPEN_RESPONSE => {
                        self.imagining_a_result = true;
                        self.pending.clear();
                        return out;
                    }
                    _ => {}
                }
                continue;
            }
            let keep =
                TAGS.iter().map(|t| longest_prefix_suffix(&self.pending, t)).chain([escaped_tag_suffix(&self.pending)]).max().unwrap_or(0);
            let text: String = self.pending.drain(..self.pending.len() - keep).collect();
            self.emit_text(&text, &mut out);
            return out;
        }
    }

    pub fn finish(&mut self, model_ended_its_turn: bool) -> Vec<Piece> {
        let mut out = Vec::new();
        let rest = std::mem::take(&mut self.pending);
        if self.imagining_a_result {
            return out;
        }
        if self.in_call {
            self.in_call = false;
            if model_ended_its_turn {
                self.read_block(&rest, false, &mut out);
            } else {
                self.bad_call(&rest, CUT_OFF, &mut out);
            }
        } else if self.holding_bare_json {
            self.holding_bare_json = false;
            let offered = |calls: &[quire_ai::toolcall::ToolCall]| calls.iter().all(|c| self.tools.contains(&c.name));
            match quire_ai::toolcall::read_calls(&rest, false) {
                Ok(calls) if offered(&calls) && model_ended_its_turn => {
                    for c in calls {
                        self.calls += 1;
                        out.push(Piece::ToolCall { id: format!("call_{}", self.calls), name: c.name, input: c.arguments });
                    }
                }
                Ok(calls) if offered(&calls) => self.bad_call(&rest, CUT_OFF, &mut out),
                Err(e) if quire_ai::toolcall::read_calls(&rest, true).is_ok_and(|c| offered(&c)) => {
                    self.bad_call(&rest, &e.message, &mut out);
                }
                _ => self.emit_text(&rest, &mut out),
            }
        } else if !self.in_think {
            self.emit_text(&rest, &mut out);
        }
        self.in_think = false;
        out
    }

    fn bad_call(&mut self, raw: &str, error: &str, out: &mut Vec<Piece>) {
        self.calls += 1;
        out.push(Piece::BadCall { id: format!("call_{}", self.calls), raw: raw.trim().to_string(), error: error.to_string() });
    }

    fn emit_text(&mut self, text: &str, out: &mut Vec<Piece>) {
        let text = if self.started { text } else { text.trim_start_matches(['\n', ' ']) };
        let unescaped = unescape_content(text);
        let text = unescaped.as_ref();
        if text.is_empty() {
            return;
        }
        self.started = true;
        match out.last_mut() {
            Some(Piece::Text(t)) => t.push_str(text),
            _ => out.push(Piece::Text(text.to_string())),
        }
    }

    fn read_block(&mut self, body: &str, closed_by_the_model: bool, out: &mut Vec<Piece>) {
        let read = if body.trim_start().starts_with("<function=") {
            quire_ai::toolcall::read_xml_calls(body, closed_by_the_model, &self.tool_defs)
        } else {
            quire_ai::toolcall::read_calls(body, closed_by_the_model)
        };
        match read {
            Ok(calls) => {
                for mut c in calls {
                    self.calls += 1;
                    unescape_value(&mut c.arguments);
                    out.push(Piece::ToolCall { id: format!("call_{}", self.calls), name: c.name, input: c.arguments });
                }
            }
            Err(e) => self.bad_call(body, &e.message, out),
        }
    }
}

fn longest_prefix_suffix(s: &str, tag: &str) -> usize {
    (1..tag.len()).rev().find(|&n| s.len() >= n && s.is_char_boundary(s.len() - n) && tag.starts_with(&s[s.len() - n..])).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn msg(role: &str, parts: &Value) -> Value {
        json!({ "role": role, "parts": parts })
    }

    #[test]
    fn renders_qwen3_turns_tools_and_tool_results() {
        let tools = vec![json!({"name": "search", "description": "Search notes", "input_schema": {"type": "object"}})];
        let messages = vec![
            msg("user", &json!([{"type": "text", "text": "Find ropes"}])),
            msg("assistant", &json!([{"type": "tool_use", "id": "call_1", "name": "search", "input": {"query": "ropes"}}])),
            msg("tool", &json!([{"type": "tool_result", "id": "call_1", "content": "Rope Notes.md", "is_error": false}])),
            msg("tool", &json!([{"type": "tool_result", "id": "call_2", "content": "boom", "is_error": true}])),
        ];
        let p = render("Be brief.", &messages, &tools, false).text().to_string();
        let expected = "<|im_start|>system\nBe brief.\n\n# Tools\n\nYou may call one or more functions to assist with the user query.\n\nYou are provided with function signatures within <tools></tools> XML tags:\n<tools>\n{\"type\": \"function\", \"function\": {\"name\": \"search\", \"description\": \"Search notes\", \"parameters\": {\"type\":\"object\"}}}\n</tools>\n\nFor each function call, return a json object with function name and arguments within <tool_call></tool_call> XML tags:\n<tool_call>\n{\"name\": <function-name>, \"arguments\": <args-json-object>}\n</tool_call><|im_end|>\n<|im_start|>user\nFind ropes<|im_end|>\n<|im_start|>assistant\n<tool_call>\n{\"name\": \"search\", \"arguments\": {\"query\":\"ropes\"}}\n</tool_call><|im_end|>\n<|im_start|>user\n<tool_response>\nRope Notes.md\n</tool_response>\n<tool_response>\nError: boom\n</tool_response><|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n";
        assert_eq!(p, expected);
        let plain = render("", &[msg("user", &json!([{"type": "text", "text": "hi"}]))], &[], true).text().to_string();
        assert!(plain.starts_with("<|im_start|>system\nReply with one JSON value only"), "{plain}");
        assert!(render("", &[], &[], false).text().starts_with("<|im_start|>assistant"), "no system turn without a system prompt");
    }

    #[test]
    fn parses_streamed_tool_calls_and_drops_thinking() {
        let mut p = ReplyParser::new();
        let mut got = Vec::new();
        for piece in [
            "\n\nLet me ",
            "look.<to",
            "ol_call>\n{\"name\": \"view\", ",
            "\"arguments\": {\"path\": \"A.md\"}}\n</tool",
            "_call>",
            "<th",
            "ink>hmm</think>Done <",
            " 3",
        ] {
            got.extend(p.push(piece));
        }
        got.extend(p.finish(true));
        assert_eq!(
            got,
            vec![
                Piece::Text("Let me ".into()),
                Piece::Text("look.".into()),
                Piece::ToolCall { id: "call_1".into(), name: "view".into(), input: json!({"path": "A.md"}) },
                Piece::Text("Done ".into()),
                Piece::Text("< 3".into()),
            ]
        );
        assert_eq!(p.calls(), 1);
        let mut p = ReplyParser::new();
        assert_eq!(p.push("<tool_call>{\"name\": \"x\", \"arguments\": \"{\\\"a\\\": 1}\"}"), []);
        assert_eq!(
            p.finish(true),
            vec![Piece::ToolCall { id: "call_1".into(), name: "x".into(), input: json!({"a": 1}) }],
            "an unclosed but complete call at the end counts"
        );
        let mut p = ReplyParser::new();
        p.push("<tool_call>{broken");
        assert!(matches!(&p.finish(true)[..], [Piece::BadCall { raw, .. }] if raw == "{broken"), "a cut-off call is never run");
        assert_eq!(longest_prefix_suffix("abc<to", "<tool_call>"), 3);
        assert_eq!(longest_prefix_suffix("é", "<think>"), 0);
    }

    #[test]
    fn escaped_tags_round_trip_through_a_local_edit() {
        let note = "# Plan\nThe model wrote <think> here.\nFix: old name.\n";
        let mut shown = Prompt::default();
        shown.content(note);
        assert!(shown.text().contains("<\u{200B}think>") && !shown.text().contains("<think>"));
        let defs = vec![
            json!({"name": "str_replace", "input_schema": {"properties": {"old_str": {"type": "string"}, "new_str": {"type": "string"}}}}),
        ];
        let reply = "Fixing <\u{200B}think> next to it.\n<tool_call>\n<function=str_replace>\n<parameter=old_str>\nwrote <\u{200B}think> here.\nFix: old name.\n</parameter>\n<parameter=new_str>\nwrote <\u{200B}think> here.\nFix: new name.\n</parameter>\n</function>\n</tool_call>";
        for size in [1usize, 2, 3, 7] {
            let mut p = ReplyParser::with_tool_defs(&defs);
            let chars: Vec<char> = reply.chars().collect();
            let mut got = Vec::new();
            for c in chars.chunks(size) {
                got.extend(p.push(&c.iter().collect::<String>()));
            }
            got.extend(p.finish(true));
            let text: String = got.iter().filter_map(|x| if let Piece::Text(t) = x { Some(t.as_str()) } else { None }).collect();
            assert_eq!(text.trim_end(), "Fixing <think> next to it.", "chunks of {size}");
            let Some(Piece::ToolCall { input, .. }) = got.iter().find(|x| matches!(x, Piece::ToolCall { .. })) else {
                panic!("no call: {got:?}")
            };
            let (old, new) = (input["old_str"].as_str().unwrap(), input["new_str"].as_str().unwrap());
            assert!(note.contains(old), "chunks of {size}: old_str {old:?} must match the note");
            let edited = note.replacen(old, new, 1);
            assert_eq!(edited, "# Plan\nThe model wrote <think> here.\nFix: new name.\n", "only the edit changed");
        }
        assert_eq!(unescape_content("a\u{200B}b <\u{200B}x>"), "a\u{200B}b <\u{200B}x>", "not the escaping's");
    }

    fn escape(s: &str) -> String {
        let mut p = Prompt::default();
        p.content(s);
        p.text().to_string()
    }

    #[test]
    fn escaping_round_trips_text_that_already_looks_escaped() {
        let z = '\u{200B}';
        for (text, shown) in [
            ("<think>".to_string(), format!("<{z}think>")),
            (format!("<{z}think>"), format!("<{z}{z}think>")),
            (format!("<{z}{z}/tool_call>"), format!("<{z}{z}{z}/tool_call>")),
            ("<<think>".to_string(), format!("<<{z}think>")),
            (format!("<{z}<function=x>"), format!("<{z}<{z}function=x>")),
            (format!("<{z}"), format!("<{z}")),
            (format!("a{z}b <{z}x>"), format!("a{z}b <{z}x>")),
            (format!("{z}<think>{z}"), format!("{z}<{z}think>{z}")),
        ] {
            assert_eq!(escape(&text), shown, "{text:?}");
            assert_eq!(unescape_content(&shown), text, "{text:?}");
        }
        let typed_by_a_person = format!("x <{z}think> y");
        assert_eq!(unescape_content(&escape(&typed_by_a_person)), typed_by_a_person, "never turned into a real tag");
    }

    #[test]
    fn escaping_round_trips_any_text() {
        const ATOMS: &[&str] = &[
            "<",
            "\u{200B}",
            "|fim_pad|>",
            "<|file_sep|>",
            ">",
            "/",
            "=",
            "a",
            " ",
            "\n",
            "é",
            "think>",
            "/think>",
            "tool_call>",
            "/tool_call>",
            "tool_response>",
            "/tool_response>",
            "tools>",
            "function=",
            "/function>",
            "parameter=",
            "/parameter>",
            "thin",
            "tool_",
            "<think>",
            "</tool_call>",
            "<\u{200B}think>",
            "<\u{200B}\u{200B}/think>",
        ];
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for case in 0..20_000 {
            let len = (next() % 12) as usize;
            let text: String = (0..len).map(|_| ATOMS[(next() % ATOMS.len() as u64) as usize]).collect();
            let shown = escape(&text);
            assert!(STRUCTURE_TAGS.iter().all(|t| !shown.contains(t)), "case {case}: {text:?} -> {shown:?}");
            assert_eq!(unescape_content(&shown), text, "case {case}");
            let reply = format!("x{shown}");
            let chars: Vec<char> = reply.chars().collect();
            let mut p = ReplyParser::new();
            let mut got = Vec::new();
            let mut at = 0;
            while at < chars.len() {
                let n = 1 + (next() % 4) as usize;
                let end = (at + n).min(chars.len());
                got.extend(p.push(&chars[at..end].iter().collect::<String>()));
                at = end;
            }
            got.extend(p.finish(true));
            let streamed: String = got.iter().filter_map(|x| if let Piece::Text(t) = x { Some(t.as_str()) } else { None }).collect();
            assert_eq!(streamed, format!("x{text}"), "case {case}: streamed");
        }
    }

    #[test]
    fn parses_streamed_xml_tool_calls() {
        let defs =
            vec![json!({"name": "delete_lines", "input_schema": {"properties": {"path": {"type": "string"}, "lines": {"type": "array"}}}})];
        let run = |reply: &str, ended: bool| {
            let mut p = ReplyParser::with_tool_defs(&defs);
            let chars: Vec<char> = reply.chars().collect();
            let mut got = Vec::new();
            for c in chars.chunks(3) {
                got.extend(p.push(&c.iter().collect::<String>()));
            }
            got.extend(p.finish(ended));
            got
        };
        let call = "<tool_call>\n<function=delete_lines>\n<parameter=path>\nPlan.md\n</parameter>\n<parameter=lines>\n[3, 4]\n</parameter>\n</function>\n</tool_call>";
        let got = run(&format!("I'll remove them.\n\n{call}"), true);
        assert_eq!(
            got.iter().filter(|p| !matches!(p, Piece::Text(_))).collect::<Vec<_>>(),
            [&Piece::ToolCall { id: "call_1".into(), name: "delete_lines".into(), input: json!({"path": "Plan.md", "lines": [3, 4]}) }]
        );
        let whole_but_unclosed = call.trim_end_matches("</tool_call>");
        assert!(matches!(&run(whole_but_unclosed, false)[..], [Piece::BadCall { .. }]), "stopped at its token limit");
        let inside_a_parameter = "<tool_call>\n<function=delete_lines>\n<parameter=path>\nPla";
        assert!(matches!(&run(inside_a_parameter, true)[..], [Piece::BadCall { .. }]), "even if the model ended its turn");
        let got = run("<tool_call>\n<function=delete_lines>\n<parameter=path>\nA.md\n</parameter>\n</tool_call>", true);
        assert!(matches!(&got[..], [Piece::ToolCall { .. }]), "closed by the model without </function>: {got:?}");
    }

    #[test]
    fn cut_off_calls_are_never_run() {
        let tools = || vec!["delete_lines".to_string()];
        let only_bad = |pieces: &[Piece]| matches!(pieces, [Piece::BadCall { .. }]);
        let mut p = ReplyParser::with_tools(tools());
        p.push("{\"name\":\"delete_lines\",\"arguments\":{\"path\":\"Plan.md\",\"lines\":[3,4");
        let got = p.finish(true);
        assert!(only_bad(&got), "bare JSON never gets its missing brackets: {got:?}");
        let mut p = ReplyParser::with_tools(tools());
        p.push("{\"name\":\"delete_lines\",\"arguments\":{\"path\":\"Plan.md\",\"lines\":[3,4]}}");
        assert!(only_bad(&p.finish(false)), "whole, but the reply stopped at its limit");
        let mut p = ReplyParser::with_tools(tools());
        p.push("{\"name\":\"delete_lines\",\"arguments\":{\"path\":\"Plan.md\",\"lines\":[3,4]}}");
        assert!(matches!(&p.finish(true)[..], [Piece::ToolCall { .. }]), "the same reply, ended by the model");
        let mut p = ReplyParser::with_tools(tools());
        p.push("<tool_call>{\"name\":\"delete_lines\",\"arguments\":{\"path\":\"Plan.md\",\"lines\":[3,4");
        assert!(only_bad(&p.finish(false)));
        let mut p = ReplyParser::with_tools(tools());
        p.push("<tool_call>{\"name\":\"delete_lines\",\"arguments\":{\"path\":\"Plan.md\",\"lines\":[3,4]}}");
        assert!(only_bad(&p.finish(false)));
        let mut p = ReplyParser::with_tools(tools());
        let mut got = p.push("<tool_call>{\"name\":\"delete_lines\",\"arguments\":{\"path\":\"Plan.md\",\"lines\":[3,4<tool_call>");
        got.extend(p.push("{\"name\":\"delete_lines\",\"arguments\":{\"path\":\"A.md\",\"lines\":[1]}}</tool_call>"));
        got.extend(p.finish(true));
        assert!(
            matches!(&got[..], [Piece::BadCall { .. }, Piece::ToolCall { .. }]),
            "a block ended by the next one wasn't closed: {got:?}"
        );
        assert!(quire_ai::toolcall::read_calls("{\"name\":\"delete_lines\",\"arguments\":{\"lines\":[3,4", false).is_err());
    }
}

#[cfg(test)]
mod fixtures {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_qwen35_like_the_published_template() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/qwen35-template");
        let convs: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("conversations.json")).unwrap()).unwrap();
        let mut n = 0;
        for c in convs.as_array().unwrap() {
            let name = c["name"].as_str().unwrap();
            let want = std::fs::read_to_string(dir.join(format!("{name}.txt"))).unwrap();
            let tools = c["tools"].as_array().cloned().unwrap_or_default();
            let got = render_qwen35(c["system"].as_str().unwrap_or_default(), c["messages"].as_array().unwrap(), &tools, c["json"] == true)
                .text()
                .to_string();
            assert_eq!(got, want, "conversation {name}");
            n += 1;
        }
        assert_eq!(n, 7);
    }

    #[test]
    fn small_model_replies_parse_as_expected() {
        let src = include_str!("../tests/fixtures/qwen3-tool-calls.jsonl");
        let mut n = 0;
        for line in src.lines().filter(|l| !l.contains("\"_comment\"")) {
            let case: Value = serde_json::from_str(line).unwrap();
            let name = case["case"].as_str().unwrap();
            let tools = case["tools"].as_array().unwrap().iter().map(|t| t.as_str().unwrap().to_string()).collect();
            let mut p = ReplyParser::with_tools(tools);
            let reply: Vec<char> = case["reply"].as_str().unwrap().chars().collect();
            let mut pieces = Vec::new();
            for chunk in reply.chunks(3) {
                pieces.extend(p.push(&chunk.iter().collect::<String>()));
            }
            pieces.extend(p.finish(case["stop"].as_str() != Some("max_tokens")));
            let mut got: Vec<Value> = Vec::new();
            for piece in pieces {
                match piece {
                    Piece::Text(t) => match got.last_mut() {
                        Some(Value::Object(o)) if o.contains_key("text") => {
                            let joined = format!("{}{t}", o["text"].as_str().unwrap());
                            o.insert("text".into(), joined.into());
                        }
                        _ => got.push(json!({ "text": t })),
                    },
                    Piece::ToolCall { name, input, .. } => got.push(json!({ "call": { "name": name, "arguments": input } })),
                    Piece::BadCall { .. } => got.push(json!({ "bad": true })),
                }
            }
            assert_eq!(Value::Array(got), case["expect"], "case: {name}");
            n += 1;
        }
        assert!(n >= 20, "{n} cases");
    }
}
