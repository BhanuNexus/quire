// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadCall {
    pub message: String,
}

impl BadCall {
    fn new(m: impl Into<String>) -> Self {
        Self { message: m.into() }
    }
}

pub const UNPARSED: &str = "_unparsed";

pub fn is_unparsed(input: &Value) -> bool {
    input.get(UNPARSED).is_some()
}

pub fn read_calls(body: &str, closed_by_the_model: bool) -> Result<Vec<ToolCall>, BadCall> {
    let body = strip_fence(body.trim());
    if body.is_empty() {
        return Err(BadCall::new("the tool call was empty"));
    }
    let values = values(body, closed_by_the_model)?;
    let mut calls = Vec::new();
    for v in values {
        match v {
            Value::Array(items) => {
                for item in items {
                    calls.push(call(item)?);
                }
            }
            other => calls.push(call(other)?),
        }
    }
    if calls.is_empty() {
        return Err(BadCall::new("the tool call had no JSON object"));
    }
    Ok(calls)
}

fn call(v: Value) -> Result<ToolCall, BadCall> {
    let Value::Object(mut obj) = v else { return Err(BadCall::new("a tool call must be a JSON object")) };
    if let Some(Value::Object(f)) = obj.remove("function") {
        return call(Value::Object(f));
    }
    let name = match obj.remove("name").or_else(|| obj.remove("tool")) {
        Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_string(),
        Some(_) => return Err(BadCall::new("the tool call's \"name\" must be a string")),
        None => return Err(BadCall::new("the tool call has no \"name\"")),
    };
    let args = ["arguments", "parameters", "input", "args"].iter().find_map(|k| obj.remove(*k));
    let arguments = match args {
        None => {
            obj.remove("id");
            obj.remove("type");
            Value::Object(obj)
        }
        Some(Value::Object(a)) => Value::Object(a),
        Some(Value::Null) => Value::Object(Map::new()),
        Some(Value::String(s)) if s.trim().is_empty() => Value::Object(Map::new()),
        Some(Value::String(s)) => match values(strip_fence(s.trim()), true)?.into_iter().next() {
            Some(Value::Object(a)) => Value::Object(a),
            _ => return Err(BadCall::new(format!("the arguments of {name} must be a JSON object"))),
        },
        Some(_) => return Err(BadCall::new(format!("the arguments of {name} must be a JSON object"))),
    };
    Ok(ToolCall { name, arguments })
}

pub fn read_xml_calls(body: &str, closed_by_the_model: bool, tools: &[Value]) -> Result<Vec<ToolCall>, BadCall> {
    let mut rest = body.trim();
    let mut calls = Vec::new();
    while !rest.is_empty() {
        let Some(after) = rest.strip_prefix("<function=") else {
            return Err(BadCall::new("a tool call must start with <function=NAME>"));
        };
        let Some(end) = after.find('>') else { return Err(BadCall::new("the <function=…> tag isn't closed")) };
        let name = after[..end].trim().to_string();
        if name.is_empty() || name.contains(['<', '\n']) {
            return Err(BadCall::new("the tool call has no function name"));
        }
        let schema = tools.iter().find(|t| t["name"] == name.as_str()).map(|t| &t["input_schema"]["properties"]);
        let mut args = Map::new();
        rest = after[end + 1..].trim_start();
        loop {
            if let Some(r) = rest.strip_prefix("</function>") {
                rest = r.trim_start();
                break;
            }
            if rest.is_empty() {
                if closed_by_the_model {
                    break;
                }
                return Err(BadCall::new(format!("the call of {name} has no </function>")));
            }
            let Some(after) = rest.strip_prefix("<parameter=") else {
                return Err(BadCall::new(format!("unexpected text in the call of {name}")));
            };
            let Some(end) = after.find('>') else { return Err(BadCall::new("a <parameter=…> tag isn't closed")) };
            let key = after[..end].trim().to_string();
            let body = &after[end + 1..];
            let Some(close) = body.find("</parameter>") else {
                return Err(BadCall::new(format!("the parameter {key} of {name} has no </parameter>")));
            };
            let raw = without_the_templates_newlines(&body[..close]);
            let kind = schema.and_then(|s| s[key.as_str()]["type"].as_str()).unwrap_or("string");
            let value = match kind {
                "integer" | "number" | "boolean" | "object" | "array" | "null" => serde_json::from_str(raw.trim())
                    .map_err(|_| BadCall::new(format!("the parameter {key} of {name} must be {kind} JSON, not {:?}", raw.trim())))?,
                _ => Value::String(raw.to_string()),
            };
            if key.is_empty() || args.insert(key.clone(), value).is_some() {
                return Err(BadCall::new(format!("the parameter {key:?} of {name} is given twice or has no name")));
            }
            rest = body[close + "</parameter>".len()..].trim_start();
        }
        calls.push(ToolCall { name, arguments: Value::Object(args) });
    }
    if calls.is_empty() {
        return Err(BadCall::new("the tool call was empty"));
    }
    Ok(calls)
}

fn without_the_templates_newlines(value: &str) -> &str {
    let value = value.strip_prefix('\n').unwrap_or(value);
    value.strip_suffix('\n').unwrap_or(value)
}

