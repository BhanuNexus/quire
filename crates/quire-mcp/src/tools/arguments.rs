// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde_json::{Map, Value, json};

use super::{ToolOutput, ToolSpec};

struct OldNames {
    tool: &'static str,
    names: &'static [&'static str],
}

const OLD_NAMES: &[OldNames] = &[
    OldNames { tool: "search", names: &["filters"] },
    OldNames { tool: "view", names: &["heading"] },
    OldNames { tool: "list", names: &["tag"] },
    OldNames { tool: "tasks", names: &["tag"] },
    OldNames { tool: "ask", names: &["k"] },
    OldNames { tool: "query_view", names: &["max_rows"] },
    OldNames { tool: "diff", names: &["from", "to"] },
    OldNames { tool: "proposals", names: &["mine"] },
    OldNames { tool: "append", names: &["under_heading"] },
    OldNames { tool: "edit_section", names: &["heading"] },
];

const LARGEST_EXACT_IN_A_FLOAT: f64 = 9_007_199_254_740_991.0;
const LEAST_LIKENESS_TO_SUGGEST: f64 = 0.6;

pub fn check(spec: &ToolSpec, args: &Value) -> Result<(), ToolOutput> {
    let none = Map::new();
    let accepted = spec.input_schema["properties"].as_object().unwrap_or(&none);
    for (name, value) in args.as_object().unwrap_or(&none) {
        match accepted.get(name) {
            Some(schema) => check_value(name, schema, value)?,
            None if is_old_name(spec.name, name) => {}
            None => return Err(unknown(spec.name, name, accepted)),
        }
    }
    Ok(())
}

pub fn with_whole_numbers(spec: &ToolSpec, args: &Value) -> Value {
    let mut args = args.clone();
    for (name, value) in args.as_object_mut().into_iter().flatten() {
        let schema = &spec.input_schema["properties"][name.as_str()];
        write_as_whole_number(schema, value);
        for item in value.as_array_mut().into_iter().flatten() {
            write_as_whole_number(&schema["items"], item);
        }
    }
    args
}

fn write_as_whole_number(schema: &Value, value: &mut Value) {
    if types_of(schema).contains(&"integer")
        && let Some(whole) = whole_number(value)
    {
        *value = whole.into();
    }
}

fn whole_number(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_f64().filter(|n| n.fract() == 0.0 && n.abs() <= LARGEST_EXACT_IN_A_FLOAT).map(|n| n as i64))
}

fn is_old_name(tool: &str, name: &str) -> bool {
    OLD_NAMES.iter().any(|old| old.tool == tool && old.names.contains(&name))
}

fn unknown(tool: &str, name: &str, accepted: &Map<String, Value>) -> ToolOutput {
    let likeness = |known: &str| strsim::normalized_levenshtein(known, name);
    let nearest = accepted
        .keys()
        .max_by(|a, b| likeness(a).total_cmp(&likeness(b)))
        .filter(|known| likeness(known) >= LEAST_LIKENESS_TO_SUGGEST)
        .map_or_default(|known| format!(" Did you mean `{known}`?"));
    let names: Vec<&str> = accepted.keys().map(String::as_str).collect();
    let takes = if names.is_empty() { "no arguments".to_owned() } else { names.join(", ") };
    ToolOutput::Err {
        code: "invalid_args",
        message: format!("`{tool}` has no argument `{name}`, so nothing was done.{nearest} It takes: {takes}."),
        structured: json!({ "argument": name, "accepted": names }),
    }
}

fn check_value(name: &str, schema: &Value, value: &Value) -> Result<(), ToolOutput> {
    if value.is_null() {
        return Ok(());
    }
    let types = types_of(schema);
    if !types.is_empty() && !types.iter().any(|expected| has_type(value, expected, schema)) {
        let wanted: Vec<&str> = types.iter().filter(|t| **t != "null").map(|t| in_words(t)).collect();
        return Err(invalid(name, &format!("must be {}, not {}", wanted.join(" or "), in_words(type_name(value)))));
    }
    let choices = schema["enum"].as_array().map_or_default(Vec::as_slice);
    if !choices.is_empty() && !choices.contains(value) {
        let choices: Vec<String> = choices.iter().map(Value::to_string).collect();
        return Err(invalid(name, &format!("must be one of {}, not {value}", choices.join(", "))));
    }
    for (at, item) in value.as_array().into_iter().flatten().enumerate() {
        check_value(&format!("{name}[{at}]"), &schema["items"], item)?;
    }
    Ok(())
}

