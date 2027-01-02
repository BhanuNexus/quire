// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

pub const POLICY_PATH: &str = ".quire/shared/agent-policy.toml";
pub const POLICY_FORMAT: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    Deny,
    Read,
    Propose,
    CreateOnly,
    Direct,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ZoneRole {
    Agent,
    Raw,
    Human,
    Private,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OpKind {
    Read,
    List,
    Create,
    Edit,
    Rename,
    Delete,
}

impl OpKind {
    pub const fn is_write(self) -> bool {
        !matches!(self, Self::Read | Self::List)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Route {
    Deny,
    Immutable,
    Propose,
    Apply,
}

impl Mode {
    pub const ALL: [Self; 5] = [Self::Deny, Self::Read, Self::Propose, Self::CreateOnly, Self::Direct];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deny => "deny",
            Self::Read => "read",
            Self::Propose => "propose",
            Self::CreateOnly => "create-only",
            Self::Direct => "direct",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == s)
    }

    pub const fn describe(self) -> &'static str {
        match self {
            Self::Deny => "not see it",
            Self::Read => "only read",
            Self::Propose => "suggest changes",
            Self::CreateOnly => "add new notes",
            Self::Direct => "write directly",
        }
    }

    pub const fn route(self, op: OpKind) -> Route {
        match (self, op) {
            (Self::Deny, _) => Route::Deny,
            (_, OpKind::Read | OpKind::List) | (Self::Direct, _) | (Self::CreateOnly, OpKind::Create) => Route::Apply,
            (Self::Read, _) => Route::Deny,
            (Self::Propose, _) => Route::Propose,
            (Self::CreateOnly, _) => Route::Immutable,
        }
    }
}