fn strip_fence(s: &str) -> &str {
    let Some(rest) = s.strip_prefix("```") else { return s };
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric());
    let rest = rest.strip_suffix("```").unwrap_or(rest);
    rest.trim()
}

fn values(s: &str, closed_by_the_model: bool) -> Result<Vec<Value>, BadCall> {
    if let Ok(v) = serde_json::from_str::<Value>(s) {
        return Ok(vec![v]);
    }
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(start) = rest.find(['{', '[']) {
        let (seg, complete) = first_bracketed_value(&rest[start..]);
        let only_words_after_a_call = !out.is_empty() && !seg.contains("name");
        if only_words_after_a_call {
            break;
        }
        let text = if complete {
            seg.to_string()
        } else if closed_by_the_model {
            close_open_brackets(seg).ok_or_else(|| BadCall::new("the tool call's JSON has an unclosed string"))?
        } else {
            return Err(BadCall::new("the tool call was cut off"));
        };
        let v = serde_json::from_str::<Value>(&text).or_else(|_| serde_json::from_str::<Value>(&python_style_to_json(&text)));
        match v {
            Ok(v) => out.push(v),
            Err(e) => return Err(BadCall::new(format!("the tool call isn't valid JSON ({e})"))),
        }
        rest = &rest[start + seg.len()..];
    }
    if out.is_empty() {
        return Err(BadCall::new("the tool call had no JSON object"));
    }
    Ok(out)
}

fn first_bracketed_value(s: &str) -> (&str, bool) {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '{' | '[' => depth += 1,
            '}' | ']' => {
                depth -= 1;
                if depth == 0 {
                    return (&s[..=i], true);
                }
            }
            _ => {}
        }
    }
    (s, false)
}

fn close_open_brackets(s: &str) -> Option<String> {
    let mut stack = Vec::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for c in s.chars() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '}' | ']' => {
                stack.pop();
            }
            _ => {}
        }
    }
    if quote.is_some() {
        return None;
    }
    let mut out = s.trim_end().trim_end_matches(',').to_string();
    while let Some(c) = stack.pop() {
        out.push(c);
    }
    Some(out)
}

