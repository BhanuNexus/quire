// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::*;

pub(super) fn register() -> Box<dyn Tool> {
    let r = Annotations::READ;
    tool(
        "search",
        "Search notes",
        "Find the sections of notes that match a query, by keywords and meaning. When few notes have every word of a longer query, notes with its rarer words follow, marked `match: \"partial\"`. Each hit names the note, the heading and the line range, so you can `view` just that part: view {path, lines}. Supports \"phrases\", #tags and -exclusions in the query. Example: {\"query\": \"rope undo\", \"folder\": \"Projects/\", \"tags\": [\"cs\"]}. Results are bounded by max_tokens; pass next_cursor back as cursor for more. Just after the server starts, `meaning: \"loading\"` says meaning search isn't ready yet and the hits are by keyword only.",
        schema!({"type": "object", "properties": {
                "query": {"type": "string", "description": "What to look for."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 50, "default": 10},
                "folder": {"type": "string", "description": "Folder prefix, e.g. \"Projects/\"."},
                "tags": {"type": "array", "items": {"type": "string"}, "description": "Every tag must be on the note."},
                "where": {"type": "string", "description": "A property filter, e.g. \"status != done\"."},
                "since": {"type": "string", "description": "RFC 3339, YYYY-MM-DD (a UTC day), or a time back from now: 30m, 24h, 7d, 2w"},
                "until": {"type": "string", "description": "As since; a date takes in that whole UTC day"},
                "kind": {"type": "string", "enum": ["notes", "attachments", "all"], "default": "notes"},
                "max_tokens": {"type": "integer", "default": 2000},
                "cursor": {"type": "string"}}, "required": ["query"]}),
        schema!({"type": "object", "properties": {
                "hits": {"type": "array", "items": {"type": "object", "properties": {
                    "uri": {"type": "string"}, "path": {"type": "string"}, "title": {"type": "string"}, "heading": {"type": ["string", "null"]},
                    "lines": {"type": "array", "items": {"type": "integer"}}, "snippet": {"type": "string"}, "score": {"type": "number"},
                    "by_meaning": {"type": "boolean"},
                    "match": {"type": "string", "enum": ["all", "partial", "meaning"], "description": "all: every word of the query; partial: some of its words (ranked below); meaning: by meaning only."},
                    "modified": {"type": ["string", "null"]}, "version": {"type": "string"},
                    "last_actor": {"type": "string"}, "trust": {"type": "string", "enum": ["trusted", "untrusted"]},
                    "doubts": {"type": "array", "items": {"type": "object"}, "description": "Sentences in these lines that are marked false, or rest on one that is."}}}},
                "next_cursor": {"type": ["string", "null"]}, "truncated": {"type": "boolean"},
                "indexing": {"type": "object", "description": "Present while PDFs are still being read: PDF pages may be missing.",
                    "properties": {"done": {"type": "integer"}, "total": {"type": "integer"}}},
                "meaning": {"type": "string", "enum": ["loading"], "description": "Present while meaning search is still loading: the hits are by keyword only."},
                "corrected": {"type": "array", "description": "Words no note has, with stand-ins"}}, "required": ["hits"]}),
        r,
        Access::Read,
        search,
    )
}

fn search_filters(cx: &ToolCx<'_>, a: &Value) -> Result<SearchFilters, ToolOutput> {
    let now = cx.agent.now_ms();
    Ok(SearchFilters {
        folder: opt_any(a, &["folder", "filters.folder"]),
        tags: list_any(a, &["tags", "filters.tags"]).into_iter().map(|t| t.trim_start_matches('#').to_string()).collect(),
        where_: opt_any(a, &["where", "filters.where"]),
        modified_after: time_any(a, &["since", "filters.since", "filters.modified_after"], now)?,
        modified_before: until_any(a, &["until", "filters.until", "filters.modified_before"], now)?,
        kind: match opt_any(a, &["kind", "filters.kind"]).as_deref() {
            Some("attachments") => SearchKind::Attachments,
            Some("all") => SearchKind::All,
            _ => SearchKind::Notes,
        },
    })
}