fn invalid(name: &str, why: &str) -> ToolOutput {
    ToolOutput::Err { code: "invalid_args", message: format!("`{name}` {why}."), structured: json!({ "argument": name }) }
}

fn types_of(schema: &Value) -> Vec<&str> {
    match &schema["type"] {
        Value::String(one) => vec![one],
        Value::Array(several) => several.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn has_type(value: &Value, expected: &str, schema: &Value) -> bool {
    match expected {
        "integer" => whole_number(value).is_some(),
        "number" => value.is_number(),
        "array" => value.is_array() || is_a_lone_item(value, schema),
        _ => type_name(value) == expected,
    }
}

fn is_a_lone_item(value: &Value, list_schema: &Value) -> bool {
    value.is_string() && types_of(&list_schema["items"]).contains(&"string")
}

const fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn in_words(type_name: &str) -> &'static str {
    match type_name {
        "integer" => "a whole number",
        "number" => "a number",
        "string" => "a string",
        "boolean" => "true or false",
        "array" => "a list",
        "object" => "an object",
        _ => "null",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ToolRegistry;

    fn message(tool: &str, args: &Value) -> Option<String> {
        match check(ToolRegistry::standard().get(tool).unwrap().spec(), args) {
            Ok(()) => None,
            Err(ToolOutput::Err { code: "invalid_args", message, .. }) => Some(message),
            Err(other) => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_mistyped_argument_is_named_with_the_nearest_one() {
        let said = message("search", &json!({"query": "rope", "foldr": "Projects/"})).unwrap();
        assert!(said.contains("no argument `foldr`") && said.contains("Did you mean `folder`?"), "{said}");
        let said = message("search", &json!({"query": "rope", "xyz": 1})).unwrap();
        assert!(!said.contains("Did you mean") && said.contains("It takes: ") && said.contains("max_tokens"), "{said}");
    }

    #[test]
    fn a_value_of_the_wrong_type_or_outside_the_choices_is_refused() {
        assert_eq!(message("search", &json!({"query": "rope", "limit": "5"})).unwrap(), "`limit` must be a whole number, not a string.");
        assert_eq!(
            message("search", &json!({"query": "rope", "kind": "pdf"})).unwrap(),
            "`kind` must be one of \"notes\", \"attachments\", \"all\", not \"pdf\"."
        );
        assert_eq!(message("search", &json!({"query": "rope", "tags": ["a", 1]})).unwrap(), "`tags[1]` must be a string, not a number.");
    }

    #[test]
    fn a_lone_text_for_a_list_null_and_old_names_are_taken() {
        assert_eq!(message("search", &json!({"query": "rope", "tags": "cs", "limit": null, "filters": {"folder": "a/"}})), None);
    }

    #[test]
    fn old_names_are_of_tools_that_exist_and_are_not_current_names() {
        let registry = ToolRegistry::standard();
        for old in OLD_NAMES {
            let spec = registry.get(old.tool).unwrap().spec();
            assert!(old.names.iter().all(|name| spec.input_schema["properties"].get(name).is_none()), "{}", old.tool);
        }
    }

    #[test]
    fn a_float_without_a_fraction_is_a_whole_number() {
        let registry = ToolRegistry::standard();
        let spec = registry.get("search").unwrap().spec();
        let args = json!({"query": "rope", "limit": 5.0});
        assert!(check(spec, &args).is_ok());
        assert_eq!(with_whole_numbers(spec, &args), json!({"query": "rope", "limit": 5}));
        assert!(check(spec, &json!({"query": "rope", "limit": 5.5})).is_err());
    }

    #[test]
    fn every_example_in_a_description_is_accepted() {
        for tool in ToolRegistry::standard().all() {
            let spec = tool.spec();
            let (_, examples) = spec.description.split_once("Example").unwrap();
            let parsed: Vec<Value> = examples
                .match_indices('{')
                .filter_map(|(at, _)| serde_json::Deserializer::from_str(&examples[at..]).into_iter::<Value>().next()?.ok())
                .take(1)
                .collect();
            for example in &parsed {
                assert!(check(spec, example).is_ok(), "{}: {example}", spec.name);
            }
            assert!(!parsed.is_empty() || spec.name == "query_view", "{} shows its arguments", spec.name);
        }
    }
}
