// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! `quire-view` blocks: saved queries over note properties.
//!
//! ````text
//! ```quire-view
//! from: "#project"          # tag, folder ("Projects/"), "all" or "tasks"
//! where: status != done and due < 2026-12-01 and author.name = Ada
//! sort: due asc
//! group: status
//! layout: kanban            # table | list | kanban | calendar | agenda | timeline | map
//! fields: [title, status, due, tags]
//! date: due
//! new: Templates/Project.md # a "+ New" button: a note from this template
//! swimlanes: priority       # kanban rows by a second property
//! color.doing: blue         # a column's colour
//! order.doing: [Tasks/B.md, Tasks/A.md]   # cards placed by hand, per column
//! ```
//! ````
//!
//! A spec is plain text inside a fenced block, so the note stays portable
//! Markdown. [`run`] evaluates it against the read model. Fields may be
//! dotted paths into nested front matter (`author.name`). `from: tasks`
//! lists tasks instead of notes (fields `text, status, due, scheduled,
//! start, done, priority, recurrence, path, note, tags`, and for 0.11
//! `time_spent, time_estimate, contexts, projects`). Dates compare
//! against `today`, `tomorrow`, `yesterday` and `today+7d`.
//!
//! [`dataview`] and [`tasks_query`] translate Obsidian's Dataview and Tasks
//! query blocks into view specs, saying what they can't translate.

use std::cmp::Ordering;

use quire_markdown::Task;
use quire_markdown::frontmatter::{self, Value};
use quire_vault::NotePath;

use crate::{Index, NoteRecord};

/// The fence info string that marks a view block.
pub const FENCE: &str = "quire-view";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layout {
    #[default]
    Table,
    List,
    Kanban,
    Calendar,
    /// Overdue, today, the next seven days, later, no date.
    Agenda,
    /// By date, oldest first.
    Timeline,
    /// Pins on a world outline, from `lat`/`lng` or `location: [lat, lng]`.
    Map,
}

impl Layout {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Table => "table",
            Self::List => "list",
            Self::Kanban => "kanban",
            Self::Calendar => "calendar",
            Self::Agenda => "agenda",
            Self::Timeline => "timeline",
            Self::Map => "map",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    All,
    Tag(String),
    Folder(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    Gt,
    Lt,
    Ge,
    Le,
    Contains,
    Exists,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    pub field: String,
    pub op: Op,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewSpec {
    /// Any of these (an empty list means all notes).
    pub from: Vec<Source>,
    /// All of these.
    pub filters: Vec<Filter>,
    pub sort: Option<(String, bool)>,
    pub group: Option<String>,
    pub layout: Layout,
    pub fields: Vec<String>,
    pub date: Option<String>,
    /// Kanban column order; other values are appended.
    pub columns: Vec<String>,
    pub limit: Option<usize>,
    /// Rows are tasks (`from: tasks`) rather than notes.
    pub tasks: bool,
    /// Template for the "+ New" button (`new: Templates/Project.md`).
    pub new: Option<String>,
    /// Kanban rows (swimlanes) by this field.
    pub lanes: Option<String>,
    /// Column colours (`color.doing: blue`), by column.
    pub colors: Vec<(String, String)>,
    /// Cards placed by hand (`order.doing: [a, b]`): card ids by column.
    /// Cards not listed follow, in the view's sort order.
    pub order: Vec<(String, Vec<String>)>,
}

impl Default for ViewSpec {
    fn default() -> Self {
        Self {
            from: Vec::new(),
            filters: Vec::new(),
            sort: None,
            group: None,
            layout: Layout::Table,
            fields: vec!["title".into()],
            date: None,
            columns: Vec::new(),
            limit: None,
            tasks: false,
            new: None,
            lanes: None,
            colors: Vec::new(),
            order: Vec::new(),
        }
    }
}

fn strip_comment(v: &str) -> &str {
    // `# comment` after whitespace, outside quotes.
    let mut in_quote = None;
    for (i, c) in v.char_indices() {
        match c {
            '"' | '\'' if in_quote == Some(c) => in_quote = None,
            '"' | '\'' if in_quote.is_none() => in_quote = Some(c),
            '#' if in_quote.is_none() && i > 0 && v[..i].ends_with([' ', '\t']) => return v[..i].trim_end(),
            _ => {}
        }
    }
    v.trim_end()
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2 && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\''))) {
        s[1..s.len() - 1].to_string()
    } else {
        s.to_string()
    }
}

fn list(v: &str) -> Vec<String> {
    let v = v.trim();
    let inner = v.strip_prefix('[').and_then(|x| x.strip_suffix(']')).unwrap_or(v);
    inner.split(',').map(unquote).filter(|s| !s.is_empty()).map(|s| s.to_lowercase()).collect()
}

/// `key: value`, where a quoted part of the key (`order."a: b"`) may hold `:`.
fn split_line(t: &str) -> Option<(&str, &str)> {
    let mut quote = false;
    let mut esc = false;
    for (i, c) in t.char_indices() {
        match c {
            _ if esc => esc = false,
            '\\' if quote => esc = true,
            '"' => quote = !quote,
            ':' if !quote => return Some((&t[..i], &t[i + 1..])),
            _ => {}
        }
    }
    None
}

