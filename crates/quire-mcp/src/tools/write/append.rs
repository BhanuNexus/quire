// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! The write tool `append`, which appends to a note.
//!
//! Its definition (name, schema, description) and its handler sit together.

use super::{
    Access, Annotations, CallExt, EXPECTED, EditOp, Tool, ToolCx, ToolOutput, Value, edit, json, opt_any, outcome_schema, req, text_props,
    tool,
};

pub(super) fn register() -> Box<dyn Tool> {
    let o = outcome_schema;
    tool(
        "append",
        "Append",
        "Add text at the end of a note, or at the end of a section. Example: {\"path\": \"wiki/log.md\", \"text\": \"- 2026-11-02: ingested paper X\"}.",
        json!({"type": "object", "properties": text_props(json!({
                "path": {"type": "string"}, "text": {"type": "string"}, "section": {"type": "string", "description": "Append at the end of this section instead."},
                "expected_version": {"type": "string", "description": EXPECTED}})), "required": ["path", "text"]}),
        o(),
        Annotations::WRITE,
        Access::Write,
        append,
    )
}

fn append(cx: &ToolCx<'_>, ext: &CallExt<'_>, a: &Value) -> ToolOutput {
    match req(a, "text") {
        Ok(text) => edit(cx, ext, a, "append", &EditOp::Append { text, under: opt_any(a, &["section", "under_heading"]) }),
        Err(e) => e,
    }
}
