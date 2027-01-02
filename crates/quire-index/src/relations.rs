// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use quire_markdown::fields::normalize_key;
use quire_vault::NotePath;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Hier {
    Up,
    Down,
    Same,
    Next,
    Prev,
}

impl Hier {
    pub const ALL: [Self; 5] = [Self::Up, Self::Down, Self::Same, Self::Next, Self::Prev];

    #[must_use]
    pub const fn reverse(self) -> Self {
        match self {
            Self::Up => Self::Down,
            Self::Down => Self::Up,
            Self::Same => Self::Same,
            Self::Next => Self::Prev,
            Self::Prev => Self::Next,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Up => "Parents",
            Self::Down => "Children",
            Self::Same => "Siblings",
            Self::Next => "Next",
            Self::Prev => "Previous",
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::Same => "same",
            Self::Next => "next",
            Self::Prev => "prev",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrailMode {
    #[default]
    Auto,
    On,
    Off,
}

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_string()).collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LinkConfig {
    pub up: Vec<String>,
    pub down: Vec<String>,
    pub same: Vec<String>,
    pub next: Vec<String>,
    pub prev: Vec<String>,
    pub implied: bool,
    pub trail: TrailMode,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub types: BTreeMap<String, TypeStyle>,
    #[serde(skip_serializing_if = "Dendron::is_default")]
    pub dendron: Dendron,
    #[serde(flatten)]
    pub other: toml::Table,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TypeStyle {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(flatten)]
    pub other: toml::Table,
}

#[must_use]
pub fn parse_hex_color(s: &str) -> Option<[u8; 3]> {
    let h = s.trim().strip_prefix('#')?;
    if !h.is_ascii() {
        return None;
    }
    let digit = |i: usize, n: usize| u8::from_str_radix(&h[i..i + n], 16).ok();
    match h.len() {
        6 => Some([digit(0, 2)?, digit(2, 2)?, digit(4, 2)?]),
        3 => Some([digit(0, 1)? * 17, digit(1, 1)? * 17, digit(2, 1)? * 17]),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Dendron {
    pub enabled: bool,
    pub field: String,
    pub delimiter: String,
}

impl Default for Dendron {
    fn default() -> Self {
        Self { enabled: false, field: "up".into(), delimiter: ".".into() }
    }
}

impl Dendron {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for LinkConfig {
    fn default() -> Self {
        Self {
            up: names(&["up", "parent"]),
            down: names(&["down", "child"]),
            same: names(&["same", "sibling"]),
            next: names(&["next"]),
            prev: names(&["prev"]),
            implied: true,
            trail: TrailMode::Auto,
            types: BTreeMap::new(),
            dendron: Dendron::default(),
            other: toml::Table::new(),
        }
    }
}

pub const SECTION: &str = "links";

impl LinkConfig {
    pub fn load(vault: &quire_vault::Vault) -> Self {
        quire_vault::VaultPrefs::load(vault).section(SECTION)
    }

    pub fn fields(&self, h: Hier) -> &[String] {
        match h {
            Hier::Up => &self.up,
            Hier::Down => &self.down,
            Hier::Same => &self.same,
            Hier::Next => &self.next,
            Hier::Prev => &self.prev,
        }
    }

    pub fn kind(&self, field: &str) -> Option<Hier> {
        Hier::ALL.into_iter().find(|h| self.fields(*h).iter().any(|f| normalize_key(f) == field))
    }

    pub fn field_for(&self, h: Hier) -> String {
        self.fields(h).first().map_or_else(|| h.key().to_string(), |f| normalize_key(f))
    }

    pub fn store(&self, prefs: &mut quire_vault::VaultPrefs) -> Result<(), quire_vault::PrefsError> {
        if prefs.try_section::<Self>(SECTION).ok().flatten().as_ref() == Some(self) {
            return Ok(());
        }
        let existing: toml::Table = prefs.try_section(SECTION).ok().flatten().unwrap_or_default();
        let to_table = |c: &Self| match toml::Value::try_from(c) {
            Ok(toml::Value::Table(t)) => t,
            _ => toml::Table::new(),
        };
        let defaults = to_table(&Self::default());
        let mut t = to_table(self);
        t.retain(|k, v| existing.contains_key(k) || defaults.get(k) != Some(v));
        if t.is_empty() && existing.is_empty() {
            return Ok(());
        }
        prefs.set_section(SECTION, &t)
    }

    pub fn color_of(&self, field: &str) -> Option<[u8; 3]> {
        self.types.iter().find(|(k, _)| normalize_key(k) == field).and_then(|(_, t)| t.color.as_deref()).and_then(parse_hex_color)
    }

    fn table(&self) -> HashMap<String, Hier> {
        let mut t = HashMap::new();
        for h in Hier::ALL {
            for f in self.fields(h) {
                t.entry(normalize_key(f)).or_insert(h);
            }
        }
        t
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Relation {
    pub field: String,
    pub hier: Option<Hier>,
    pub to: NotePath,
    pub implied: bool,
    pub derived: bool,
    pub origin: Option<NotePath>,
}

impl Relation {
    pub fn visible(&self, keep: &dyn Fn(&NotePath) -> bool) -> bool {
        keep(&self.to) && self.origin.as_ref().is_none_or(keep)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct DerivedEdge {
    pub(crate) from: NotePath,
    pub(crate) field: String,
    pub(crate) to: NotePath,
    pub(crate) origin: NotePath,
}

#[derive(Debug, Default, Clone)]
pub struct Relations {
    out: HashMap<NotePath, Vec<Relation>>,
    into: HashMap<NotePath, Vec<Relation>>,
    fields: HashMap<String, usize>,
    has_hierarchy: bool,
}

const MAX_WALK_STEPS: usize = 5000;
const TRAILS_COMPARED_PER_TRAIL_KEPT: usize = 4;

impl Relations {
    pub(crate) fn build(edges: Vec<(NotePath, String, NotePath)>, derived: Vec<DerivedEdge>, cfg: &LinkConfig) -> Self {
        let table = cfg.table();
        let mut r = Self::default();
        let mut seen: HashSet<(NotePath, String, NotePath, bool)> = HashSet::new();
        let mut implied = Vec::new();
        let all = edges.into_iter().map(|e| (e, None)).chain(derived.into_iter().map(|d| ((d.from, d.field, d.to), Some(d.origin))));
        for ((from, field, to), origin) in all {
            let is_derived = origin.is_some();
            if !is_derived {
                *r.fields.entry(field.clone()).or_default() += 1;
            }
            if from == to {
                continue;
            }
            let hier = table.get(&field).copied();
            r.has_hierarchy |= hier.is_some();
            if !seen.insert((from.clone(), field.clone(), to.clone(), false)) {
                continue;
            }
            let back =
                Relation { field: field.clone(), hier, to: from.clone(), implied: false, derived: is_derived, origin: origin.clone() };
            r.into.entry(to.clone()).or_default().push(back);
            if let Some(h) = hier.filter(|_| cfg.implied) {
                implied.push((to.clone(), h.reverse(), from.clone(), origin.clone()));
            }
            r.out.entry(from).or_default().push(Relation { field, hier, to, implied: false, derived: is_derived, origin });
        }
        for (from, h, to, origin) in implied {
            let field = cfg.field_for(h);
            let list = r.out.entry(from.clone()).or_default();
            let written_both_ways = list.iter().any(|e| e.hier == Some(h) && e.to == to);
            if written_both_ways || !seen.insert((from, field.clone(), to.clone(), true)) {
                continue;
            }
            list.push(Relation { field, hier: Some(h), to, implied: true, derived: false, origin });
        }
        r
    }

    fn sorted_out(&self) -> Vec<(&NotePath, &Vec<Relation>)> {
        let mut notes: Vec<(&NotePath, &Vec<Relation>)> = self.out.iter().collect();
        notes.sort_by(|a, b| a.0.cmp(b.0));
        notes
    }

    pub fn written(&self) -> impl Iterator<Item = (&NotePath, &str, &NotePath)> {
        self.sorted_out()
            .into_iter()
            .flat_map(|(from, list)| list.iter().filter(|e| !e.implied && !e.derived).map(move |e| (from, e.field.as_str(), &e.to)))
    }

    pub fn derived(&self) -> impl Iterator<Item = (&NotePath, &str, &NotePath, &NotePath)> {
        self.sorted_out().into_iter().flat_map(|(from, list)| {
            list.iter().filter(|e| e.derived).filter_map(move |e| Some((from, e.field.as_str(), &e.to, e.origin.as_ref()?)))
        })
    }

    pub fn merged(parts: &[&Self], cross: Vec<(NotePath, String, NotePath)>, cfg: &LinkConfig) -> Self {
        let mut edges: Vec<(NotePath, String, NotePath)> =
            parts.iter().flat_map(|r| r.written().map(|(f, field, t)| (f.clone(), field.to_string(), t.clone()))).collect();
        edges.extend(cross);
        let derived = parts
            .iter()
            .flat_map(|r| r.derived())
            .map(|(from, field, to, origin)| DerivedEdge {
                from: from.clone(),
                field: field.to_string(),
                to: to.clone(),
                origin: origin.clone(),
            })
            .collect();
        Self::build(edges, derived, cfg)
    }

    pub fn of(&self, p: &NotePath) -> &[Relation] {
        self.out.get(p).map_or(&[], Vec::as_slice)
    }

    pub fn incoming(&self, p: &NotePath) -> &[Relation] {
        self.into.get(p).map_or(&[], Vec::as_slice)
    }

    pub fn related(&self, p: &NotePath, h: Hier) -> Vec<&NotePath> {
        let mut v: Vec<&NotePath> = Vec::new();
        for e in self.of(p).iter().filter(|e| e.hier == Some(h)) {
            if !v.contains(&&e.to) {
                v.push(&e.to);
            }
        }
        v
    }

    pub fn related_where(&self, p: &NotePath, h: Hier, keep: &dyn Fn(&NotePath) -> bool) -> Vec<&NotePath> {
        let mut v: Vec<&NotePath> = Vec::new();
        for e in self.of(p).iter().filter(|e| e.hier == Some(h) && e.visible(keep)) {
            if !v.contains(&&e.to) {
                v.push(&e.to);
            }
        }
        v
    }

    pub fn parents(&self, p: &NotePath) -> Vec<&NotePath> {
        self.related(p, Hier::Up)
    }

    pub fn children(&self, p: &NotePath) -> Vec<&NotePath> {
        self.related(p, Hier::Down)
    }

    pub fn fields(&self) -> Vec<(&str, usize)> {
        let mut v: Vec<(&str, usize)> = self.fields.iter().map(|(k, n)| (k.as_str(), *n)).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        v
    }

    pub const fn has_hierarchy(&self) -> bool {
        self.has_hierarchy
    }

    pub fn walk(&self, start: &NotePath, h: Hier, depth: usize) -> Vec<(NotePath, usize)> {
        let mut seen: HashSet<&NotePath> = HashSet::from([start]);
        let mut out = Vec::new();
        let mut queue = VecDeque::from([(start, 0usize)]);
        let mut steps = 0;
        while let Some((p, d)) = queue.pop_front() {
            steps += 1;
            if d >= depth || steps > MAX_WALK_STEPS {
                continue;
            }
            for n in self.related(p, h) {
                if seen.insert(n) {
                    out.push((n.clone(), d + 1));
                    queue.push_back((n, d + 1));
                }
            }
        }
        out
    }

    pub fn siblings(&self, p: &NotePath) -> Vec<NotePath> {
        let mut v: Vec<NotePath> = self.related(p, Hier::Same).into_iter().cloned().collect();
        for parent in self.parents(p) {
            let mut kids: Vec<&NotePath> = self.children(parent);
            kids.sort();
            for k in kids {
                if k != p && !v.contains(k) {
                    v.push(k.clone());
                }
            }
        }
        v
    }

    pub fn trails(&self, p: &NotePath, max_paths: usize, max_depth: usize) -> Vec<Vec<NotePath>> {
        self.trails_where(p, max_paths, max_depth, &|_| true)
    }

    pub fn trails_where(&self, p: &NotePath, max_paths: usize, max_depth: usize, keep: &dyn Fn(&NotePath) -> bool) -> Vec<Vec<NotePath>> {
        let mut out: Vec<Vec<NotePath>> = Vec::new();
        let mut steps = 0;
        let mut stack: Vec<Vec<&NotePath>> = vec![vec![p]];
        while let Some(path) = stack.pop() {
            steps += 1;
            if steps > MAX_WALK_STEPS || out.len() >= max_paths * TRAILS_COMPARED_PER_TRAIL_KEPT {
                break;
            }
            let last = *path.last().expect("never empty");
            let parents: Vec<&NotePath> = self.related_where(last, Hier::Up, keep).into_iter().filter(|q| !path.contains(q)).collect();
            if parents.is_empty() || path.len() > max_depth {
                if path.len() > 1 {
                    out.push(path.iter().rev().map(|q| (*q).clone()).collect());
                }
                continue;
            }
            for q in parents.into_iter().rev() {
                let mut next = path.clone();
                next.push(q);
                stack.push(next);
            }
        }
        out.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
        out.dedup();
        out.truncate(max_paths);
        out
    }

    pub fn step(&self, p: &NotePath, forward: bool) -> Option<NotePath> {
        let h = if forward { Hier::Next } else { Hier::Prev };
        if let Some(n) = self.related(p, h).first() {
            return Some((*n).clone());
        }
        let parent = *self.parents(p).first()?;
        let mut kids: Vec<&NotePath> = self.children(parent);
        kids.sort_by_key(|k| k.stem().to_lowercase());
        let i = kids.iter().position(|k| *k == p)?;
        let j = if forward { i + 1 } else { i.checked_sub(1)? };
        kids.get(j).map(|k| (*k).clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> NotePath {
        NotePath::new(format!("{s}.md"))
    }

    fn rel(edges: &[(&str, &str, &str)], cfg: &LinkConfig) -> Relations {
        Relations::build(edges.iter().map(|(a, f, b)| (p(a), (*f).to_string(), p(b))).collect(), Vec::new(), cfg)
    }

    #[test]
    fn hierarchy_fields_imply_their_reverse() {
        let cfg = LinkConfig::default();
        let r = rel(&[("A", "up", "Root"), ("B", "parent", "Root"), ("A", "next", "B"), ("A", "supports", "Claim")], &cfg);
        assert_eq!(r.children(&p("Root")), [&p("A"), &p("B")]);
        assert!(r.of(&p("Root")).iter().all(|e| e.implied && e.field == "down"));
        assert_eq!(r.related(&p("B"), Hier::Prev), [&p("A")]);
        assert_eq!(r.siblings(&p("A")), [p("B")]);
        assert!(r.related(&p("Claim"), Hier::Down).is_empty(), "free-form types imply nothing");
        assert_eq!(r.incoming(&p("Claim"))[0].to, p("A"));
        assert!(r.has_hierarchy());
        let off = LinkConfig { implied: false, ..LinkConfig::default() };
        assert_eq!(rel(&[("A", "up", "Root")], &off).children(&p("Root")), Vec::<&NotePath>::new());
    }

    #[test]
    fn edges_written_both_ways_count_once() {
        let r = rel(&[("A", "up", "Root"), ("Root", "down", "A")], &LinkConfig::default());
        assert_eq!(r.of(&p("Root")).len(), 1);
        assert_eq!(r.of(&p("A")).len(), 1);
    }

    #[test]
    fn custom_field_names() {
        let cfg = LinkConfig { up: vec!["Broader".into()], down: vec!["narrower".into()], ..LinkConfig::default() };
        let r = rel(&[("A", "broader", "Root"), ("B", "up", "Root")], &cfg);
        assert_eq!(r.children(&p("Root")), [&p("A")]);
        assert_eq!(r.of(&p("Root"))[0].field, "narrower");
        assert_eq!(r.fields(), [("broader", 1), ("up", 1)]);
    }

    #[test]
    fn cycles_end_walks_and_trails() {
        let cfg = LinkConfig::default();
        let r = rel(&[("A", "up", "B"), ("B", "up", "C"), ("C", "up", "A"), ("A", "up", "Top")], &cfg);
        let up = r.walk(&p("A"), Hier::Up, 50);
        assert_eq!(up.len(), 3);
        let trails = r.trails(&p("A"), 5, 50);
        assert_eq!(trails[0], [p("Top"), p("A")]);
        assert!(trails.iter().all(|t| t.last() == Some(&p("A"))));
        assert_eq!(r.trails(&p("Top"), 5, 50), Vec::<Vec<NotePath>>::new());
    }

    #[test]
    fn several_parents_give_several_trails() {
        let r = rel(&[("Leaf", "up", "X"), ("Leaf", "up", "Y"), ("X", "up", "Root"), ("Y", "up", "Root")], &LinkConfig::default());
        let t = r.trails(&p("Leaf"), 5, 10);
        assert_eq!(t, [vec![p("Root"), p("X"), p("Leaf")], vec![p("Root"), p("Y"), p("Leaf")]]);
        assert_eq!(r.walk(&p("Root"), Hier::Down, 1), [(p("X"), 1), (p("Y"), 1)]);
        assert_eq!(r.walk(&p("Root"), Hier::Down, 5).len(), 3);
    }

    #[test]
    fn stepping_between_siblings() {
        let r = rel(&[("A", "up", "R"), ("B", "up", "R"), ("C", "up", "R"), ("C", "next", "A")], &LinkConfig::default());
        assert_eq!(r.step(&p("A"), true), Some(p("B")));
        assert_eq!(r.step(&p("B"), false), Some(p("A")));
        assert_eq!(r.step(&p("C"), true), Some(p("A")), "an explicit next wins");
        assert_eq!(r.step(&p("A"), false), Some(p("C")), "implied prev from C's next");
        assert_eq!(r.step(&p("R"), true), None);
    }

    #[test]
    fn config_reads_from_toml() {
        let c: LinkConfig = toml::from_str("up = [\"parent\"]\nimplied = false\ntrail = \"off\"\n").unwrap();
        assert_eq!(c.kind("parent"), Some(Hier::Up));
        assert_eq!(c.kind("up"), None);
        assert_eq!(c.kind("child"), Some(Hier::Down));
        assert!(!c.implied);
        assert_eq!(c.trail, TrailMode::Off);
    }

    const HAND: &str = "# Shared settings
format = 1

[web]
hide = [\"Journal/\"]   # not on the web

[links]
# what means \"parent\" here
up = [\"up\", \"parent\"]   # my parents
implied = true
future_key = \"kept\"

[links.types.supports]
color = \"#2e7d32\"
note = \"also kept\"

[tail]
x = 1
";

    #[test]
    fn settings_round_trip_keeps_every_other_byte() {
        let mut prefs = quire_vault::VaultPrefs::parse(HAND).unwrap();
        let cfg: LinkConfig = prefs.section(SECTION);
        assert_eq!(cfg.color_of("supports"), Some([0x2e, 0x7d, 0x32]));
        cfg.store(&mut prefs).unwrap();
        assert_eq!(prefs.to_text(), HAND, "saving what was read changes nothing");
        let mut edited = cfg.clone();
        edited.implied = false;
        edited.down = vec!["child".into(), "kid".into()];
        edited.types.entry("contradicts".into()).or_default().color = Some("#c62828".into());
        edited.store(&mut prefs).unwrap();
        let out = prefs.to_text();
        assert!(out.starts_with("# Shared settings\nformat = 1\n\n[web]\nhide = [\"Journal/\"]   # not on the web\n\n[links]\n# what means \"parent\" here\nup = [\"up\", \"parent\"]   # my parents\nimplied = false\nfuture_key = \"kept\""), "{out}");
        assert!(
            out.contains("down = [\"child\", \"kid\"]")
                && out.contains("note = \"also kept\"")
                && out.contains("[links.types.contradicts]"),
            "{out}"
        );
        assert!(out.ends_with("[tail]\nx = 1\n"), "{out}");
        let again: LinkConfig = quire_vault::VaultPrefs::parse(&out).unwrap().section(SECTION);
        assert_eq!(again, edited);
    }

    #[test]
    fn default_settings_write_nothing_extra() {
        let mut prefs = quire_vault::VaultPrefs::parse("format = 1\n").unwrap();
        LinkConfig::default().store(&mut prefs).unwrap();
        let out = prefs.to_text();
        assert_eq!(out, "format = 1\n", "nothing is written for defaults");
    }

    #[test]
    fn colours_parse() {
        assert_eq!(parse_hex_color("#fff"), Some([255, 255, 255]));
        assert_eq!(parse_hex_color(" #0a0B0c "), Some([10, 11, 12]));
        assert_eq!(parse_hex_color("red"), None);
        assert_eq!(parse_hex_color("#12345"), None);
        assert_eq!(parse_hex_color("#é12345"), None);
    }

    #[test]
    fn settings_keep_comments_in_arrays_inline_tables_quotes_and_crlf() {
        let cases = [
            "# top\nformat = 1\n\n[links]\n# my hierarchy\nup = [\n  \"up\",   # primary\n  'parent',\n]\nimplied = true # why\nmystery = 3\n\n[git]\nauto_commit = false # keep\n",
            "format = 1\r\n\r\n[links]\r\nup = [\"up\", \"parent\"]\r\nimplied = true\r\n\r\n[git]\r\nx = 1\r\n",
            "format = 1\n[links]\nimplied = true\ntypes = { supports = { color = \"#112233\" } } # colors\n[[other]]\nname = \"a\"\n[[other]]\nname = \"b\"\n",
            "format = 1\n[links]\nimplied = true\n[links.types.supports]\n# blue\ncolor = '#112233'\n",
        ];
        for text in cases {
            let mut p = quire_vault::VaultPrefs::parse(text).unwrap();
            let cfg: LinkConfig = p.section(SECTION);
            cfg.store(&mut p).unwrap();
            assert_eq!(p.to_text(), text, "unchanged config changes nothing");
            let mut c = cfg.clone();
            c.implied = false;
            c.store(&mut p).unwrap();
            let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
            let want = if text.contains("implied = true # why") {
                text.replace("implied = true # why", "implied = false # why")
            } else {
                text.replace(&format!("implied = true{eol}"), &format!("implied = false{eol}"))
            };
            assert_eq!(p.to_text(), want, "only `implied` changes");
        }
        let t = "format = 1\n[links]\n# hand\nup = [ 'up' , 'parent' ]\nimplied = true\n";
        let mut p = quire_vault::VaultPrefs::parse(t).unwrap();
        LinkConfig::default().store(&mut p).unwrap();
        assert_eq!(p.to_text(), t, "odd spacing stays when nothing changed");
    }
}