/// Card ids in `[a, "b, c"]`, case kept.
fn id_list(v: &str) -> Vec<String> {
    let v = v.trim();
    let inner = v.strip_prefix('[').and_then(|x| x.strip_suffix(']')).unwrap_or(v);
    let mut out = Vec::new();
    let (mut cur, mut quote, mut esc) = (String::new(), false, false);
    for c in inner.chars() {
        match c {
            _ if esc => {
                cur.push(c);
                esc = false;
            }
            '\\' if quote => esc = true,
            '"' => quote = !quote,
            ',' if !quote => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// `[a, "b, c"]`: the value of an `order.<column>` line.
pub fn format_id_list(ids: &[String]) -> String {
    let items: Vec<String> = ids
        .iter()
        .map(|i| {
            if i.contains([',', '"', '[', ']', '\\', '#']) || i != i.trim() {
                format!("\"{}\"", i.replace('\\', "\\\\").replace('"', "\\\""))
            } else {
                i.clone()
            }
        })
        .collect();
    format!("[{}]", items.join(", "))
}

/// A column named in `order.<column>` / `color.<column>`: `(none)` is the
/// column of rows without a value; quotes are taken off.
fn column_name(raw: &str) -> String {
    let raw = raw.trim();
    let c = match raw.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        Some(inner) if raw.len() >= 2 => {
            let mut out = String::new();
            let mut esc = false;
            for ch in inner.chars() {
                match ch {
                    _ if esc => {
                        out.push(ch);
                        esc = false;
                    }
                    '\\' => esc = true,
                    _ => out.push(ch),
                }
            }
            out
        }
        _ => unquote(raw),
    };
    if c == "(none)" { String::new() } else { c }
}

/// How a column is written in `order.<column>` (the inverse of `column_name`).
pub fn column_key(column: &str) -> String {
    if column.is_empty() {
        "(none)".into()
    } else if column.contains([':', '#', '"', '\'', '\\']) || column != column.trim() {
        // Quotes and backslashes are escaped, so every name reads back as
        // itself (0.11 review L11: `"` became `'`, and its order was lost).
        format!("\"{}\"", column.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        column.to_string()
    }
}

fn parse_filter(clause: &str) -> Result<Filter, String> {
    let c = clause.trim();
    for (word, op) in [(" exists", Op::Exists), (" missing", Op::Missing)] {
        if let Some(f) = c.strip_suffix(word) {
            return Ok(Filter { field: f.trim().to_lowercase(), op, value: String::new() });
        }
    }
    if let Some((f, v)) = c.split_once(" contains ") {
        return Ok(Filter { field: f.trim().to_lowercase(), op: Op::Contains, value: unquote(v) });
    }
    for (sym, op) in [("!=", Op::Ne), (">=", Op::Ge), ("<=", Op::Le), ("=", Op::Eq), (">", Op::Gt), ("<", Op::Lt)] {
        if let Some((f, v)) = c.split_once(sym) {
            let field = f.trim().to_lowercase();
            if field.is_empty() {
                break;
            }
            return Ok(Filter { field, op, value: unquote(v) });
        }
    }
    Err(format!("can't read the condition “{c}” (try: status != done)"))
}

/// Parse a lone condition, as callers pass it in a `where` argument
/// (`status != done and due < today`): a spec with only those filters.
///
/// A line break is refused: spliced into `where: …`, it would start new
/// keys (`limit:`, `sort:`) that cut the rows before a caller filters them
/// for what it may show, and how many were cut says what it may not.
pub fn parse_where(condition: &str) -> Result<ViewSpec, String> {
    if condition.contains(['\n', '\r']) {
        return Err("a condition is one line: remove the line break".to_string());
    }
    let spec = parse(&format!("where: {condition}"))?;
    Ok(ViewSpec { filters: spec.filters, ..ViewSpec::default() })
}

/// Parse a view block's body.
pub fn parse(src: &str) -> Result<ViewSpec, String> {
    let mut spec = ViewSpec::default();
    for line in src.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let Some((k, v)) = split_line(t) else {
            return Err(format!("expected “key: value”, found “{t}”"));
        };
        let v = strip_comment(v.trim());
        let key = k.trim();
        let column = |p: &str| key.get(..p.len()).filter(|h| h.eq_ignore_ascii_case(p)).map(|_| column_name(&key[p.len()..]));
        if let Some(col) = column("order.") {
            spec.order.push((col, id_list(v)));
            continue;
        }
        if let Some(col) = column("color.").or_else(|| column("colour.")) {
            spec.colors.push((col, unquote(v)));
            continue;
        }
        match key.to_lowercase().as_str() {
            "from" => {
                spec.from = v
                    .split(" or ")
                    .flat_map(|part| part.split(','))
                    .map(unquote)
                    .filter(|s| !s.is_empty())
                    .filter_map(|s| match s.as_str() {
                        "all" | "*" => None,
                        t if t.eq_ignore_ascii_case("tasks") => {
                            spec.tasks = true;
                            None
                        }
                        t if t.starts_with('#') => Some(Source::Tag(t[1..].to_string())),
                        "./" => Some(Source::Folder(".".to_string())),
                        f => Some(Source::Folder(f.trim_end_matches('/').to_string())),
                    })
                    .collect();
            }
            "where" | "filter" => {
                for clause in v.split(" and ") {
                    spec.filters.push(parse_filter(clause)?);
                }
            }
            "sort" => {
                let mut parts = v.split_whitespace();
                let field = parts.next().ok_or("sort needs a field")?.to_lowercase();
                let desc = matches!(parts.next(), Some(d) if d.eq_ignore_ascii_case("desc"));
                spec.sort = Some((field, desc));
            }
            "group" | "group_by" => spec.group = Some(unquote(v).to_lowercase()),
            "layout" | "view" => {
                spec.layout = match unquote(v).to_lowercase().as_str() {
                    "table" => Layout::Table,
                    "list" => Layout::List,
                    "kanban" | "board" => Layout::Kanban,
                    "calendar" => Layout::Calendar,
                    "agenda" => Layout::Agenda,
                    "timeline" => Layout::Timeline,
                    "map" => Layout::Map,
                    other => return Err(format!("unknown layout “{other}” (table, list, kanban, calendar, agenda, timeline, map)")),
                }
            }
            "fields" | "columns_shown" => {
                spec.fields = list(v);
                if spec.fields.is_empty() {
                    spec.fields.push("title".into());
                }
            }
            "date" => spec.date = Some(unquote(v).to_lowercase()),
            "columns" => spec.columns = list(v).into_iter().map(|c| if c == "(none)" { String::new() } else { c }).collect(),
            "limit" => spec.limit = Some(v.trim().parse().map_err(|_| format!("limit must be a number, found “{v}”"))?),
            "new" => spec.new = Some(unquote(v)).filter(|t| !t.is_empty()),
            "swimlanes" | "lanes" | "swimlane" => spec.lanes = Some(unquote(v).to_lowercase()).filter(|t| !t.is_empty()),
            other => return Err(format!("unknown key “{other}”")),
        }
    }
    if spec.layout == Layout::Kanban && spec.group.is_none() {
        spec.group = Some("status".into());
    }
    if matches!(spec.layout, Layout::Calendar | Layout::Agenda | Layout::Timeline) && spec.date.is_none() {
        spec.date = Some(spec.sort.as_ref().map_or_else(|| "date".into(), |s| s.0.clone()));
    }
    if spec.tasks && spec.fields == ["title"] {
        spec.fields = vec!["text".into()];
    }
    Ok(spec)
}

/// A field's value for a note: built-ins first, then front matter.
pub fn field(r: &NoteRecord, name: &str) -> Option<String> {
    let v = match name {
        "title" => r.title.clone(),
        "name" => r.name.clone(),
        "path" | "file" => r.path.as_str().to_string(),
        "folder" => r.path.folder().to_string(),
        "tags" if !r.tags.is_empty() => r.tags.join(", "),
        "tasks" => r.tasks.len().to_string(),
        "open_tasks" => r.tasks.iter().filter(|t| !t.done).count().to_string(),
        "done_tasks" => r.tasks.iter().filter(|t| t.done).count().to_string(),
        "words" => r.stats.words.to_string(),
        "links" => r.links.len().to_string(),
        "outlinks" | "file.links" | "file.outlinks" => {
            let v = outlinks(r, None);
            return (!v.is_empty()).then(|| v.join(", "));
        }
        _ => {
            return property(r, name).map(Value::display).filter(|s| !s.is_empty()).or_else(|| {
                // 0.12: an inline field holding links (`up:: [[X]]`) reads as its targets.
                let v = typed_targets(r, name);
                (!v.is_empty()).then(|| v.join(", "))
            });
        }
    };
    Some(v)
}

/// The notes a note links to (names as written, each once); with `field`,
/// only links in that field (`up`, `supports`).
pub fn outlinks(r: &NoteRecord, field: Option<&str>) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for l in r.links.iter().filter(|l| l.is_internal() && !l.target.is_empty()) {
        if field.is_some_and(|f| l.field.as_deref() != Some(f)) {
            continue;
        }
        if !v.iter().any(|t| t.eq_ignore_ascii_case(&l.target)) {
            v.push(l.target.clone());
        }
    }
    v
}

/// The targets of the links in field `name` (front matter or inline;
/// `outlinks.<type>` for one type), each once.
pub fn typed_targets(r: &NoteRecord, name: &str) -> Vec<String> {
    let key = quire_markdown::fields::normalize_key(name);
    if let Some(f) = key.strip_prefix("outlinks.").or_else(|| key.strip_prefix("file.links.")) {
        return outlinks(r, Some(f));
    }
    if !r.links.iter().any(|l| l.field.as_deref() == Some(key.as_str())) {
        return Vec::new();
    }
    outlinks(r, Some(&key))
}

/// Equal ignoring case, or naming the same note (`[[Rope|r]]` = `Rope`).
fn same_value(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || link_target(a).eq_ignore_ascii_case(link_target(b))
}

/// A value as a link target: `[[X|y]]` and `[[X#h]]` → `X`; other text as it is.
fn link_target(v: &str) -> &str {
    let t = v.trim().trim_start_matches('!');
    match t.strip_prefix("[[").and_then(|x| x.strip_suffix("]]")) {
        Some(inner) => inner.split(['|', '#']).next().unwrap_or(inner).trim(),
        None => v,
    }
}

/// A front-matter value by name or dotted path (`author.name`), ignoring case.
pub fn property<'a>(r: &'a NoteRecord, name: &str) -> Option<&'a Value> {
    let ci =
        |m: &'a std::collections::BTreeMap<String, Value>, k: &str| m.iter().find(|(key, _)| key.eq_ignore_ascii_case(k)).map(|(_, v)| v);
    if let Some(v) = ci(&r.properties, name) {
        return Some(v);
    }
    let mut parts = name.split('.');
    let mut v = ci(&r.properties, parts.next()?)?;
    for p in parts {
        v = ci(v.as_map()?, p)?;
    }
    Some(v)
}

fn list_values(r: &NoteRecord, name: &str) -> Vec<String> {
    if name == "tags" {
        return r.tags.clone();
    }
    if matches!(name, "outlinks" | "file.links" | "file.outlinks") {
        return outlinks(r, None);
    }
    match property(r, name) {
        Some(Value::List(v)) => v.clone(),
        Some(v) => vec![v.display()],
        None => {
            let typed = typed_targets(r, name);
            if typed.is_empty() { field(r, name).into_iter().collect() } else { typed }
        }
    }
}

/// Compare as numbers, then dates/strings (ISO dates sort as strings).
pub fn compare(a: &str, b: &str) -> Ordering {
    SortValue::of(a).cmp_to(&SortValue::of(b))
}

/// A value as [`compare`] sees it, worked out once for a sort.
struct SortValue {
    number: Option<f64>,
    lower: String,
}

impl SortValue {
    fn of(v: &str) -> Self {
        Self { number: v.trim().parse::<f64>().ok(), lower: v.to_lowercase() }
    }

    fn cmp_to(&self, other: &Self) -> Ordering {
        match (self.number, other.number) {
            (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
            _ => self.lower.cmp(&other.lower),
        }
    }
}

/// Days since 1970-01-01 for a civil date (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// `YYYY-MM-DD` moved by `days`.
fn add_days(date: &str, days: i64) -> Option<String> {
    if !frontmatter::is_date(date) {
        return None;
    }
    let num = |r: std::ops::Range<usize>| date.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (y, m, d) = civil_from_days(days_from_civil(y, m, d) + days);
    Some(format!("{y:04}-{m:02}-{d:02}"))
}

/// `today`, `tomorrow`, `yesterday`, `today+7d`, `today-1w` as a date; other values as they are.
pub fn resolve_date(value: &str, today: &str) -> String {
    let v = value.trim().to_ascii_lowercase();
    let offset = match v.as_str() {
        "today" => Some(0),
        "tomorrow" => Some(1),
        "yesterday" => Some(-1),
        _ => v.strip_prefix("today").and_then(|rest| {
            let (sign, rest) = match rest.as_bytes().first() {
                Some(b'+') => (1, &rest[1..]),
                Some(b'-') => (-1, &rest[1..]),
                _ => return None,
            };
            let unit = rest.chars().last()?;
            let n: i64 = rest[..rest.len() - 1].parse().ok()?;
            let days = match unit {
                'd' => n,
                'w' => n * 7,
                _ => return None,
            };
            Some(sign * days)
        }),
    };
    offset.and_then(|d| add_days(today, d)).unwrap_or_else(|| value.to_string())
}

/// What a filter needs from a row (a note or a task).
trait Fields {
    fn get(&self, name: &str) -> Option<String>;
    fn list(&self, name: &str) -> Vec<String>;
}

impl Fields for NoteRecord {
    fn get(&self, name: &str) -> Option<String> {
        field(self, name)
    }
    fn list(&self, name: &str) -> Vec<String> {
        list_values(self, name)
    }
}

fn matches(r: &impl Fields, f: &Filter, today: &str) -> bool {
    let want = resolve_date(&f.value, today);
    let have = r.get(&f.field);
    match f.op {
        Op::Exists => have.is_some(),
        Op::Missing => have.is_none(),
        Op::Contains => {
            let w = want.to_lowercase();
            let w = w.trim_start_matches('#');
            r.list(&f.field).iter().any(|v| v.to_lowercase().trim_start_matches('#') == w || same_value(v, w))
                || have.is_some_and(|h| h.to_lowercase().contains(w))
        }
        Op::Ne => have.is_none_or(|h| !same_value(&h, &want) && !r.list(&f.field).iter().any(|v| same_value(v, &want))),
        Op::Eq => have.is_some_and(|h| same_value(&h, &want) || r.list(&f.field).iter().any(|v| same_value(v, &want))),
        Op::Gt | Op::Lt | Op::Ge | Op::Le => {
            let Some(h) = have else { return false };
            // Dates compare by their day so `due < 2026-12-01` works with times.
            let h = if frontmatter::is_date(&h) && frontmatter::is_date(&want) { h[..10].to_string() } else { h };
            let o = compare(&h, &want);
            match f.op {
                Op::Gt => o == Ordering::Greater,
                Op::Lt => o == Ordering::Less,
                Op::Ge => o != Ordering::Less,
                _ => o != Ordering::Greater,
            }
        }
    }
}

/// A task as a row of a `from: tasks` view.
struct TaskFields<'a> {
    note: &'a NoteRecord,
    task: Task,
    /// For a task note: what the note says beyond the task.
    info: Option<quire_plan::task_note::TaskNote>,
}

impl TaskFields<'_> {
    /// Minutes spent: a note's sessions, or an inline task's `[time:: …]`.
    fn spent(&self) -> Option<u32> {
        match &self.info {
            Some(n) => Some(n.spent(&quire_base::dates::now_local())).filter(|m| *m > 0),
            None => self.task.time_spent.as_deref().and_then(quire_plan::time::parse_duration),
        }
    }

    fn estimate(&self) -> Option<u32> {
        match &self.info {
            Some(n) => n.estimate,
            None => self.task.estimate.as_deref().and_then(quire_plan::time::parse_duration),
        }
    }

    /// A note's own status (`doing`), else open or done.
    fn status(&self) -> String {
        match &self.info {
            Some(n) if !n.status.is_empty() => n.status.clone(),
            _ => if self.task.done { "done" } else { "open" }.to_string(),
        }
    }
}