impl ZoneRole {
    pub const ALL: [Self; 4] = [Self::Agent, Self::Raw, Self::Human, Self::Private];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Raw => "raw",
            Self::Human => "human",
            Self::Private => "private",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Agent => "Agent-owned",
            Self::Raw => "Sources (raw)",
            Self::Human => "Your notes (suggestions only)",
            Self::Private => "Private (hidden from agents)",
        }
    }

    pub const fn default_mode(self) -> Mode {
        match self {
            Self::Agent => Mode::Direct,
            Self::Raw => Mode::CreateOnly,
            Self::Human => Mode::Propose,
            Self::Private => Mode::Deny,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Zone {
    pub path: String,
    pub role: ZoneRole,
    pub mode: Mode,
    #[serde(flatten)]
    pub other: toml::Table,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    pub writes_per_minute: u32,
    pub max_write_bytes: u64,
    pub max_files_per_change: u32,
    pub max_pending_per_client: u32,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            writes_per_minute: 30,
            max_write_bytes: 262_144,
            max_files_per_change: 50,
            max_pending_per_client: 200,
            other: toml::Table::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientPolicy {
    pub default: Option<Mode>,
    pub zones: BTreeMap<String, Mode>,
    pub approve_in_client: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub revoked: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub log_reads: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_folders: Option<Vec<String>>,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl ClientPolicy {
    pub const fn limited(&self) -> bool {
        self.allow_tags.is_some() || self.allow_folders.is_some()
    }

    pub fn allows(&self, path: &str, tags: &[String]) -> bool {
        if !self.limited() {
            return true;
        }
        let in_folder = self.allow_folders.as_ref().is_some_and(|fs| {
            fs.iter().any(|f| {
                let f = f.trim().trim_start_matches("./").trim_end_matches('/');
                !f.is_empty() && zone_matches(&format!("{f}/"), path)
            })
        });
        let tagged = self.allow_tags.as_ref().is_some_and(|want| {
            want.iter().any(|w| {
                let w = w.trim().trim_start_matches('#');
                !w.is_empty()
                    && tags.iter().any(|t| {
                        let t = t.trim_start_matches('#');
                        t.eq_ignore_ascii_case(w)
                            || (t.len() > w.len()
                                && t.is_char_boundary(w.len())
                                && t[..w.len()].eq_ignore_ascii_case(w)
                                && t.as_bytes()[w.len()] == b'/')
                    })
            })
        });
        in_folder || tagged
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiSwitch {
    #[default]
    On,
    Off,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Policy {
    pub format: u32,
    pub default: Mode,
    #[serde(rename = "zone")]
    pub zones: Vec<Zone>,
    pub limits: Limits,
    pub clients: BTreeMap<String, ClientPolicy>,
    #[serde(rename = "contract")]
    pub contracts: Vec<toml::Table>,
    #[serde(skip_serializing_if = "is_on")]
    pub ai: AiSwitch,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl Default for Policy {
    fn default() -> Self {
        let zone = |path: &str, role, mode| Zone { path: path.into(), role, mode, other: toml::Table::new() };
        Self {
            format: POLICY_FORMAT,
            default: Mode::Propose,
            zones: vec![zone("wiki/", ZoneRole::Agent, Mode::Direct), zone("raw/", ZoneRole::Raw, Mode::CreateOnly)],
            limits: Limits::default(),
            clients: BTreeMap::new(),
            contracts: Vec::new(),
            ai: AiSwitch::On,
            other: toml::Table::new(),
        }
    }
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde's skip_serializing_if passes a reference")]
fn is_on(a: &AiSwitch) -> bool {
    *a == AiSwitch::On
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HardRule {
    AppData,
    Instructions,
}

impl HardRule {
    pub const fn cap(self) -> Mode {
        match self {
            Self::AppData => Mode::Deny,
            Self::Instructions => Mode::Propose,
        }
    }
}

pub fn hard_rule(path: &str, templates: &str) -> Option<HardRule> {
    if path.is_ascii() && templates.is_ascii() {
        let starts =
            |s: &str, prefix: &str| s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes());
        if path.eq_ignore_ascii_case(".quire") || starts(path, ".quire/") {
            return Some(HardRule::AppData);
        }
        let name = path.rsplit('/').next().unwrap_or(path);
        let tpl = templates.trim_matches('/');
        let in_templates = starts(path, tpl) && path.as_bytes().get(tpl.len()) == Some(&b'/');
        return (path.eq_ignore_ascii_case("agents.md")
            || path.eq_ignore_ascii_case("claude.md")
            || name.eq_ignore_ascii_case("skill.md")
            || in_templates
            || starts(path, "templates/"))
        .then_some(HardRule::Instructions);
    }
    let lower = path.to_lowercase();
    if lower == ".quire" || lower.starts_with(".quire/") {
        return Some(HardRule::AppData);
    }
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    let tpl = format!("{}/", templates.trim_matches('/').to_lowercase());
    if matches!(lower.as_str(), "agents.md" | "claude.md")
        || name == "skill.md"
        || lower.starts_with(&tpl)
        || lower.starts_with("templates/")
    {
        return Some(HardRule::Instructions);
    }
    None
}

impl Policy {
    pub fn parse(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|e| e.to_string())
    }

    pub const fn is_newer(&self) -> bool {
        self.format > POLICY_FORMAT
    }

    pub fn ai_off(&self) -> bool {
        self.ai == AiSwitch::Off
    }

    pub fn client(&self, key: &str) -> Option<&ClientPolicy> {
        self.clients.get(key).or_else(|| self.clients.get(key.strip_suffix('?')?))
    }

    pub fn revoked(&self, key: &str) -> bool {
        self.client(key).is_some_and(|c| c.revoked)
    }

    pub fn zone_for(&self, path: &str) -> Option<&Zone> {
        self.zones.iter().filter(|z| zone_matches(&z.path, path)).max_by_key(|z| specificity(&z.path))
    }

    pub fn zone_mode(&self, path: &str) -> Mode {
        self.zone_for(path).map_or(self.default, |z| z.mode)
    }

    pub fn role_of(&self, path: &str) -> Option<ZoneRole> {
        self.zone_for(path).map(|z| z.role)
    }

    pub fn modes_for(&self, client: Option<&str>, unverified: bool, path: &str) -> Vec<(Mode, String)> {
        let mut out = Vec::new();
        self.modes_for_each(client, unverified, path, &mut |m, why| out.push((m, why())));
        out
    }

    pub fn modes_for_each(&self, client: Option<&str>, unverified: bool, path: &str, out: &mut dyn FnMut(Mode, &dyn Fn() -> String)) {
        let vault_zone = self.zone_for(path);
        let vault = |out: &mut dyn FnMut(Mode, &dyn Fn() -> String)| match vault_zone {
            Some(z) => out(z.mode, &|| z.path.clone()),
            None => out(self.default, &|| "default".to_string()),
        };
        let Some((key, c)) = client.and_then(|k| self.clients.get_key_value(k)) else { return vault(out) };
        let client_zone = c.zones.iter().filter(|(p, _)| zone_matches(p, path)).max_by_key(|(p, _)| specificity(p));
        let label = |what: &str| format!("{what} ({key})");
        match client_zone {
            Some((p, m)) if !unverified && vault_zone.is_none_or(|z| specificity(p) >= specificity(&z.path)) => {
                out(*m, &|| label(p));
            }
            other => {
                vault(out);
                if let Some(d) = c.default {
                    out(d, &|| label("default"));
                }
                if let Some((p, m)) = other.filter(|_| unverified) {
                    out(*m, &|| label(p));
                }
            }
        }
    }

    pub fn sentence(&self) -> String {
        let mut by_mode: Vec<(Mode, Vec<String>)> = Vec::new();
        for z in &self.zones {
            if z.mode == self.default {
                continue;
            }
            match by_mode.iter_mut().find(|(m, _)| *m == z.mode) {
                Some((_, v)) => v.push(z.path.clone()),
                None => by_mode.push((z.mode, vec![z.path.clone()])),
            }
        }
        by_mode.sort_by_key(|(m, _)| std::cmp::Reverse(rank(*m)));
        let list = |v: &[String]| match v {
            [one] => one.clone(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
            [] => String::new(),
        };
        let parts: Vec<String> = by_mode
            .iter()
            .map(|(m, paths)| match m {
                Mode::Deny => format!("can't see {}", list(paths)),
                Mode::Read => format!("can only read {}", list(paths)),
                Mode::Propose => format!("can only suggest changes in {}", list(paths)),
                Mode::CreateOnly => format!("can add new notes to {} but not change them", list(paths)),
                Mode::Direct => format!("can write directly in {}", list(paths)),
            })
            .collect();
        let elsewhere = match self.default {
            Mode::Deny => "they can't see anything else",
            Mode::Read => "everything else they can only read",
            Mode::Propose => "everywhere else they can only suggest changes",
            Mode::CreateOnly => "everywhere else they can add notes but not change them",
            Mode::Direct => "everywhere else they write directly",
        };
        if parts.is_empty() {
            return match self.default {
                Mode::Deny => "Agents can't see any notes.",
                Mode::Read => "Agents can only read notes.",
                Mode::Propose => "Agents can only suggest changes, everywhere.",
                Mode::CreateOnly => "Agents can add new notes but not change any.",
                Mode::Direct => "Agents can write directly everywhere.",
            }
            .to_string();
        }
        format!("Agents {}; {elsewhere}.", parts.join("; "))
    }
}

pub const fn rank(m: Mode) -> u8 {
    match m {
        Mode::Deny => 0,
        Mode::Read => 1,
        Mode::Propose => 2,
        Mode::CreateOnly => 3,
        Mode::Direct => 4,
    }
}

pub fn strictest(modes: impl IntoIterator<Item = (Mode, String)>, op: OpKind) -> (Mode, String) {
    modes.into_iter().min_by_key(|(m, _)| (m.route(op), rank(*m))).unwrap_or((Mode::Deny, String::new()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Widening {
    pub what: String,
}

fn probe_path(pattern: &str) -> String {
    let p = pattern.trim_start_matches("./");
    let p = p.replace("**", "a").replace(['*', '?'], "x");
    let is_note = std::path::Path::new(&p).extension().is_some_and(|e| e.eq_ignore_ascii_case("md"));
    if p.ends_with('/') {
        format!("{p}x.md")
    } else if is_note {
        p
    } else {
        format!("{p}/x.md")
    }
}

const OUTSIDE_ANY_ZONE: &str = "Note.md";

pub fn widenings(old: &Policy, new: &Policy) -> Vec<Widening> {
    let mut paths: Vec<String> = vec![OUTSIDE_ANY_ZONE.into()];
    for z in old.zones.iter().chain(&new.zones) {
        paths.push(probe_path(&z.path));
    }
    let mut clients: Vec<Option<&str>> = vec![None];
    for (k, c) in old.clients.iter().chain(&new.clients) {
        clients.push(Some(k.as_str()));
        paths.extend(c.zones.keys().map(|p| probe_path(p)));
    }
    paths.sort();
    paths.dedup();
    clients.dedup();
    let mut out: Vec<Widening> = Vec::new();
    let ops = [OpKind::Read, OpKind::Create, OpKind::Edit, OpKind::Delete];
    for client in &clients {
        for path in &paths {
            let o = ops.iter().map(|op| strictest(old.modes_for(*client, false, path), *op)).collect::<Vec<_>>();
            let n = ops.iter().map(|op| strictest(new.modes_for(*client, false, path), *op)).collect::<Vec<_>>();
            let wider = ops.iter().zip(o.iter().zip(&n)).any(|(op, (a, b))| b.0.route(*op) > a.0.route(*op));
            if wider {
                let who = client.map_or_else(|| "Agents".to_string(), |k| format!("Agent {k}"));
                let place =
                    if path == OUTSIDE_ANY_ZONE { "notes outside any zone".to_string() } else { path.trim_end_matches("x.md").to_string() };
                let (was, now) = (o.iter().map(|x| x.0).min_by_key(|m| rank(*m)), n.iter().map(|x| x.0).min_by_key(|m| rank(*m)));
                let (was, now) = (was.unwrap_or(Mode::Deny), now.unwrap_or(Mode::Deny));
                let what = format!("{who} could {} in {place} (before: {})", now.describe(), was.describe());
                if !out.iter().any(|w| w.what == what) {
                    out.push(Widening { what });
                }
            }
        }
    }
    for path in &paths {
        let (was, now) = (old.role_of(path), new.role_of(path));
        if let Some(r @ (ZoneRole::Raw | ZoneRole::Private)) = was
            && now != was
        {
            let place =
                if path == OUTSIDE_ANY_ZONE { "notes outside any zone".to_string() } else { path.trim_end_matches("x.md").to_string() };
            let label = if r == ZoneRole::Raw { "untrusted sources" } else { "private" };
            let now = now.map_or("none", ZoneRole::as_str);
            let what = format!("Notes in {place} would no longer be treated as {label} (role {} → {now})", r.as_str());
            if !out.iter().any(|w| w.what == what) {
                out.push(Widening { what });
            }
        }
    }
    let (ol, nl) = (&old.limits, &new.limits);
    for (name, a, b) in [
        ("writes per minute", u64::from(ol.writes_per_minute), u64::from(nl.writes_per_minute)),
        ("bytes per write", ol.max_write_bytes, nl.max_write_bytes),
        ("files per change", u64::from(ol.max_files_per_change), u64::from(nl.max_files_per_change)),
        ("waiting suggestions per agent", u64::from(ol.max_pending_per_client), u64::from(nl.max_pending_per_client)),
    ] {
        if b > a {
            out.push(Widening { what: format!("The limit on {name} went up from {a} to {b}") });
        }
    }
    for (k, c) in &new.clients {
        if c.approve_in_client && !old.clients.get(k).is_some_and(|o| o.approve_in_client) {
            out.push(Widening { what: format!("Agent {k} could apply changes after approval in its own app") });
        }
    }
    if old.ai_off() && !new.ai_off() {
        out.push(Widening { what: "AI would be turned back on for this vault".into() });
    }
    for (k, o) in &old.clients {
        let n = new.clients.get(k);
        if o.revoked && !n.is_some_and(|n| n.revoked) {
            out.push(Widening { what: format!("Agent {k} would get its access back (it was revoked)") });
        }
        if o.limited() {
            let empty = ClientPolicy::default();
            let n = n.unwrap_or(&empty);
            let lists = |c: &ClientPolicy| {
                let norm = |v: &Option<Vec<String>>| {
                    v.as_ref().map(|v| {
                        v.iter().map(|s| s.trim().trim_matches(['#', '/']).to_lowercase()).collect::<std::collections::BTreeSet<_>>()
                    })
                };
                (norm(&c.allow_tags), norm(&c.allow_folders))
            };
            let ((old_tags, old_folders), (new_tags, new_folders)) = (lists(o), lists(n));
            let gained = |a: &Option<std::collections::BTreeSet<String>>, b: &Option<std::collections::BTreeSet<String>>| match (a, b) {
                (Some(a), Some(b)) => !b.is_subset(a),
                (None, Some(b)) => !b.is_empty(),
                _ => false,
            };
            if !n.limited() || gained(&old_tags, &new_tags) || gained(&old_folders, &new_folders) {
                out.push(Widening { what: format!("Agent {k} could see notes outside the tags and folders it was limited to") });
            }
        }
    }
    out
}

pub fn stricter_limits(a: &Limits, b: &Limits) -> Limits {
    Limits {
        writes_per_minute: a.writes_per_minute.min(b.writes_per_minute),
        max_write_bytes: a.max_write_bytes.min(b.max_write_bytes),
        max_files_per_change: a.max_files_per_change.min(b.max_files_per_change),
        max_pending_per_client: a.max_pending_per_client.min(b.max_pending_per_client),
        other: a.other.clone(),
    }
}

pub fn path_in_zone(pattern: &str, path: &str) -> bool {
    zone_matches(pattern, path)
}

const fn is_glob(c: char) -> bool {
    matches!(c, '*' | '?' | '[')
}

fn specificity(pattern: &str) -> (usize, bool) {
    let literal = pattern.find(is_glob).unwrap_or(pattern.len());
    (literal, literal == pattern.len())
}

fn zone_matches(pattern: &str, path: &str) -> bool {
    let pattern_lit = pattern.trim_start_matches("./");
    if pattern_lit.is_ascii() && path.is_ascii() && !pattern_lit.contains(is_glob) {
        let (p, path) = (pattern_lit.as_bytes(), path.as_bytes());
        let starts = path.len() >= p.len() && path[..p.len()].eq_ignore_ascii_case(p);
        return if p.ends_with(b"/") { starts } else { starts && (path.len() == p.len() || path[p.len()] == b'/') };
    }
    let fold = |s: &str| s.nfc().collect::<String>().to_lowercase();
    let (p, path) = (fold(pattern.trim_start_matches("./")), fold(path));
    if !p.contains(is_glob) {
        return if p.ends_with('/') { path.starts_with(&p) } else { path == p || path.starts_with(&format!("{p}/")) };
    }
    let p = if p.ends_with('/') { format!("{p}**") } else { p };
    glob_match(&p.split('/').collect::<Vec<_>>(), &path.split('/').collect::<Vec<_>>())
}

fn glob_match(pat: &[&str], segs: &[&str]) -> bool {
    match pat.split_first() {
        None => segs.is_empty(),
        Some((&"**", rest)) => (0..=segs.len()).any(|i| glob_match(rest, &segs[i..])),
        Some((p, rest)) => segs.split_first().is_some_and(|(s, srest)| seg_match(p.as_bytes(), s.as_bytes()) && glob_match(rest, srest)),
    }
}

fn seg_match(p: &[u8], s: &[u8]) -> bool {
    match p.split_first() {
        None => s.is_empty(),
        Some((b'*', rest)) => (0..=s.len()).any(|i| seg_match(rest, &s[i..])),
        Some((b'?', rest)) => !s.is_empty() && seg_match(rest, &s[1..]),
        Some((c, rest)) => s.first() == Some(c) && seg_match(rest, &s[1..]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_matches_the_design() {
        let p = Policy::default();
        assert_eq!(p.zone_mode("wiki/Ropes.md"), Mode::Direct);
        assert_eq!(p.zone_mode("raw/paper.md"), Mode::CreateOnly);
        assert_eq!(p.zone_mode("Rope Notes.md"), Mode::Propose);
        assert_eq!(p.zone_mode("wikipedia.md"), Mode::Propose, "a prefix is a folder, not a string prefix");
        assert_eq!(Mode::CreateOnly.route(OpKind::Edit), Route::Immutable);
        assert_eq!(Mode::CreateOnly.route(OpKind::Create), Route::Apply);
        assert_eq!(Mode::Read.route(OpKind::Edit), Route::Deny);
        assert_eq!(Mode::Deny.route(OpKind::Read), Route::Deny);
    }

    #[test]
    fn parses_the_documented_file() {
        let text = r#"
format = 1
default = "propose"
[[zone]]
path = "wiki/"
role = "agent"
mode = "direct"
[[zone]]
path = "Private/"
role = "private"
mode = "deny"
[[zone]]
path = "**/drafts/"
role = "human"
mode = "propose"
[[zone]]
path = "wiki/people/"
role = "human"
mode = "read"
[limits]
writes_per_minute = 10
[clients."mcp:claude-code"]
default = "propose"
zones = { "wiki/" = "direct" }
approve_in_client = false
[[contract]]
name = "concept pages"
required = ["type"]
"#;
        let p = Policy::parse(text).unwrap();
        assert_eq!(p.limits.writes_per_minute, 10);
        assert_eq!(p.limits.max_write_bytes, 262_144, "missing limits keep their defaults");
        assert_eq!(p.zone_mode("private/diary.md"), Mode::Deny);
        assert_eq!(p.zone_mode("wiki/people/Ada.md"), Mode::Read, "longest literal prefix");
        assert_eq!(p.zone_mode("notes/a/drafts/x.md"), Mode::Propose, "glob");
        assert_eq!(p.zone_mode("wiki/a/drafts/x.md"), Mode::Direct, "a literal prefix beats a glob with a shorter one");
        assert_eq!(p.zone_mode("wiki/x.md"), Mode::Direct);
        assert_eq!(p.clients["mcp:claude-code"].zones["wiki/"], Mode::Direct);
        assert_eq!(p.contracts.len(), 1);
        assert!(Policy::parse("default = \"sometimes\"").is_err());
        assert!(Policy::parse("format = 2").unwrap().is_newer());
    }

    #[test]
    fn client_entries_cap_and_add_zones() {
        let p = Policy::parse(
            r#"
default = "propose"
[[zone]]
path = "wiki/"
role = "agent"
mode = "direct"
[[zone]]
path = "Private/"
role = "private"
mode = "deny"
[clients."mcp:reader"]
default = "read"
[clients."mcp:claude-code"]
default = "propose"
zones = { "wiki/" = "direct", "notes/" = "direct" }
"#,
        )
        .unwrap();
        let m = |c: Option<&str>, unverified: bool, path: &str, op: OpKind| strictest(p.modes_for(c, unverified, path), op).0;
        assert_eq!(m(Some("mcp:reader"), false, "wiki/a.md", OpKind::Edit), Mode::Read, "a client default caps zones");
        assert_eq!(m(Some("mcp:reader"), false, "Private/a.md", OpKind::Read), Mode::Deny);
        assert_eq!(m(Some("mcp:claude-code"), false, "notes/a.md", OpKind::Edit), Mode::Direct, "its own zone");
        assert_eq!(m(Some("mcp:claude-code"), false, "Other.md", OpKind::Edit), Mode::Propose);
        assert_eq!(m(Some("mcp:claude-code"), true, "notes/a.md", OpKind::Edit), Mode::Propose, "unverified: no widening");
        assert_eq!(m(Some("mcp:reader"), true, "wiki/a.md", OpKind::Edit), Mode::Read, "unverified: narrowing still applies");
        assert_eq!(m(None, false, "wiki/a.md", OpKind::Edit), Mode::Direct);
    }

    #[test]
    fn widening_is_found_and_narrowing_is_not() {
        let d = Policy::default();
        let mut narrower = Policy::default();
        narrower.zones[0].mode = Mode::Read;
        narrower.limits.writes_per_minute = 5;
        assert_eq!(widenings(&d, &narrower), []);
        let wider = Policy { default: Mode::Direct, ..Policy::default() };
        let w = widenings(&d, &wider);
        assert!(w.iter().any(|w| w.what.contains("notes outside any zone") && w.what.contains("write directly")), "{w:?}");
        let mut client = Policy::default();
        client.clients.insert("mcp:x".into(), ClientPolicy { zones: [("raw/".into(), Mode::Direct)].into(), ..Default::default() });
        assert!(widenings(&d, &client).iter().any(|w| w.what.starts_with("Agent mcp:x could write directly in raw/")));
        let mut limits = Policy::default();
        limits.limits.max_write_bytes = 10_000_000;
        assert_eq!(widenings(&d, &limits).len(), 1);
    }

    #[test]
    fn relabelling_raw_or_private_is_a_widening() {
        let d = Policy::default();
        let mut relabel = Policy::default();
        relabel.zones[1].role = ZoneRole::Human;
        let w = widenings(&d, &relabel);
        assert!(w.iter().any(|w| w.what.contains("raw/") && w.what.contains("untrusted")), "{w:?}");
        let mut gone = Policy::default();
        gone.zones.pop();
        gone.zones.push(Zone { path: "raw/".into(), role: ZoneRole::Agent, mode: Mode::Read, other: toml::Table::new() });
        assert!(widenings(&d, &gone).iter().any(|w| w.what.contains("role raw → agent")));
        let mut private = Policy::default();
        private.zones.push(Zone { path: "Private/".into(), role: ZoneRole::Private, mode: Mode::Deny, other: toml::Table::new() });
        let mut unhidden = private.clone();
        unhidden.zones[2].role = ZoneRole::Human;
        assert!(widenings(&private, &unhidden).iter().any(|w| w.what.contains("Private/") && w.what.contains("private")));
        assert!(widenings(&relabel, &d).is_empty(), "making a zone raw narrows");
    }

    fn widened(old: &Policy, new: &Policy) -> Vec<String> {
        widenings(old, new).into_iter().map(|w| w.what).collect()
    }

    fn with_client(client: ClientPolicy) -> Policy {
        Policy { clients: [("mcp:x".to_string(), client)].into(), ..Policy::default() }
    }

    fn limited_to(tags: Option<&[&str]>, folders: Option<&[&str]>) -> Policy {
        let list = |l: Option<&[&str]>| l.map(|l| l.iter().map(|s| (*s).to_string()).collect());
        with_client(ClientPolicy { allow_tags: list(tags), allow_folders: list(folders), ..ClientPolicy::default() })
    }

    #[test]
    fn raising_any_limit_is_a_widening_and_lowering_it_is_not() {
        type Raise = fn(&mut Limits);
        let d = Policy::default();
        let raise: [(&str, Raise); 4] = [
            ("writes per minute", |l| l.writes_per_minute += 1),
            ("bytes per write", |l| l.max_write_bytes += 1),
            ("files per change", |l| l.max_files_per_change += 1),
            ("waiting suggestions per agent", |l| l.max_pending_per_client += 1),
        ];
        for (name, raise) in raise {
            let mut higher = Policy::default();
            raise(&mut higher.limits);
            let found = widened(&d, &higher);
            assert!(found.len() == 1 && found[0].contains(name), "{name}: {found:?}");
            assert_eq!(widened(&higher, &d), Vec::<String>::new(), "{name} lowered");
        }
    }

    #[test]
    fn approval_in_the_agents_own_app_is_a_widening() {
        let on = with_client(ClientPolicy { approve_in_client: true, ..ClientPolicy::default() });
        let off = with_client(ClientPolicy::default());
        for before in [&off, &Policy::default()] {
            assert_eq!(widened(before, &on), ["Agent mcp:x could apply changes after approval in its own app"]);
        }
        assert_eq!(widened(&on, &off), Vec::<String>::new());
    }

    #[test]
    fn turning_ai_back_on_is_a_widening_and_turning_it_off_is_not() {
        let off = Policy { ai: AiSwitch::Off, ..Policy::default() };
        assert_eq!(widened(&off, &Policy::default()), ["AI would be turned back on for this vault"]);
        assert_eq!(widened(&Policy::default(), &off), Vec::<String>::new());
    }

    #[test]
    fn taking_back_a_revoke_is_a_widening_however_it_is_done() {
        let revoked = with_client(ClientPolicy { revoked: true, ..ClientPolicy::default() });
        let back = with_client(ClientPolicy::default());
        for after in [&back, &Policy::default()] {
            assert_eq!(widened(&revoked, after), ["Agent mcp:x would get its access back (it was revoked)"]);
        }
        assert_eq!(widened(&back, &revoked), Vec::<String>::new());
    }

    #[test]
    fn a_longer_or_missing_allow_list_is_a_widening() {
        let old = limited_to(Some(&["work"]), None);
        for (why, new) in [
            ("one more tag", limited_to(Some(&["work", "home"]), None)),
            ("another tag", limited_to(Some(&["home"]), None)),
            ("folders beside the tags: either lets a note through", limited_to(Some(&["work"]), Some(&["Home"]))),
            ("no lists", limited_to(None, None)),
            ("no entry", Policy::default()),
        ] {
            assert_eq!(widened(&old, &new), ["Agent mcp:x could see notes outside the tags and folders it was limited to"], "{why}");
        }
        let folders = limited_to(None, Some(&["Work"]));
        assert_eq!(widened(&folders, &limited_to(None, Some(&["Work", "Home"]))).len(), 1);
        for (old, new) in [
            (limited_to(Some(&["work", "home"]), Some(&["Work"])), limited_to(Some(&["work"]), None)),
            (limited_to(Some(&["work"]), Some(&["Work/"])), limited_to(Some(&["#Work"]), Some(&["work"]))),
            (limited_to(None, None), limited_to(Some(&["work"]), None)),
        ] {
            assert_eq!(widened(&old, &new), Vec::<String>::new());
        }
    }

    #[test]
    fn dropping_a_zone_or_an_entry_that_was_stricter_is_a_widening() {
        for hidden in ["Private/", "Work/*/Secret/", "Diary.md"] {
            let mut old = Policy::default();
            old.zones.push(Zone { path: hidden.into(), role: ZoneRole::Human, mode: Mode::Deny, other: toml::Table::new() });
            assert!(!widened(&old, &Policy::default()).is_empty(), "{hidden}");
            assert_eq!(widened(&Policy::default(), &old), Vec::<String>::new(), "{hidden} added");
        }
        let read_only = with_client(ClientPolicy { default: Some(Mode::Read), ..ClientPolicy::default() });
        let hidden_wiki = with_client(ClientPolicy { zones: [("wiki/".into(), Mode::Deny)].into(), ..ClientPolicy::default() });
        for old in [read_only, hidden_wiki] {
            let found = widened(&old, &Policy::default());
            assert!(!found.is_empty() && found.iter().all(|w| w.starts_with("Agent mcp:x could")), "{found:?}");
        }
    }

    #[test]
    fn zones_match_in_either_unicode_form() {
        let mut p = Policy::default();
        p.zones.push(Zone { path: "Priv\u{e9}/".into(), role: ZoneRole::Private, mode: Mode::Deny, other: toml::Table::new() });
        assert_eq!(p.zone_mode("Prive\u{301}/diary.md"), Mode::Deny, "NFD path, NFC zone");
        p.zones[2].path = "Prive\u{301}/".into();
        assert_eq!(p.zone_mode("Priv\u{e9}/diary.md"), Mode::Deny, "NFC path, NFD zone");
        assert_eq!(p.zone_mode("PRIV\u{c9}/diary.md"), Mode::Deny, "any case");
    }

    #[test]
    fn sentences() {
        assert_eq!(
            Policy::default().sentence(),
            "Agents can write directly in wiki/; can add new notes to raw/ but not change them; everywhere else they can only suggest changes."
        );
        let mut p = Policy::default();
        p.zones.push(Zone { path: "Private/".into(), role: ZoneRole::Private, mode: Mode::Deny, other: toml::Table::new() });
        assert!(p.sentence().contains("can't see Private/"));
        let bare = Policy { zones: Vec::new(), ..Policy::default() };
        assert_eq!(bare.sentence(), "Agents can only suggest changes, everywhere.");
    }

    #[test]
    fn hard_rules() {
        assert_eq!(hard_rule(".quire/agent/x.json", "Templates"), Some(HardRule::AppData));
        assert_eq!(hard_rule(".Quire/shared/agent-policy.toml", "Templates"), Some(HardRule::AppData));
        assert_eq!(hard_rule("AGENTS.md", "Templates"), Some(HardRule::Instructions));
        assert_eq!(hard_rule("claude.md", "Templates"), Some(HardRule::Instructions));
        assert_eq!(hard_rule("skills/quire/SKILL.md", "Templates"), Some(HardRule::Instructions));
        assert_eq!(hard_rule("Templates/Daily.md", "Templates"), Some(HardRule::Instructions));
        assert_eq!(hard_rule("My templates/Daily.md", "My templates"), Some(HardRule::Instructions));
        assert_eq!(hard_rule("notes/AGENTS.md", "Templates"), None, "only the root file is the vault's instructions");
        assert_eq!(hard_rule("wiki/x.md", "Templates"), None);
    }

    #[test]
    fn ascii_shortcuts_agree_with_the_unicode_path() {
        let unicode_rule = |path: &str, templates: &str| {
            let lower = path.to_lowercase();
            if lower == ".quire" || lower.starts_with(".quire/") {
                return Some(HardRule::AppData);
            }
            let name = lower.rsplit('/').next().unwrap_or(&lower);
            let tpl = format!("{}/", templates.trim_matches('/').to_lowercase());
            (matches!(lower.as_str(), "agents.md" | "claude.md")
                || name == "skill.md"
                || lower.starts_with(&tpl)
                || lower.starts_with("templates/"))
            .then_some(HardRule::Instructions)
        };
        let unicode_zone = |pattern: &str, path: &str| {
            let fold = |s: &str| s.nfc().collect::<String>().to_lowercase();
            let (p, path) = (fold(pattern.trim_start_matches("./")), fold(path));
            if p.ends_with('/') { path.starts_with(&p) } else { path == p || path.starts_with(&format!("{p}/")) }
        };
        let paths = [
            ".quire",
            ".QUIRE/x.md",
            ".quirex/a.md",
            "AGENTS.md",
            "Claude.MD",
            "a/SKILL.md",
            "Templates/Daily.md",
            "templates",
            "tpl/x.md",
            "TPL/x.md",
            "tplx/a.md",
            "/x.md",
            "Work",
            "work/a.md",
            "Workshop/a.md",
            "WORK/Public/b.md",
            "wiki",
            "x.md",
        ];
        for templates in ["Templates", "tpl", "/tpl/", ""] {
            for p in paths {
                assert_eq!(hard_rule(p, templates), unicode_rule(p, templates), "{p} with templates {templates:?}");
            }
        }
        for pattern in ["Work/", "work", "./Work/Public/", "wiki", "WIKI/", "x.md"] {
            for p in paths {
                assert_eq!(zone_matches(pattern, p), unicode_zone(pattern, p), "{pattern} on {p}");
            }
        }
    }

    fn deep_toml_inputs() -> Vec<String> {
        let n = 100_000;
        vec![
            format!("a = {}1{}\n", "[".repeat(n), "]".repeat(n)),
            format!("a = {}1{}\n", "{a = ".repeat(n), "}".repeat(n)),
            format!("a = {}1{}\n", "[{a = ".repeat(n / 2), "}]".repeat(n / 2)),
            format!("a = {}\n", "[".repeat(n)),
        ]
    }

    #[test]
    fn policy_toml_nested_100000_deep_is_refused_without_overflowing_the_stack() {
        std::thread::Builder::new()
            .spawn(|| {
                for text in deep_toml_inputs() {
                    assert!(Policy::parse(&text).is_err());
                    assert!(crate::policy_edit::PolicyDoc::parse(Some(&text)).is_err());
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