fn search(cx: &ToolCx<'_>, ext: &CallExt<'_>, a: &Value) -> ToolOutput {
    let query = match req(a, "query") {
        Ok(q) if !q.trim().is_empty() => q,
        Ok(_) => return ToolOutput::error("invalid_args", "`query` is empty."),
        Err(e) => return e,
    };
    let limit = int(a, "limit", 10, 1, 50);
    let budget = bounds::max_tokens(a, 2_000);
    let filters = match search_filters(cx, a) {
        Ok(f) => f,
        Err(e) => return e,
    };
    if let Err(e) = filters.validate() {
        return ToolOutput::error("invalid_args", format!("`where` isn't valid: {e}"));
    }
    let fingerprint = format!("q:{}", ContentHash::of(&format!("{query}\u{1}{filters:?}\u{1}{limit}")).hex());
    let skip = match bounds::start(a, &fingerprint) {
        Start::Beginning => 0,
        Start::At(n) => n,
        Start::Stale => return stale(&fingerprint),
    };
    let vis = cx.visibility();
    let ix = cx.index.scoped(vis.fingerprint(), vis.predicate());
    let meaning_loading = ix.meaning_loading();
    let mut hits = ix.search_sections(&query, &filters, limit);
    hits.retain(|h| visible(cx, &h.path));
    let mut rows = Vec::new();
    for h in hits.iter().skip(skip) {
        let src = ix.source(&h.path).unwrap_or_default().to_string();
        let (untrusted, origin) = trust(cx, &h.path, &src);
        let title = ix.get(&h.path).map_or_default(|r| r.title.clone());
        let sec = h.heading.as_deref().map_or_default(|x| format!(" › {x}"));
        let how = if h.by_meaning {
            " (by meaning)"
        } else if h.partial {
            " (some of the words)"
        } else {
            ""
        };
        let snippet = if untrusted { fence_untrusted(&h.path, origin.as_deref(), &h.snippet) } else { h.snippet.clone() };
        let doubts =
            false_claims::doubts_in(cx, &h.path, &src, &false_claims::bytes_of_lines(&src, h.lines.0 as usize, h.lines.1 as usize));
        let line = if h.page.is_some() {
            format!("- {}{how}\n  {}", h.place(), snippet.replace('\n', "\n  "))
        } else {
            format!("- {}{sec} (lines {}–{}){how}\n  {}", h.path, h.lines.0, h.lines.1, snippet.replace('\n', "\n  "))
        };
        let st = json!({
            "uri": note_uri(&h.path), "path": h.path, "title": title, "heading": h.heading, "lines": [h.lines.0, h.lines.1],
            "snippet": h.snippet, "score": h.score, "by_meaning": h.by_meaning,
            "match": if h.by_meaning { "meaning" } else if h.partial { "partial" } else { "all" }, "modified": modified_ms(cx, ix.modified(&h.path), &h.path).map(iso),
            "version": ContentHash::of(&src), "last_actor": last_actor(cx, &h.path, &src),
            "trust": if untrusted { "untrusted" } else { "trusted" },
        });
        let line = if doubts.warning.is_empty() { line } else { format!("{line}\n  {}", doubts.warning.trim_end().replace('\n', "\n  ")) };
        let mut st = st;
        if !doubts.listed.is_empty() {
            st["doubts"] = doubts.listed.into();
        }
        if let Some(p) = h.page {
            st["page"] = json!(p);
        }
        rows.push((line, st, h.path.clone()));
    }
    let n = bounds::fit(rows.iter().map(|r| r.0.as_str()), budget);
    let truncated = n < rows.len();
    let next = truncated.then(|| Cursor::at(skip + n, fingerprint.clone()).encode());
    let shown = &rows[..n];
    let mut text =
        if shown.is_empty() { "No matching notes.".to_string() } else { shown.iter().map(|r| r.0.as_str()).collect::<Vec<_>>().join("\n") };
    if let Some(c) = &next {
        write!(text, "\n… more results: call search again with cursor=\"{c}\"").expect("a String takes any text");
    }
    let links = shown.iter().map(|r| note_link(&r.2)).collect();
    let mut st = json!({"hits": shown.iter().map(|r| r.1.clone()).collect::<Vec<_>>(), "next_cursor": next, "truncated": truncated});
    let corrected = if shown.is_empty() || filters.kind == SearchKind::Attachments { Vec::new() } else { ix.corrections(&query) };
    for c in &corrected {
        write!(text, "\n(No note you can read has \"{}\": searched for \"{}\" instead.)", c.written, c.read_as.join("\" or \""))
            .expect("a String takes any text");
    }
    if !corrected.is_empty() {
        st["corrected"] = corrected.iter().map(|c| json!({"written": c.written, "read_as": c.read_as})).collect();
    }
    if let Some((done, total)) = ext.pdf_indexing.filter(|_| filters.kind != SearchKind::Notes) {
        st["indexing"] = json!({"done": done, "total": total});
        let of = if total == 0 { String::new() } else { format!(" ({done} of {total} read)") };
        write!(text, "\n(Quire is still reading the vault's PDFs{of}: PDF pages may be missing. Search again in a moment.)")
            .expect("a String takes any text");
    }
    if meaning_loading {
        st["meaning"] = json!("loading");
        write!(
            text,
            "\n(Meaning search is still loading: these are keyword results only. Search again in a moment for results by meaning too.)"
        )
        .expect("a String takes any text");
    }
    ToolOutput::ok(text, st).with_links(links)
}