impl Fields for TaskFields<'_> {
    fn get(&self, name: &str) -> Option<String> {
        let t = &self.task;
        let v = match name {
            "text" | "description" | "title" => Some(t.text.clone()),
            "status" => Some(self.status()),
            "time_spent" | "spent" => self.spent().map(quire_plan::time::format_duration),
            "time_spent_minutes" => self.spent().map(|m| m.to_string()),
            "time_estimate" | "estimate" => self.estimate().map(quire_plan::time::format_duration),
            "time_estimate_minutes" => self.estimate().map(|m| m.to_string()),
            "contexts" => self.info.as_ref().map(|n| n.contexts.join(", ")),
            "projects" => self.info.as_ref().map(|n| n.projects.join(", ")),
            "completed" => Some(t.done.to_string()),
            "due" => t.due.clone(),
            "scheduled" => t.scheduled.clone(),
            "start" => t.start.clone(),
            "done" | "completion" => t.done_on.clone(),
            "created" => t.created.clone(),
            "priority" => Some(quire_markdown::tasks::priority_word(t.priority).to_string()),
            "priority_rank" => Some(quire_markdown::tasks::priority_rank(t.priority).to_string()),
            "recurrence" | "repeat" => t.recurrence.clone(),
            "reminder" => t.reminder.clone(),
            "time" => t.time_block.as_ref().map(|(a, b)| if b.is_empty() { a.clone() } else { format!("{a}–{b}") }),
            // When it's planned: due, else scheduled, else start; a time
            // block in a daily note (`2026-11-03.md`) is on that day.
            "date" => t
                .due
                .clone()
                .or_else(|| t.scheduled.clone())
                .or_else(|| t.start.clone())
                .or_else(|| t.time_block.as_ref().map(|_| self.note.name.clone()).filter(|n| frontmatter::is_date(n))),
            "path" | "file" => Some(self.note.path.as_str().to_string()),
            "note" => Some(self.note.title.clone()),
            "folder" => Some(self.note.path.folder().to_string()),
            "tags" => Some(task_tags(&t.text).join(", ")).filter(|s| !s.is_empty()),
            other => field(self.note, other.strip_prefix("note.").unwrap_or(other)),
        };
        v.filter(|s| !s.is_empty())
    }
    fn list(&self, name: &str) -> Vec<String> {
        match (name, &self.info) {
            ("tags", Some(n)) => n.tags.iter().cloned().chain(task_tags(&self.task.text)).collect(),
            ("tags", None) => task_tags(&self.task.text),
            // `status = open` and `status = done` still work on notes with their own statuses.
            ("status", Some(_)) => vec![self.status(), if self.task.done { "done" } else { "open" }.to_string()],
            ("contexts", Some(n)) => n.contexts.clone(),
            ("projects", Some(n)) => n.projects.clone(),
            _ => self.get(name).into_iter().collect(),
        }
    }
}

/// `#tags` in a task's text, without `#`.
fn task_tags(text: &str) -> Vec<String> {
    text.split_whitespace()
        .filter_map(|w| w.strip_prefix('#'))
        .map(|w| w.trim_end_matches(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '/'))).to_string())
        .filter(|w| !w.is_empty() && !w.bytes().all(|b| b.is_ascii_digit()))
        .collect()
}

/// A task note (`type: task`, or the `task` tag) as a task row (title is the text).
fn note_as_task(r: &NoteRecord) -> Option<quire_plan::task_note::TaskNote> {
    let prefs = quire_plan::task_note::TaskPrefs::default();
    quire_plan::task_note::read(&r.properties, &r.title, &prefs, quire_base::dates::now_local().offset().seconds())
}

/// A note's place on a map: `lat` and `lng` (or `lon`, `latitude`,
/// `longitude`), or `location: [lat, lng]` (also `coordinates`, or
/// `"lat, lng"` text). `None` when missing or out of range.
pub fn location(r: &NoteRecord) -> Option<(f64, f64)> {
    let num = |names: &[&str]| names.iter().find_map(|n| property(r, n)).and_then(Value::as_str).and_then(|s| s.trim().parse::<f64>().ok());
    let pair = num(&["lat", "latitude"]).zip(num(&["lng", "lon", "long", "longitude"])).or_else(|| {
        let v = ["location", "coordinates", "coords"].iter().find_map(|n| property(r, n))?;
        let parts: Vec<f64> = v.as_list().iter().filter_map(|x| x.trim().parse().ok()).collect();
        (parts.len() == 2).then(|| (parts[0], parts[1]))
    })?;
    ((-90.0..=90.0).contains(&pair.0) && (-180.0..=180.0).contains(&pair.1)).then_some(pair)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewRow {
    pub path: NotePath,
    pub title: String,
    /// One per `spec.fields`, "" when missing.
    pub cells: Vec<String>,
    /// Group key (kanban column), "" when missing.
    pub group: String,
    /// `YYYY-MM-DD` for calendar layout.
    pub date: Option<String>,
    /// For a `from: tasks` row: the task.
    pub task: Option<TaskRow>,
    /// Swimlane key (`swimlanes:`), "" when missing or not asked for.
    pub lane: String,
    /// What `order.<column>` lists: the note's path, or for an inline task
    /// `path#text`.
    pub id: String,
}

/// The task behind a row of a `from: tasks` view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRow {
    pub task: Task,
    /// A note with `type: task` rather than a checklist line.
    pub is_note: bool,
    /// The note's status as written, or `open`/`done`.
    pub status: String,
    /// Minutes spent and estimated.
    pub spent: Option<u32>,
    pub estimate: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ViewResult {
    pub rows: Vec<ViewRow>,
    /// Kanban columns in display order ("" = no value).
    pub groups: Vec<String>,
    /// Matches before `limit` was applied.
    pub total: usize,
    /// Swimlanes in display order, when the spec asks for them.
    pub lanes: Vec<String>,
}

/// Resolve `./x` against the folder of the note holding the view.
fn resolve_folder(f: &str, current: Option<&NotePath>) -> String {
    match f.strip_prefix("./").or_else(|| (f == ".").then_some("")) {
        Some(rest) => {
            let base = current.map_or("", |c| c.folder());
            let rest = rest.trim_end_matches('/');
            match (base.is_empty(), rest.is_empty()) {
                (true, _) => rest.to_string(),
                (false, true) => base.to_string(),
                (false, false) => format!("{base}/{rest}"),
            }
        }
        None => f.to_string(),
    }
}

fn in_folder(path: &str, folder: &str) -> bool {
    folder.is_empty()
        || (path.len() > folder.len() && path[..folder.len()].eq_ignore_ascii_case(folder) && path.as_bytes()[folder.len()] == b'/')
}

/// Agenda groups in display order.
pub const AGENDA_GROUPS: [&str; 5] = ["Overdue", "Today", "Next 7 days", "Later", "No date"];

/// The agenda group for a date.
pub fn agenda_group(date: Option<&str>, today: &str) -> &'static str {
    let Some(d) = date.filter(|d| frontmatter::is_date(d)).map(|d| &d[..10]) else { return AGENDA_GROUPS[4] };
    let week = resolve_date("today+7d", today);
    match d.cmp(today) {
        Ordering::Less => AGENDA_GROUPS[0],
        Ordering::Equal => AGENDA_GROUPS[1],
        Ordering::Greater if d <= week.as_str() => AGENDA_GROUPS[2],
        Ordering::Greater => AGENDA_GROUPS[3],
    }
}

/// Sort rows by the spec. Each row's keys are computed once, not in every
/// comparison: they allocate, and a view can have 50,000 rows.
fn sort_rows<T>(rows: &mut Vec<(T, ViewRow)>, spec: &ViewSpec, get: impl Fn(&T, &str) -> Option<String>) {
    match &spec.sort {
        Some((f, desc)) => {
            let mut keyed: Vec<_> =
                rows.drain(..).map(|(t, r)| ((get(&t, f).map(|v| SortValue::of(&v)), r.title.to_lowercase()), (t, r))).collect();
            keyed.sort_by(|((a, ta), _), ((b, tb), _)| {
                // Missing values sort last either way.
                let o = match (a, b) {
                    (Some(x), Some(y)) => {
                        let o = x.cmp_to(y);
                        if *desc { o.reverse() } else { o }
                    }
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => Ordering::Equal,
                };
                o.then_with(|| ta.cmp(tb))
            });
            rows.extend(keyed.into_iter().map(|(_, row)| row));
        }
        None if spec.tasks => rows.sort_by_cached_key(|(t, r)| {
            let date = get(t, "date");
            (r.task.as_ref().is_some_and(|t| t.task.done), date.is_none(), date, r.path.clone())
        }),
        None => rows.sort_by_cached_key(|(_, a)| a.title.to_lowercase()),
    }
}

/// `values` without exact repeats, each kept where it first appears.
fn first_of_each(values: impl Iterator<Item = String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    values.filter(|v| seen.insert(v.clone())).collect()
}

/// Evaluate a spec. `today` is `YYYY-MM-DD`, used by `where: due < today`.
/// `current` is the note holding the view: it's left out of the results,
/// and `from: ./Folder/` is relative to it.
pub fn run(spec: &ViewSpec, index: &Index, today: &str, current: Option<&NotePath>) -> ViewResult {
    run_over(spec, index, today, current, &|_| true)
}

/// [`run`] over only the notes `keep` accepts: rows, groups, lanes and the
/// total are all computed from those (an agent's view never counts or
/// groups by notes it may not see).
pub fn run_over(spec: &ViewSpec, index: &Index, today: &str, current: Option<&NotePath>, keep: &dyn Fn(&NotePath) -> bool) -> ViewResult {
    run_in(spec, index.records(), today, current, keep)
}