fn python_style_to_json(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len() + 8);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '"' | '\'' => {
                out.push('"');
                i += 1;
                while i < chars.len() && chars[i] != c {
                    match chars[i] {
                        '\\' if i + 1 < chars.len() => {
                            if chars[i + 1] == '\'' {
                                out.push('\'');
                            } else {
                                out.push('\\');
                                out.push(chars[i + 1]);
                            }
                            i += 2;
                            continue;
                        }
                        '"' => out.push_str("\\\""),
                        '\n' => out.push_str("\\n"),
                        '\t' => out.push_str("\\t"),
                        other => out.push(other),
                    }
                    i += 1;
                }
                out.push('"');
                i += 1;
            }
            ',' => {
                let next = chars[i + 1..].iter().find(|c| !c.is_whitespace());
                let trailing = matches!(next, Some('}' | ']'));
                if !trailing {
                    out.push(',');
                }
                i += 1;
            }
            c if c.is_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '-') {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                let bare_key = chars[i..].iter().find(|c| !c.is_whitespace()) == Some(&':');
                match word.as_str() {
                    "True" | "true" => out.push_str("true"),
                    "False" | "false" => out.push_str("false"),
                    "None" | "null" => out.push_str("null"),
                    _ if bare_key => {
                        out.push('"');
                        out.push_str(&word);
                        out.push('"');
                    }
                    _ => out.push_str(&word),
                }
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {

    fn xml_tools() -> Vec<Value> {
        vec![json!({"name": "edit_note", "input_schema": {"type": "object", "properties": {
            "path": {"type": "string"}, "lines": {"type": "array"}, "count": {"type": "integer"},
            "force": {"type": "boolean"}, "opts": {"type": "object"}, "text": {"type": "string"}}}})]
    }

    #[test]
    fn xml_calls_are_typed_by_the_offered_schema() {
        let body = "\n<function=edit_note>\n<parameter=path>\nPlan.md\n</parameter>\n<parameter=lines>\n[3, 4]\n</parameter>\n<parameter=count>\n2\n</parameter>\n<parameter=force>\ntrue\n</parameter>\n<parameter=opts>\n{\"a\": 1}\n</parameter>\n<parameter=text>\nline one\n\nline two\n</parameter>\n</function>\n";
        let calls = read_xml_calls(body, true, &xml_tools()).unwrap();
        assert_eq!(
            calls,
            [ToolCall {
                name: "edit_note".into(),
                arguments: json!({"path": "Plan.md", "lines": [3, 4], "count": 2, "force": true, "opts": {"a": 1}, "text": "line one\n\nline two"}),
            }]
        );
        let c = read_xml_calls("<function=edit_note>\n<parameter=path>\n42\n</parameter>\n</function>", true, &xml_tools()).unwrap();
        assert_eq!(c[0].arguments, json!({"path": "42"}), "a string that looks like a number stays a string");
        let c = read_xml_calls("<function=other>\n<parameter=n>\n42\n</parameter>\n</function>", true, &xml_tools()).unwrap();
        assert_eq!(c[0].arguments, json!({"n": "42"}), "an unknown tool's values are strings");
        let e = read_xml_calls("<function=edit_note>\n<parameter=count>\ntwo\n</parameter>\n</function>", true, &xml_tools()).unwrap_err();
        assert!(e.message.contains("count") && e.message.contains("integer"), "{}", e.message);
        assert!(read_xml_calls("<function=edit_note>\n<parameter=lines>\n[3, 4\n</parameter>\n</function>", true, &xml_tools()).is_err());
        let c = read_xml_calls("<function=edit_note>\n</function>", true, &[]).unwrap();
        assert_eq!(c[0].arguments, json!({}));
    }

    #[test]
    fn broken_xml_calls_are_errors() {
        let t = xml_tools();
        for (body, closed) in [
            ("", true),
            ("{\"name\": \"x\"}", true),
            ("<function=>\n</function>", true),
            ("<function=edit_note\n<parameter=path>\nA\n</parameter>", true),
            ("<function=edit_note>\n<parameter=path>\nA.md\n", true),
            ("<function=edit_note>\n<parameter=path>\nA\n</parameter>\n", false),
            ("<function=edit_note>\nhello\n</function>", true),
            ("<function=edit_note>\n<parameter=path>\nA\n</parameter>\n<parameter=path>\nB\n</parameter>\n</function>", true),
        ] {
            assert!(read_xml_calls(body, closed, &t).is_err(), "{body:?} closed {closed}");
        }
        assert!(
            read_xml_calls("<function=edit_note>\n<parameter=path>\nA\n</parameter>\n", true, &t).is_ok(),
            "the model closed the block: only </function> is missing"
        );
    }

    use super::*;
    use serde_json::json;

    fn one(body: &str) -> ToolCall {
        let mut c = read_calls(body, true).unwrap_or_else(|e| panic!("{body}: {}", e.message));
        assert_eq!(c.len(), 1, "{body}");
        c.remove(0)
    }

    #[test]
    fn repairs_what_small_models_write() {
        let want = ToolCall { name: "search".into(), arguments: json!({"query": "rope", "limit": 3}) };
        for body in [
            r#"{"name": "search", "arguments": {"query": "rope", "limit": 3}}"#,
            r"{'name': 'search', 'arguments': {'query': 'rope', 'limit': 3}}",
            "```json\n{\"name\": \"search\", \"arguments\": {\"query\": \"rope\", \"limit\": 3}}\n```",
            r#"{"name": "search", "arguments": {"query": "rope", "limit": 3,},}"#,
            r#"{"name": "search", "arguments": "{\"query\": \"rope\", \"limit\": 3}"}"#,
            r#"{"name": "search", "query": "rope", "limit": 3}"#,
            r#"{name: "search", arguments: {query: "rope", limit: 3}}"#,
            r#"{"name": "search", "arguments": {"query": "rope", "limit": 3}} I'll look now."#,
            r#"{"name": "search", "arguments": {"query": "rope", "limit": 3}"#,
            r#"{"type": "function", "function": {"name": "search", "arguments": {"query": "rope", "limit": 3}}}"#,
            r#"{"name": "search", "parameters": {"query": "rope", "limit": 3}}"#,
        ] {
            assert_eq!(one(body), want, "{body}");
        }
        assert_eq!(
            one(r#"{'name': 'x', 'arguments': {'ok': True, 'none': None, 'q': "it's"}}"#).arguments,
            json!({"ok": true, "none": null, "q": "it's"})
        );
        assert_eq!(one(r#"{'name': 'x', 'arguments': {'q': 'say "hi"\n'}}"#).arguments, json!({"q": "say \"hi\"\n"}));
        assert_eq!(one(r#"{"name": "list"}"#).arguments, json!({}));
    }

    #[test]
    fn reads_several_calls_in_one_block() {
        let c = read_calls("{\"name\": \"a\", \"arguments\": {}}\n{\"name\": \"b\", \"arguments\": {\"x\": 1}}", true).unwrap();
        assert_eq!(c.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        let c = read_calls(r#"[{"name": "a", "arguments": {}}, {"name": "b", "arguments": {}}]"#, true).unwrap();
        assert_eq!(c.len(), 2);
    }

    #[test]
    fn refuses_what_it_cannot_be_sure_of() {
        for (body, closed) in [
            ("", true),
            ("search for rope", true),
            (r#"{"arguments": {"q": 1}}"#, true),
            (r#"{"name": 3}"#, true),
            (r#"{"name": "a", "arguments": [1]}"#, true),
            (r#"{"name": "a", "arguments": {"q": "unterminated"#, true),
            (r#"{"name": "a", "arguments": {"q": 1}"#, false),
            (r#"{"name": "a", "arguments": {"q": 1} oops: {]"#, true),
        ] {
            assert!(read_calls(body, closed).is_err(), "{body}");
        }
        assert!(is_unparsed(&json!({ UNPARSED: "x" })));
    }
}