/// [`run_over`] over any set of notes (0.12: the vault index joined with
/// the notes of unlocked locked folders, [`crate::Joined::records`]).
pub fn run_in<'a>(
    spec: &ViewSpec,
    records: impl Iterator<Item = &'a NoteRecord>,
    today: &str,
    current: Option<&NotePath>,
    keep: &dyn Fn(&NotePath) -> bool,
) -> ViewResult {
    let folders: Vec<Option<String>> =
        spec.from.iter().map(|s| if let Source::Folder(f) = s { Some(resolve_folder(f, current)) } else { None }).collect();
    // `keep` (an agent's policy, say) can be costly: it is asked only about
    // notes that pass the cheaper tests first.
    let notes = records.filter(|r| {
        spec.from.is_empty()
            || spec.from.iter().zip(&folders).any(|(s, folder)| match s {
                Source::All => true,
                Source::Tag(t) => r.has_tag(t),
                Source::Folder(_) => in_folder(r.path.as_str(), folder.as_deref().unwrap_or_default()),
            })
    });
    let date_of = |get: &dyn Fn(&str) -> Option<String>| {
        spec.date.as_deref().and_then(get).filter(|d| frontmatter::is_date(d)).map(|d| d[..10].to_string())
    };
    let mut rows: Vec<ViewRow> = if spec.tasks {
        let mut rows: Vec<(TaskFields<'_>, ViewRow)> = notes
            .filter(|r| keep(&r.path))
            .flat_map(|r| {
                let as_note = note_as_task(r).map(|n| TaskFields { note: r, task: n.task.clone(), info: Some(n) });
                r.tasks.iter().cloned().map(move |task| TaskFields { note: r, task, info: None }).chain(as_note)
            })
            .filter(|t| spec.filters.iter().all(|f| matches(t, f, today)))
            .map(|t| {
                let cells = spec.fields.iter().map(|f| t.get(f).unwrap_or_default()).collect();
                let group = spec.group.as_deref().and_then(|g| t.list(g).into_iter().next()).unwrap_or_default();
                let lane = spec.lanes.as_deref().and_then(|g| t.list(g).into_iter().next()).unwrap_or_default();
                let date = date_of(&|d| t.get(d));
                let is_note = t.info.is_some();
                let id = if is_note { t.note.path.as_str().to_string() } else { format!("{}#{}", t.note.path.as_str(), t.task.text) };
                let task = TaskRow { task: t.task.clone(), is_note, status: t.status(), spent: t.spent(), estimate: t.estimate() };
                let row = ViewRow { path: t.note.path.clone(), title: t.task.text.clone(), cells, group, date, task: Some(task), lane, id };
                (t, row)
            })
            .collect();
        // Priorities sort by rank (highest first), not by name; times by minutes.
        sort_rows(&mut rows, spec, |t, f| {
            t.get(match f {
                "priority" => "priority_rank",
                "time_spent" | "spent" => "time_spent_minutes",
                "time_estimate" | "estimate" => "time_estimate_minutes",
                f => f,
            })
        });
        rows.into_iter().map(|(_, r)| r).collect()
    } else {
        let mut rows: Vec<(&NoteRecord, ViewRow)> = notes
            .filter(|r| Some(&r.path) != current)
            .filter(|r| spec.filters.iter().all(|f| matches(*r, f, today)))
            .filter(|r| keep(&r.path))
            .map(|r| {
                let cells = spec.fields.iter().map(|f| field(r, f).unwrap_or_default()).collect();
                let group = spec.group.as_deref().and_then(|g| list_values(r, g).into_iter().next()).unwrap_or_default();
                let lane = spec.lanes.as_deref().and_then(|g| list_values(r, g).into_iter().next()).unwrap_or_default();
                let date = date_of(&|d| field(r, d));
                let id = r.path.as_str().to_string();
                (r, ViewRow { path: r.path.clone(), title: r.title.clone(), cells, group, date, task: None, lane, id })
            })
            .collect();
        sort_rows(&mut rows, spec, |r, f| field(r, f));
        rows.into_iter().map(|(_, r)| r).collect()
    };
    if matches!(spec.layout, Layout::Agenda | Layout::Timeline) {
        // Agenda: by date bucket; timeline: by date. Undated rows go last.
        rows.sort_by(|a, b| (a.date.is_none(), &a.date).cmp(&(b.date.is_none(), &b.date)));
        if spec.layout == Layout::Agenda {
            for r in &mut rows {
                r.group = agenda_group(r.date.as_deref(), today).to_string();
            }
        }
    }
    apply_order(&mut rows, &spec.order);
    let total = rows.len();
    if let Some(l) = spec.limit {
        rows.truncate(l);
    }
    let mut groups = Vec::new();
    if spec.layout == Layout::Agenda {
        groups.extend(AGENDA_GROUPS.iter().filter(|g| rows.iter().any(|r| r.group == **g)).map(|g| (*g).to_string()));
    } else if spec.group.is_some() {
        groups.extend(spec.columns.iter().cloned());
        // Exact repeats go first (most rows share a group); the sort is
        // stable, so the same spelling of each group is kept below.
        let mut seen: Vec<String> =
            first_of_each(rows.iter().map(|r| &r.group).filter(|g| !groups.iter().any(|c| c.eq_ignore_ascii_case(g))).cloned());
        // Priorities by rank (highest first), else by name; no value last.
        let by_rank = spec.group.as_deref() == Some("priority");
        seen.sort_by_cached_key(|g| {
            let rank = if by_rank { quire_markdown::tasks::priority_rank(quire_markdown::tasks::parse_priority(g)) } else { 0 };
            (g.is_empty(), rank, g.to_lowercase())
        });
        seen.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        groups.extend(seen);
    }
    let mut lanes = Vec::new();
    if spec.lanes.is_some() {
        lanes = first_of_each(rows.iter().map(|r| r.lane.clone()));
        lanes.sort_by_cached_key(|g| {
            (g.is_empty(), quire_markdown::tasks::priority_rank(quire_markdown::tasks::parse_priority(g)), g.to_lowercase())
        });
        lanes.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    }
    ViewResult { rows, groups, total, lanes }
}

/// Put the cards `order` lists first in their column, in its order; the
/// others keep their place after them. A card listed under another column
/// than its own (it was moved since) is placed by its own column's list only.
fn apply_order(rows: &mut [ViewRow], order: &[(String, Vec<String>)]) {
    if order.is_empty() {
        return;
    }
    let pos = |r: &ViewRow| {
        order
            .iter()
            .filter(|(col, _)| col.eq_ignore_ascii_case(&r.group))
            .find_map(|(_, ids)| ids.iter().position(|i| *i == r.id))
            .unwrap_or(usize::MAX)
    };
    rows.sort_by_cached_key(pos);
}

/// The `order.<column>` list after dropping card `id` at `index`.
///
/// `cards` are the column's cards in the order they show, the moved card
/// included or not. Ids no longer in the column are dropped, so the list
/// stays short.
pub fn reorder(cards: &[String], id: &str, index: usize) -> Vec<String> {
    let mut v: Vec<String> = cards.iter().filter(|c| *c != id).cloned().collect();
    v.insert(index.min(v.len()), id.to_string());
    v
}

/// The note's text with the view block `block` changed: `key` set to
/// `value` (a line replaced in place, or added before the closing fence),
/// or removed with `None`. Other lines keep their bytes.
pub fn set_block_key(src: &str, block: &ViewBlock, key: &str, value: Option<&str>) -> Option<String> {
    let mut lines: Vec<&str> = src.split_inclusive('\n').collect();
    if block.close_line >= lines.len() || block.open_line >= block.close_line {
        return None;
    }
    let nl = if lines[block.open_line].ends_with("\r\n") { "\r\n" } else { "\n" };
    let found = (block.open_line + 1..block.close_line)
        .find(|&i| split_line(lines[i].trim()).is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(key)));
    let indent: String = lines[block.open_line].chars().take_while(|c| c.is_whitespace()).collect();
    let new_line = value.map(|v| format!("{indent}{key}: {v}{nl}"));
    match (found, new_line.as_deref()) {
        (Some(i), Some(l)) => lines[i] = l,
        (Some(i), None) => {
            lines.remove(i);
        }
        (None, Some(l)) => lines.insert(block.close_line, l),
        (None, None) => return None,
    }
    Some(lines.concat())
}

/// A view block found in a note: the spec's text and where it sits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewBlock {
    pub spec: String,
    /// Line of the opening fence.
    pub open_line: usize,
    /// Line of the closing fence; the view renders below it.
    pub close_line: usize,
}

/// Find ```` ```quire-view ```` blocks in a note.
pub fn find_blocks(src: &str) -> Vec<ViewBlock> {
    let mut out = Vec::new();
    let mut open: Option<(usize, String, String)> = None;
    for (i, line) in src.lines().enumerate() {
        let t = line.trim_start();
        match &mut open {
            None => {
                let fence: String = t.chars().take_while(|&c| c == '`' || c == '~').collect();
                if fence.len() >= 3 && t[fence.len()..].trim() == FENCE {
                    open = Some((i, fence, String::new()));
                }
            }
            Some((start, fence, body)) => {
                if t.starts_with(fence.as_str()) && t.trim_end().chars().all(|c| c == fence.chars().next().unwrap_or('`')) {
                    out.push(ViewBlock { spec: std::mem::take(body), open_line: *start, close_line: i });
                    open = None;
                } else {
                    body.push_str(line);
                    body.push('\n');
                }
            }
        }
    }
    out
}

/// A query from another app translated into a view spec.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Translation {
    /// The `quire-view` text, without fences.
    pub spec: String,
    /// What couldn't be translated, in plain words. The view is shown
    /// without those parts.
    pub unsupported: Vec<String>,
}

impl Translation {
    fn push(&mut self, key: &str, value: &str) {
        self.spec.push_str(key);
        self.spec.push_str(": ");
        self.spec.push_str(value);
        self.spec.push('\n');
    }

    fn skip(&mut self, what: impl Into<String>) {
        let w = what.into();
        if !self.unsupported.contains(&w) {
            self.unsupported.push(w);
        }
    }
}

/// Quote a filter value if it has spaces or operator characters.
fn view_value(v: &str) -> String {
    if v.contains([' ', '=', '<', '>', '!', '#', ',']) || v.is_empty() { format!("\"{}\"", v.replace('"', "")) } else { v.to_string() }
}

/// Split at top-level occurrences of `sep` (case-insensitive word), outside quotes and brackets.
fn split_top(s: &str, sep: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut depth, mut quote, mut start) = (0i32, None::<char>, 0);
    let lower = s.to_ascii_lowercase();
    let pat = format!(" {} ", sep.to_ascii_lowercase());
    let mut i = 0;
    let b = s.as_bytes();
    while i < s.len() {
        let c = b[i] as char;
        match c {
            '"' | '\'' if quote == Some(c) => quote = None,
            '"' | '\'' if quote.is_none() => quote = Some(c),
            '(' | '[' if quote.is_none() => depth += 1,
            ')' | ']' if quote.is_none() => depth -= 1,
            _ => {}
        }
        if quote.is_none() && depth == 0 && lower[i..].starts_with(&pat) {
            out.push(s[start..i].trim().to_string());
            i += pat.len();
            start = i;
            continue;
        }
        i += c.len_utf8().max(1);
        while i < s.len() && !s.is_char_boundary(i) {
            i += 1;
        }
    }
    out.push(s[start..].trim().to_string());
    out.retain(|p| !p.is_empty());
    out
}

/// Dataview (DQL) queries: `TABLE/LIST/TASK … FROM … WHERE … SORT … LIMIT n`.
pub mod dataview {
    use super::{Translation, split_top, view_value};

    const CLAUSES: [&str; 6] = ["FROM", "WHERE", "SORT", "GROUP BY", "FLATTEN", "LIMIT"];

    /// A Dataview field as a view field, or why not.
    fn field(f: &str, tasks: bool) -> Result<String, String> {
        let f = f.trim();
        let lower = f.to_ascii_lowercase();
        Ok(match lower.as_str() {
            "file.name" => "name".into(),
            "file.link" | "file.file" => "title".into(),
            "file.folder" => "folder".into(),
            "file.path" => "path".into(),
            "file.tags" | "file.etags" => "tags".into(),
            // 0.12: links, and the links in a typed field (`file.outlinks`, `up`).
            "file.outlinks" | "file.links" => "outlinks".into(),
            "completed" if tasks => "status".into(),
            "text" if tasks => "text".into(),
            "completion" if tasks => "done".into(),
            l if l.starts_with("file.") || l.starts_with("this.") || l.contains('(') || l.contains(['+', '*', '/', '"', '[']) => {
                return Err(format!("the field “{f}”"));
            }
            _ => {
                if lower.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))) {
                    lower
                } else {
                    return Err(format!("the field “{f}”"));
                }
            }
        })
    }

    /// A literal: `"text"`, `date(today)`, `date(2026-12-01)`, a number or word.
    fn literal(v: &str) -> Option<String> {
        let v = v.trim();
        // 0.12: a link literal `[[Note]]` compares by its target.
        if let Some(inner) = v.strip_prefix("[[").and_then(|r| r.strip_suffix("]]"))
            && !inner.contains(['[', ']'])
        {
            return Some(inner.split(['|', '#']).next().unwrap_or(inner).trim().to_string());
        }
        if let Some(inner) = v.strip_prefix("date(").and_then(|r| r.strip_suffix(')')) {
            let inner = inner.trim().trim_matches('"');
            return match inner.to_ascii_lowercase().as_str() {
                "today" | "tomorrow" | "yesterday" => Some(inner.to_ascii_lowercase()),
                d if quire_markdown::frontmatter::is_date(d) => Some(d[..10].to_string()),
                _ => None,
            };
        }
        if v.len() >= 2 && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\''))) {
            return Some(v[1..v.len() - 1].to_string());
        }
        if v.contains(['(', '[', '"']) {
            return None;
        }
        Some(v.to_string())
    }

    fn condition(c: &str, tasks: bool, out: &mut Translation) -> Option<String> {
        let mut c = c.trim();
        // Outer brackets around the whole condition: `(a = 1)`.
        while c.starts_with('(') && c.ends_with(')') && c[1..c.len() - 1].find(')').is_none_or(|close| c[1..=close].contains('(')) {
            c = c[1..c.len() - 1].trim();
        }
        let lower = c.to_ascii_lowercase();
        if tasks && (lower == "!completed" || lower == "completed = false") {
            return Some("status = open".into());
        }
        if tasks && (lower == "completed" || lower == "completed = true") {
            return Some("status = done".into());
        }
        if let Some(args) = lower.strip_prefix("contains(").and_then(|r| r.strip_suffix(')')) {
            let raw = &c["contains(".len()..c.len() - 1];
            let _ = args;
            let (f, v) = raw.split_once(',')?;
            let f = field(f, tasks).map_err(|e| out.skip(e)).ok()?;
            let v = literal(v)?;
            return Some(format!("{f} contains {}", view_value(v.trim_start_matches('#'))));
        }
        for (sym, op) in [("!=", "!="), (">=", ">="), ("<=", "<="), ("=", "="), (">", ">"), ("<", "<")] {
            if let Some((f, v)) = c.split_once(sym) {
                let f = field(f, tasks).map_err(|e| out.skip(e)).ok()?;
                let v = v.trim();
                if v.eq_ignore_ascii_case("null") {
                    return Some(format!("{f} {}", if op == "=" { "missing" } else { "exists" }));
                }
                let v = literal(v)?;
                return Some(format!("{f} {op} {}", view_value(&v)));
            }
        }
        if let Some(f) = c.strip_prefix('!') {
            return field(f, tasks).ok().map(|f| format!("{f} missing"));
        }
        field(c, tasks).ok().map(|f| format!("{f} exists"))
    }

    /// Translate a ```` ```dataview ```` block.
    pub fn translate(query: &str) -> Translation {
        let mut out = Translation::default();
        let text: String =
            query.lines().map(|l| l.split("//").next().unwrap_or("").trim()).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
        let upper = text.to_ascii_uppercase();
        let kind = upper.split_whitespace().next().unwrap_or("");
        let tasks = kind == "TASK";
        let head_len = kind.len();
        // Find where each clause starts.
        let mut marks: Vec<(usize, &str)> = Vec::new();
        for c in CLAUSES {
            let mut from = 0;
            while let Some(p) = upper[from..]
                .find(&format!(" {c} "))
                .map(|p| p + from)
                .or_else(|| upper[from..].ends_with(&format!(" {c}")).then(|| upper.len() - c.len() - 1))
            {
                let in_quotes = text[..p].matches('"').count() % 2 == 1;
                if !in_quotes {
                    marks.push((p, c));
                }
                from = p + c.len() + 1;
                if from >= upper.len() {
                    break;
                }
            }
        }
        marks.sort_unstable();
        let head_end = marks.first().map_or(text.len(), |m| m.0);
        let head = text.get(head_len..head_end).unwrap_or("").trim();
        let clause = |c: &str| -> Vec<String> {
            marks
                .iter()
                .enumerate()
                .filter(|(_, m)| m.1 == c)
                .map(|(i, m)| {
                    let end = marks.get(i + 1).map_or(text.len(), |n| n.0);
                    text[m.0 + c.len() + 1..end].trim().to_string()
                })
                .collect()
        };
        let mut fields = Vec::new();
        let layout = match kind {
            "TABLE" => {
                let mut h = head;
                if h.to_ascii_uppercase().starts_with("WITHOUT ID") {
                    h = h[10..].trim();
                } else {
                    fields.push("title".to_string());
                }
                for col in split_top(&h.replace(',', " , "), ",") {
                    let expr = split_top(&col, "AS").into_iter().next().unwrap_or_default();
                    match field(&expr, false) {
                        Ok(f) => fields.push(f),
                        Err(e) => out.skip(e),
                    }
                }
                "table"
            }
            "LIST" => {
                fields.push("title".into());
                if !head.is_empty() {
                    match field(head, false) {
                        Ok(f) => fields.push(f),
                        Err(e) => out.skip(e),
                    }
                }
                "list"
            }
            "TASK" => "list",
            "CALENDAR" => {
                out.skip("CALENDAR queries");
                "calendar"
            }
            _ => {
                out.skip(format!("the query type “{kind}”"));
                "table"
            }
        };
        let mut sources: Vec<String> = Vec::new();
        if tasks {
            sources.push("tasks".into());
        }
        for f in clause("FROM") {
            for src in split_top(&f, "OR") {
                let s = src.trim();
                if s.starts_with('#') && !s.contains(' ') {
                    sources.push(s.to_string());
                } else if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
                    let folder = s[1..s.len() - 1].trim_end_matches('/');
                    sources.push(view_value(&format!("{folder}/")));
                } else {
                    out.skip(format!("the source “{s}” (only folders and #tags joined by “or”)"));
                }
            }
        }
        if !sources.is_empty() {
            out.push("from", &sources.join(", "));
        }
        let mut conds = Vec::new();
        for w in clause("WHERE") {
            if split_top(&w, "OR").len() > 1 {
                out.skip("“or” in WHERE");
                continue;
            }
            for c in split_top(&w, "AND") {
                match condition(&c, tasks, &mut out) {
                    Some(x) => conds.push(x),
                    None => out.skip(format!("the condition “{c}”")),
                }
            }
        }
        if !conds.is_empty() {
            out.push("where", &conds.join(" and "));
        }
        let sorts: Vec<String> =
            clause("SORT").iter().flat_map(|s| s.split(',').map(str::trim).map(str::to_string).collect::<Vec<_>>()).collect();
        if let Some(first) = sorts.first() {
            let mut parts = first.split_whitespace();
            let f = parts.next().unwrap_or("");
            let desc = parts.next().is_some_and(|d| d.eq_ignore_ascii_case("desc"));
            match field(f, tasks) {
                Ok(f) => out.push("sort", &format!("{f}{}", if desc { " desc" } else { "" })),
                Err(e) => out.skip(e),
            }
            if sorts.len() > 1 {
                out.skip("sorting by more than one field");
            }
        }
        for g in clause("GROUP BY") {
            match field(&g, tasks) {
                Ok(f) if tasks => out.push("group", &f),
                Ok(_) => out.skip("GROUP BY in tables and lists"),
                Err(_) => out.skip("GROUP BY with an expression"),
            }
        }
        if !clause("FLATTEN").is_empty() {
            out.skip("FLATTEN");
        }
        if let Some(l) = clause("LIMIT").first() {
            match l.trim().parse::<usize>() {
                Ok(n) => out.push("limit", &n.to_string()),
                Err(_) => out.skip(format!("LIMIT {l}")),
            }
        }
        if !fields.is_empty() && !tasks {
            out.push("fields", &format!("[{}]", fields.join(", ")));
        }
        out.push("layout", layout);
        out
    }
}

/// Obsidian Tasks query blocks (```` ```tasks ````), one instruction a line.
pub mod tasks_query {
    use super::{Translation, view_value};

    const DATE_FIELDS: [(&str, &str); 5] =
        [("due", "due"), ("scheduled", "scheduled"), ("starts", "start"), ("start", "start"), ("done", "done")];

    /// A date the views understand: a day, `today`/`tomorrow`/`yesterday`,
    /// `in 7 days`, `in 2 weeks`, `3 days ago`.
    fn date_word(v: &str) -> Option<String> {
        let v = v.trim().to_ascii_lowercase();
        let words: Vec<&str> = v.split_whitespace().collect();
        let span = |n: &str, unit: &str| -> Option<i64> {
            let n: i64 = n.parse().ok()?;
            match unit.trim_end_matches('s') {
                "day" => Some(n),
                "week" => Some(n * 7),
                _ => None,
            }
        };
        match words.as_slice() {
            [w @ ("today" | "tomorrow" | "yesterday")] => Some((*w).to_string()),
            [d] if quire_markdown::frontmatter::is_date(d) && d.len() == 10 => Some((*d).to_string()),
            ["in", n, unit] => span(n, unit).map(|d| format!("today+{d}d")),
            [n, unit, "ago"] => span(n, unit).map(|d| format!("today-{d}d")),
            _ => None,
        }
    }

    fn date_filter(field: &str, rest: &str) -> Option<Vec<String>> {
        let r = rest.trim().to_ascii_lowercase();
        let (op, v) = if let Some(v) = r.strip_prefix("on or before ") {
            ("<=", v)
        } else if let Some(v) = r.strip_prefix("on or after ") {
            (">=", v)
        } else if let Some(v) = r.strip_prefix("before ") {
            ("<", v)
        } else if let Some(v) = r.strip_prefix("after ") {
            (">", v)
        } else if let Some(v) = r.strip_prefix("on ") {
            ("=", v)
        } else if let Some(v) = r.strip_prefix("in ").or_else(|| r.strip_prefix("between ")) {
            let parts: Vec<&str> = v.split_whitespace().filter(|w| *w != "and").collect();
            if let [a, b] = parts.as_slice() {
                return Some(vec![format!("{field} >= {}", date_word(a)?), format!("{field} <= {}", date_word(b)?)]);
            }
            return None;
        } else {
            ("=", r.as_str())
        };
        let parts: Vec<&str> = v.split_whitespace().collect();
        if let [a, b] = parts.as_slice()
            && op == "="
            && quire_markdown::frontmatter::is_date(a)
        {
            return Some(vec![format!("{field} >= {}", date_word(a)?), format!("{field} <= {}", date_word(b)?)]);
        }
        Some(vec![format!("{field} {op} {}", date_word(v)?)])
    }

    fn sort_field(f: &str) -> Option<&'static str> {
        Some(match f {
            "due" => "due",
            "scheduled" => "scheduled",
            "start" => "start",
            "done" => "done",
            "priority" => "priority",
            "path" => "path",
            "filename" => "note",
            "description" => "text",
            "status" => "status",
            "created" => "created",
            _ => return None,
        })
    }

    /// Translate a ```` ```tasks ```` block.
    pub fn translate(query: &str) -> Translation {
        let mut out = Translation::default();
        let mut conds: Vec<String> = Vec::new();
        let (mut sort, mut group, mut limit) = (None, None, None);
        for line in query.lines() {
            let raw = line.trim();
            let l = raw.to_ascii_lowercase();
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            let mut handled = true;
            match l.as_str() {
                "not done" => conds.push("status = open".into()),
                "done" => conds.push("status = done".into()),
                "is recurring" => conds.push("recurrence exists".into()),
                "is not recurring" => conds.push("recurrence missing".into()),
                "explain" => out.skip("explain"),
                "short mode" | "full mode" | "short" | "full" => {}
                _ => handled = false,
            }
            if handled {
                continue;
            }
            if l.starts_with("hide ") || l.starts_with("show ") {
                continue; // display options don't change which tasks match
            }
            if l.starts_with('(') || l.starts_with("not (") || l.contains(") and (") || l.contains(") or (") {
                out.skip(format!("“{raw}” (boolean combinations)"));
                continue;
            }
            if l.starts_with("filter by function") || l.starts_with("sort by function") || l.starts_with("group by function") {
                out.skip("custom JavaScript filters");
                continue;
            }
            if let Some(f) = l.strip_prefix("has ").and_then(|r| r.strip_suffix(" date"))
                && let Some((_, q)) = DATE_FIELDS.iter().find(|(w, _)| *w == f)
            {
                conds.push(format!("{q} exists"));
                continue;
            }
            if let Some(f) = l.strip_prefix("no ").and_then(|r| r.strip_suffix(" date"))
                && let Some((_, q)) = DATE_FIELDS.iter().find(|(w, _)| *w == f)
            {
                conds.push(format!("{q} missing"));
                continue;
            }
            if let Some((word, q)) = DATE_FIELDS.iter().find(|(w, _)| l.starts_with(&format!("{w} "))) {
                match date_filter(q, &l[word.len()..]) {
                    Some(v) => conds.extend(v),
                    None => out.skip(format!("“{raw}”")),
                }
                continue;
            }
            if let Some(p) = l.strip_prefix("priority is ") {
                let p = p.trim();
                if p.starts_with("above") || p.starts_with("below") || p.starts_with("not") {
                    out.skip(format!("“{raw}”"));
                } else {
                    let w = if p == "none" { "normal" } else { p };
                    conds.push(format!("priority = {w}"));
                }
                continue;
            }
            let includes = |prefix: &str| -> Option<String> { l.strip_prefix(prefix).map(|_| raw[prefix.len()..].trim().to_string()) };
            if let Some(v) = includes("path includes ") {
                conds.push(format!("path contains {}", view_value(&v)));
                continue;
            }
            if let Some(v) = includes("description includes ") {
                conds.push(format!("text contains {}", view_value(&v)));
                continue;
            }
            if let Some(v) = includes("tag includes ").or_else(|| includes("tags include ")) {
                conds.push(format!("tags contains {}", view_value(v.trim_start_matches('#'))));
                continue;
            }
            if let Some(f) = l.strip_prefix("sort by ") {
                let mut parts = f.split_whitespace();
                let name = parts.next().unwrap_or("");
                let reverse = parts.any(|p| p == "reverse");
                match (sort_field(name), &sort) {
                    (Some(q), None) => sort = Some(format!("{q}{}", if reverse { " desc" } else { "" })),
                    (Some(_), Some(_)) => out.skip("sorting by more than one field"),
                    (None, _) => out.skip(format!("sorting by {name}")),
                }
                continue;
            }
            if let Some(f) = l.strip_prefix("group by ") {
                let f = f.split_whitespace().next().unwrap_or("");
                match (sort_field(f), &group) {
                    (Some(q), None) if matches!(q, "due" | "path" | "priority" | "note" | "status" | "scheduled" | "start" | "done") => {
                        group = Some(q);
                    }
                    (Some(_), Some(_)) => out.skip("grouping by more than one field"),
                    (_, _) if f == "folder" && group.is_none() => group = Some("folder"),
                    _ => out.skip(format!("grouping by {f}")),
                }
                continue;
            }
            if let Some(n) = l.strip_prefix("limit to ").or_else(|| l.strip_prefix("limit ")) {
                match n.split_whitespace().next().and_then(|n| n.parse::<usize>().ok()) {
                    Some(n) if !n.to_string().is_empty() && !l.starts_with("limit groups") => limit = Some(n),
                    _ => out.skip(format!("“{raw}”")),
                }
                continue;
            }
            out.skip(format!("“{raw}”"));
        }
        out.push("from", "tasks");
        if !conds.is_empty() {
            out.push("where", &conds.join(" and "));
        }
        if let Some(s) = sort {
            out.push("sort", &s);
        }
        if let Some(g) = group {
            out.push("group", g);
        }
        if let Some(n) = limit {
            out.push("limit", &n.to_string());
        }
        out.push("layout", "list");
        out
    }
}

/// A Dataview or Tasks block found in a note, rendered by Quire in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompatBlock {
    /// `dataview`, `tasks` or `dataviewjs`.
    pub lang: String,
    pub body: String,
    pub open_line: usize,
    pub close_line: usize,
}

/// Find ```` ```dataview ````, ```` ```dataviewjs ```` and ```` ```tasks ```` blocks.
pub fn find_compat_blocks(src: &str) -> Vec<CompatBlock> {
    let mut out = Vec::new();
    let mut open: Option<(usize, String, String, String)> = None;
    for (i, line) in src.lines().enumerate() {
        let t = line.trim_start();
        match &mut open {
            None => {
                let fence: String = t.chars().take_while(|&c| c == '`' || c == '~').collect();
                let lang = t[fence.len()..].trim().to_ascii_lowercase();
                if fence.len() >= 3 && matches!(lang.as_str(), "dataview" | "dataviewjs" | "tasks") {
                    open = Some((i, fence, lang, String::new()));
                }
            }
            Some((start, fence, lang, body)) => {
                if t.starts_with(fence.as_str()) && t.trim_end().chars().all(|c| c == fence.chars().next().unwrap_or('`')) {
                    out.push(CompatBlock { lang: std::mem::take(lang), body: std::mem::take(body), open_line: *start, close_line: i });
                    open = None;
                } else {
                    body.push_str(line);
                    body.push('\n');
                }
            }
        }
    }
    out
}

impl CompatBlock {
    /// The block as a view spec (`dataviewjs` can't be translated).
    pub fn translate(&self) -> Translation {
        match self.lang.as_str() {
            "dataview" => dataview::translate(&self.body),
            "tasks" => tasks_query::translate(&self.body),
            _ => Translation { spec: String::new(), unsupported: vec!["DataviewJS (it runs code, which Quire never does)".into()] },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index() -> Index {
        let mut ix = Index::new();
        ix.upsert(
            NotePath::new("Projects/Alpha.md"),
            "---\nstatus: doing\ndue: 2026-11-20\npriority: 2\ntags: [project]\n---\n# Alpha\n- [ ] a\n- [x] b\n",
        );
        ix.upsert(
            NotePath::new("Projects/Beta.md"),
            "---\nstatus: done\ndue: 2026-11-03\npriority: 10\ntags: [project, rust]\n---\n# Beta\n",
        );
        ix.upsert(NotePath::new("Projects/Gamma.md"), "---\nstatus: todo\npriority: 1\n---\n# Gamma\nPart of #project\n");
        ix.upsert(NotePath::new("Notes/Other.md"), "---\nstatus: todo\n---\n# Other\n");
        ix.refresh();
        ix
    }

    fn titles(r: &ViewResult) -> Vec<&str> {
        r.rows.iter().map(|r| r.title.as_str()).collect()
    }

    /// A `where` argument is one condition: a line break could add
    /// `limit:` and cut rows before the caller hides what it may not show.
    #[test]
    fn a_where_condition_is_one_line() {
        let ix = index();
        let spec = parse_where("status != done").unwrap();
        assert_eq!(spec.filters.len(), 1);
        assert_eq!(titles(&run(&spec, &ix, "2026-11-10", None)).len(), 3);
        for bad in ["status != done\nlimit: 1", "status != done\rsort: title", "status != done\r\nlimit: 1"] {
            assert!(parse_where(bad).unwrap_err().contains("line break"), "{bad:?}");
        }
        // Rows come only from the notes `keep` accepts, whatever the order.
        let keep = |p: &NotePath| !p.as_str().starts_with("Notes/");
        let kept = run_over(&spec, &ix, "2026-11-10", None, &keep);
        assert_eq!(kept.rows.len(), 2);
        assert!(kept.rows.iter().all(|r| keep(&r.path)));
    }

    #[test]
    fn parses_specs() {
        let s = parse("from: \"#project\"   # tag\nwhere: status != done and due < 2026-12-01\nsort: due desc\nlayout: kanban\nfields: [Title, status, due]\n").unwrap();
        assert_eq!(s.from, vec![Source::Tag("project".into())]);
        assert_eq!(s.filters.len(), 2);
        assert_eq!(s.filters[0], Filter { field: "status".into(), op: Op::Ne, value: "done".into() });
        assert_eq!(s.sort, Some(("due".into(), true)));
        assert_eq!(s.group.as_deref(), Some("status"), "kanban groups by status by default");
        assert_eq!(s.fields, vec!["title", "status", "due"]);
        assert!(parse("layout: pie").is_err());
        assert!(parse("where: ???").is_err());
        assert!(parse("nonsense").is_err());
    }

    /// The sort keys are worked out once per row: the order is what comparing
    /// in every step gave (numbers as numbers, then text without case, missing
    /// values last, ties by title), and a group keeps the spelling of its first row.
    #[test]
    fn sorting_with_keys_worked_out_once_keeps_the_order() {
        let mut ix = Index::new();
        for (name, v) in [("e", "10"), ("b", "9"), ("a", "Zed"), ("d", "apple"), ("c", ""), ("f", "9"), ("g", "Doing"), ("h", "doing")] {
            let prop = if v.is_empty() { String::new() } else { format!("v: {v}\nstatus: {v}\n") };
            ix.upsert(NotePath::new(format!("{name}.md")), &format!("---\n{prop}---\n# {}\n", name.to_uppercase()));
        }
        ix.refresh();
        let r = run(&parse("sort: v asc").unwrap(), &ix, "2026-11-01", None);
        assert_eq!(titles(&r), vec!["B", "F", "E", "D", "G", "H", "A", "C"]);
        let r = run(&parse("sort: v desc").unwrap(), &ix, "2026-11-01", None);
        assert_eq!(titles(&r), vec!["A", "G", "H", "D", "E", "B", "F", "C"]);
        let r = run(&parse("group: status").unwrap(), &ix, "2026-11-01", None);
        assert_eq!(r.groups, vec!["10", "9", "apple", "Doing", "Zed", ""]);
    }

    #[test]
    fn filters_sorts_and_groups() {
        let ix = index();
        let r =
            run(&parse("from: Projects/\nsort: priority desc\nfields: [title, priority, open_tasks]").unwrap(), &ix, "2026-11-01", None);
        assert_eq!(titles(&r), vec!["Beta", "Alpha", "Gamma"], "numeric sort, not string sort");
        assert_eq!(r.rows[1].cells, vec!["Alpha", "2", "1"]);
        let r = run(&parse("from: #project\nwhere: status != done").unwrap(), &ix, "2026-11-01", None);
        assert_eq!(titles(&r), vec!["Alpha", "Gamma"], "inline #tags count too");
        let r = run(&parse("where: due < 2026-11-10").unwrap(), &ix, "2026-11-01", None);
        assert_eq!(titles(&r), vec!["Beta"]);
        let r = run(&parse("where: due > today and tags contains project").unwrap(), &ix, "2026-11-05", None);
        assert_eq!(titles(&r), vec!["Alpha"]);
        let r = run(&parse("where: due missing").unwrap(), &ix, "", None);
        assert_eq!(titles(&r), vec!["Gamma", "Other"]);
        let r = run(&parse("from: Projects/\nlayout: kanban\ncolumns: [todo, doing, done, blocked]").unwrap(), &ix, "", None);
        assert_eq!(r.groups, vec!["todo", "doing", "done", "blocked"]);
        assert_eq!(r.rows.iter().find(|x| x.title == "Alpha").unwrap().group, "doing");
        let here = NotePath::new("Projects/Board.md");
        let r = run(&parse("from: ./").unwrap(), &ix, "", Some(&here));
        assert_eq!(titles(&r), vec!["Alpha", "Beta", "Gamma"], "relative to the view's note");
        let r = run(&parse("from: ./Sub/").unwrap(), &ix, "", Some(&here));
        assert!(r.rows.is_empty(), "{:?}", r.rows);
        let r = run(&parse("layout: calendar\ndate: due\nlimit: 1\nsort: due").unwrap(), &ix, "", None);
        assert_eq!((r.rows[0].date.as_deref(), r.total), (Some("2026-11-03"), 4));
    }

    #[test]
    fn dotted_fields_and_relative_dates() {
        let mut ix = index();
        ix.upsert(NotePath::new("Papers/P.md"), "---\nauthor:\n  name: Ada\n  org:\n    city: London\ndue: 2026-11-03\n---\n# P\n");
        ix.refresh();
        let r = run(&parse("where: author.name = ada\nfields: [title, author.org.city]").unwrap(), &ix, "2026-11-01", None);
        assert_eq!((titles(&r), r.rows[0].cells[1].as_str()), (vec!["P"], "London"));
        let r = run(&parse("where: due <= today+2d").unwrap(), &ix, "2026-11-01", None);
        assert_eq!(titles(&r), vec!["Beta", "P"]);
        assert_eq!(resolve_date("tomorrow", "2026-12-31"), "2027-01-01");
        assert_eq!(resolve_date("today-1w", "2026-03-04"), "2026-02-25");
        assert_eq!(resolve_date("today+3x", "2026-03-04"), "today+3x");
        assert_eq!(add_days("2024-02-28", 1).as_deref(), Some("2024-02-29"));
    }

    #[test]
    fn task_views() {
        let mut ix = Index::new();
        ix.upsert(
            NotePath::new("Work.md"),
            "# Work\n- [ ] Ship #release ⏫ 📅 2026-11-05\n- [x] Plan ✅ 2026-11-01\n- [ ] Write docs 🔽 📅 2026-10-30\n- [ ] Someday\n",
        );
        ix.upsert(NotePath::new("Tasks/Report.md"), "---\ntype: task\nstatus: todo\ndue: 2026-11-02\n---\n# Report\n");
        ix.refresh();
        let r = run(&parse("from: tasks\nwhere: status = open").unwrap(), &ix, "2026-11-02", None);
        assert_eq!(titles(&r), vec!["Write docs", "Report", "Ship #release", "Someday"], "by due date, undated last");
        assert!(r.rows[1].task.as_ref().unwrap().is_note);
        assert_eq!(r.rows[0].cells, vec!["Write docs"], "fields default to the text");
        let r = run(&parse("from: tasks\nwhere: tags contains release").unwrap(), &ix, "2026-11-02", None);
        assert_eq!(titles(&r), vec!["Ship #release"]);
        let r = run(&parse("from: tasks\nsort: priority").unwrap(), &ix, "2026-11-02", None);
        assert_eq!(r.rows[0].title, "Ship #release", "high before normal");
        assert_eq!(r.rows.last().unwrap().title, "Write docs", "low last");
        let r = run(&parse("from: tasks\nlayout: agenda\nwhere: status = open").unwrap(), &ix, "2026-11-02", None);
        assert_eq!(r.groups, vec!["Overdue", "Today", "Next 7 days", "No date"]);
        assert_eq!(r.rows[0].group, "Overdue");
        let r = run(&parse("from: tasks, Tasks/\nlayout: timeline").unwrap(), &ix, "2026-11-02", None);
        assert_eq!(titles(&r), vec!["Report"]);
        assert_eq!(r.rows[0].date.as_deref(), Some("2026-11-02"));
        let s = parse("from: Projects/\nnew: Templates/Project.md\nlayout: kanban").unwrap();
        assert_eq!(s.new.as_deref(), Some("Templates/Project.md"));
    }

    #[test]
    fn dataview_fixtures() {
        let cases = [
            (
                "TABLE status, due AS \"Due\", file.folder\nFROM \"Projects\" OR #project\nWHERE status != \"done\" AND due < date(today)\nSORT due DESC\nLIMIT 5",
                "from: Projects/, #project\nwhere: status != done and due < today\nsort: due desc\nlimit: 5\nfields: [title, status, due, folder]\nlayout: table\n",
                0,
            ),
            (
                "LIST FROM #book WHERE contains(author.name, \"Le Guin\")",
                "from: #book\nwhere: author.name contains \"Le Guin\"\nfields: [title]\nlayout: list\n",
                0,
            ),
            (
                "TASK FROM \"Work\" WHERE !completed AND due <= date(2026-12-01)\nGROUP BY file.link",
                "from: tasks, Work/\nwhere: status = open and due <= 2026-12-01\ngroup: title\nlayout: list\n",
                0,
            ),
            (
                "TABLE WITHOUT ID file.link, file.mtime FROM \"A\" and #b WHERE x = 1 OR y = 2 FLATTEN z",
                "fields: [title]\nlayout: table\n",
                4,
            ),
            ("CALENDAR file.day", "layout: calendar\n", 1),
        ];
        for (q, want, skipped) in cases {
            let t = dataview::translate(q);
            assert_eq!(t.spec, want, "{q}");
            assert_eq!(t.unsupported.len(), skipped, "{q}: {:?}", t.unsupported);
            assert!(parse(&t.spec).is_ok(), "{}", t.spec);
        }
    }

    #[test]
    fn typed_links_filter_and_group() {
        let mut ix = Index::new();
        for (p, src) in [
            ("Root.md", "# Root\n"),
            ("Other.md", "# Other\n"),
            ("A.md", "---\nup: \"[[Root]]\"\n---\n# A\n"),
            ("B.md", "# B\nparent:: [[Root|the root]]\n[supports:: [[Other]]]\n"),
            ("C.md", "# C\nup:: [[Other]]\nSee [[Root]].\n"),
        ] {
            ix.insert_record(NoteRecord::from_source(NotePath::new(p), src), src.to_string());
        }
        ix.refresh();
        let run_spec = |spec: &str| run(&parse(spec).unwrap(), &ix, "2026-11-10", None);
        assert_eq!(titles(&run_spec("where: up = Root")), ["A"]);
        assert_eq!(titles(&run_spec("where: up = \"[[Root]]\"")), ["A"]);
        assert_eq!(titles(&run_spec("where: parent = Root")), ["B"]);
        assert_eq!(titles(&run_spec("where: supports exists")), ["B"]);
        assert_eq!(titles(&run_spec("where: outlinks contains Root")), ["A", "B", "C"]);
        assert_eq!(titles(&run_spec("where: outlinks.up = Other")), ["C"]);
        let grouped = run_spec("where: up exists\ngroup: up\nsort: title");
        assert_eq!(grouped.groups, ["[[Root]]", "Other"]);
        for (q, want) in [("LIST WHERE up = [[Root]]", vec!["A"]), ("LIST WHERE contains(file.outlinks, [[Other]])", vec!["B", "C"])] {
            let t = dataview::translate(q);
            assert!(t.unsupported.is_empty(), "{:?}", t.unsupported);
            assert_eq!(titles(&run_spec(&t.spec)), want, "{q}: {}", t.spec);
        }
    }

    #[test]
    fn tasks_query_fixtures() {
        assert_eq!(tasks_query::translate("due before in 7 days").spec, "from: tasks\nwhere: due < today+7d\nlayout: list\n");
        assert_eq!(tasks_query::translate("done after 2 weeks ago").spec, "from: tasks\nwhere: done > today-14d\nlayout: list\n");
        let t = tasks_query::translate(
            "not done\ndue before tomorrow\npath includes Work/\ntag includes #release\npriority is high\nsort by priority reverse\ngroup by path\nlimit to 20 tasks\nhide edit button\n",
        );
        assert_eq!(
            t.spec,
            "from: tasks\nwhere: status = open and due < tomorrow and path contains Work/ and tags contains release and priority = high\nsort: priority desc\ngroup: path\nlimit: 20\nlayout: list\n"
        );
        assert!(t.unsupported.is_empty(), "{:?}", t.unsupported);
        let t = tasks_query::translate(
            "done on 2026-11-01\nscheduled 2026-11-01 2026-11-30\nhas start date\nno due date\nis recurring\nexplain\nfilter by function task.urgency > 5\n(due today) OR (done)\nhappens before today\n",
        );
        assert_eq!(
            t.spec,
            "from: tasks\nwhere: done = 2026-11-01 and scheduled >= 2026-11-01 and scheduled <= 2026-11-30 and start exists and due missing and recurrence exists\nlayout: list\n"
        );
        assert_eq!(t.unsupported.len(), 4, "{:?}", t.unsupported);
        let spec = parse(&t.spec).unwrap();
        assert!(spec.tasks && spec.filters.len() == 6);
    }

    #[test]
    fn finds_compat_blocks() {
        let src = "# N\n```dataview\nLIST FROM #a\n```\n```tasks\nnot done\n```\n~~~dataviewjs\ndv.list()\n~~~\n```quire-view\nlayout: list\n```\n";
        let b = find_compat_blocks(src);
        assert_eq!(
            b.iter().map(|b| (b.lang.as_str(), b.open_line, b.close_line)).collect::<Vec<_>>(),
            [("dataview", 1, 3), ("tasks", 4, 6), ("dataviewjs", 7, 9)]
        );
        assert!(b[2].translate().unsupported[0].contains("DataviewJS"));
        assert_eq!(b[0].translate().spec, "from: #a\nfields: [title]\nlayout: list\n");
    }

    #[test]
    fn finds_blocks() {
        let src = "# Board\n```quire-view\nfrom: Projects/\n```\ntext\n~~~~ quire-view\nlayout: list\n~~~~\n```rust\nx\n```\n";
        let b = find_blocks(src);
        assert_eq!(b.len(), 2);
        assert_eq!((b[0].open_line, b[0].close_line, b[0].spec.as_str()), (1, 3, "from: Projects/\n"));
        assert_eq!((b[1].open_line, b[1].close_line), (5, 7));
    }

    #[test]
    fn task_note_fields_and_times() {
        let mut ix = Index::new();
        ix.upsert(NotePath::new("Inbox.md"), "# Inbox\n- [ ] Call Bo [time:: 20m] [estimate:: 1h]\n");
        ix.upsert(
            NotePath::new("Tasks/Report.md"),
            "---\ntype: task\nstatus: doing\ncontexts: [\"@desk\"]\nprojects: [\"[[Website]]\"]\ntime_estimate: 2h\ntime_entries:\n  - start: 2026-11-06T10:00:00+01:00\n    end: 2026-11-06T11:30:00+01:00\n---\n# Report\n",
        );
        ix.upsert(NotePath::new("Tasks/Calls.md"), "---\ntags: [task, phone]\nstatus: open\ntimeEstimate: 30\n---\n# Calls\n");
        ix.refresh();
        let r = run(
            &parse("from: tasks\nfields: [text, status, time_spent, time_estimate, contexts]\nsort: time_spent desc").unwrap(),
            &ix,
            "2026-11-06",
            None,
        );
        assert_eq!(titles(&r), vec!["Report", "Call Bo", "Calls"]);
        assert_eq!(r.rows[0].cells, ["Report", "doing", "1h30m", "2h", "@desk"]);
        assert_eq!(r.rows[1].cells, ["Call Bo", "open", "20m", "1h", ""]);
        assert_eq!(r.rows[2].cells[3], "30m", "TaskNotes' minutes");
        let t = r.rows[0].task.as_ref().unwrap();
        assert_eq!((t.status.as_str(), t.spent, t.estimate), ("doing", Some(90), Some(120)));
        let r = run(&parse("from: tasks\nwhere: contexts contains @desk").unwrap(), &ix, "2026-11-06", None);
        assert_eq!(titles(&r), vec!["Report"]);
        let r = run(&parse("from: tasks\nwhere: tags contains phone").unwrap(), &ix, "2026-11-06", None);
        assert_eq!(titles(&r), vec!["Calls"], "front-matter tags of a task note");
    }

    /// Manual card order: parse, run, move a card, write the block back, run again.
    #[test]
    fn kanban_order_round_trip() {
        let mut ix = Index::new();
        for (name, status, prio) in
            [("A", "todo", "high"), ("B", "todo", "low"), ("C", "todo", "high"), ("D", "doing", "low"), ("E", "todo", "")]
        {
            ix.upsert(NotePath::new(format!("P/{name}.md")), &format!("---\nstatus: {status}\npriority: {prio}\n---\n# {name}\n"));
        }
        ix.refresh();
        let note = "# Board\n\n```quire-view\nfrom: P/\nlayout: kanban\nswimlanes: priority\ncolor.doing: blue\norder.todo: [P/C.md, P/A.md]\n```\nafter\n";
        let block = &find_blocks(note)[0];
        let spec = parse(&block.spec).unwrap();
        assert_eq!(spec.colors, [("doing".to_string(), "blue".to_string())]);
        let r = run(&spec, &ix, "2026-11-06", None);
        let col = |r: &ViewResult, g: &str| r.rows.iter().filter(|x| x.group == g).map(|x| x.title.clone()).collect::<Vec<_>>();
        assert_eq!(col(&r, "todo"), ["C", "A", "B", "E"], "listed first, the rest by title");
        assert_eq!(r.lanes, ["high", "low", ""], "lanes by priority rank, empty last");
        assert_eq!(r.rows.iter().find(|x| x.title == "D").unwrap().lane, "low");
        // Drag E to the top of `todo`.
        let ids: Vec<String> = r.rows.iter().filter(|x| x.group == "todo").map(|x| x.id.clone()).collect();
        let order = reorder(&ids, "P/E.md", 0);
        assert_eq!(order, ["P/E.md", "P/C.md", "P/A.md", "P/B.md"]);
        let out = set_block_key(note, block, &format!("order.{}", column_key("todo")), Some(&format_id_list(&order))).unwrap();
        assert_eq!(out, note.replace("order.todo: [P/C.md, P/A.md]", "order.todo: [P/E.md, P/C.md, P/A.md, P/B.md]"));
        let r = run(&parse(&find_blocks(&out)[0].spec).unwrap(), &ix, "2026-11-06", None);
        assert_eq!(col(&r, "todo"), ["E", "C", "A", "B"]);
        // A new column's order goes before the fence; odd names are quoted and read back.
        let out2 = set_block_key(
            &out,
            &find_blocks(&out)[0],
            &format!("order.{}", column_key("to: do")),
            Some(&format_id_list(&["a, b".to_string(), "P/x.md".into()])),
        )
        .unwrap();
        assert!(out2.contains("order.\"to: do\": [\"a, b\", P/x.md]\n```\nafter"), "{out2}");
        let spec = parse(&find_blocks(&out2)[0].spec).unwrap();
        assert_eq!(spec.order[1], ("to: do".to_string(), vec!["a, b".to_string(), "P/x.md".to_string()]));
        // Removing a key; the rest of the note is untouched.
        let back = set_block_key(&out2, &find_blocks(&out2)[0], "order.\"to: do\"", None).unwrap();
        assert_eq!(back, out);
    }

    #[test]
    fn map_locations() {
        let mut ix = Index::new();
        ix.upsert(NotePath::new("Lisbon.md"), "---\nlat: 38.72\nlng: -9.14\n---\n");
        ix.upsert(NotePath::new("Kyoto.md"), "---\nlocation: [35.01, 135.77]\n---\n");
        ix.upsert(NotePath::new("Text.md"), "---\nlocation: \"51.5, -0.12\"\n---\n");
        ix.upsert(NotePath::new("Bad.md"), "---\nlat: 123\nlng: 5\n---\n");
        ix.upsert(NotePath::new("None.md"), "# none\n");
        ix.refresh();
        let at = |n: &str| location(ix.get(&NotePath::new(n)).unwrap());
        assert_eq!(at("Lisbon.md"), Some((38.72, -9.14)));
        assert_eq!(at("Kyoto.md"), Some((35.01, 135.77)));
        assert_eq!(at("Text.md"), Some((51.5, -0.12)));
        assert_eq!((at("Bad.md"), at("None.md")), (None, None));
        assert_eq!(parse("layout: map").unwrap().layout, Layout::Map);
    }

    /// 0.11 review L11: a column whose name holds `"` or `\\` keeps its
    /// order (its key reads back as the same name).
    #[test]
    fn column_keys_read_back() {
        for col in ["todo", "to: do", "say \"hi\"", "a\\b", " pad", "it's", "#x", ""] {
            let line = format!("order.{}: [A.md]\ncolor.{}: blue", column_key(col), column_key(col));
            let spec = parse(&format!("from: P/\nlayout: kanban\n{line}\n")).unwrap();
            assert_eq!(spec.order, vec![(col.to_string(), vec!["A.md".to_string()])], "{line}");
            assert_eq!(spec.colors, vec![(col.to_string(), "blue".to_string())], "{line}");
        }
    }
}
