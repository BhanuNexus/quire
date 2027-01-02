// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use quire_markdown::Link;
use quire_vault::NotePath;

use crate::record::NoteRecord;
use crate::relations::{LinkConfig, Relations};
use crate::tokenize::fold_str;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backlink {
    pub from: NotePath,
    pub link: Arc<Link>,
    pub context: String,
}

#[derive(Debug, Default, Clone)]
pub struct Resolver {
    exact: Tables,
    folded: Tables,
}

#[derive(Debug, Default, Clone)]
struct Tables {
    by_path: HashMap<String, NotePath>,
    by_name: HashMap<String, Vec<NotePath>>,
    by_alias: HashMap<String, NotePath>,
    notes_with_path_key: HashMap<String, usize>,
    notes_with_alias_key: HashMap<String, usize>,
}

impl Tables {
    fn add(&mut self, rec: &NoteRecord, key: &dyn Fn(&str) -> String) {
        let smaller_path_owns_a_shared_key = |slot: &mut NotePath| {
            if rec.path < *slot {
                *slot = rec.path.clone();
            }
        };
        let pk = key(rec.path.without_ext());
        *self.notes_with_path_key.entry(pk.clone()).or_default() += 1;
        self.by_path.entry(pk).and_modify(smaller_path_owns_a_shared_key).or_insert_with(|| rec.path.clone());
        self.by_name.entry(key(&rec.name)).or_default().push(rec.path.clone());
        for a in &rec.aliases {
            let ak = key(a);
            *self.notes_with_alias_key.entry(ak.clone()).or_default() += 1;
            self.by_alias.entry(ak).and_modify(smaller_path_owns_a_shared_key).or_insert_with(|| rec.path.clone());
        }
    }

    fn remove(&mut self, rec: &NoteRecord, key: &dyn Fn(&str) -> String) {
        let pk = key(rec.path.without_ext());
        self.notes_with_path_key.remove(&pk);
        self.by_path.remove(&pk);
        let nk = key(&rec.name);
        if let Some(v) = self.by_name.get_mut(&nk) {
            v.retain(|p| p != &rec.path);
            if v.is_empty() {
                self.by_name.remove(&nk);
            }
        }
        for a in &rec.aliases {
            let ak = key(a);
            if let Some(n) = self.notes_with_alias_key.get_mut(&ak) {
                *n -= 1;
                if *n == 0 {
                    self.notes_with_alias_key.remove(&ak);
                    self.by_alias.remove(&ak);
                }
            }
        }
    }

    fn keys_alone(&self, rec: &NoteRecord, key: &dyn Fn(&str) -> String) -> bool {
        let mine = |k: &String| rec.aliases.iter().filter(|a| key(a) == *k).count();
        self.notes_with_path_key.get(&key(rec.path.without_ext())) == Some(&1)
            && rec.aliases.iter().map(|a| key(a)).all(|k| self.notes_with_alias_key.get(&k).copied().unwrap_or(0) == mine(&k))
    }

    fn sort(&mut self) {
        #[expect(clippy::iter_over_hash_type, reason = "sorts each list in place")]
        for v in self.by_name.values_mut() {
            v.sort_by_key(|p| (p.as_str().len(), p.as_str().to_string()));
            v.dedup();
        }
    }

    fn path_or_name(&self, t: &str, from: Option<&NotePath>, key: &dyn Fn(&str) -> String) -> Option<NotePath> {
        if let Some(p) = self.by_path.get(t) {
            return Some(p.clone());
        }
        let name = t.rsplit('/').next().unwrap_or(t);
        let cands = self.by_name.get(name)?;
        let here = from.map(NotePath::folder);
        let mut best: Option<&NotePath> = None;
        for c in cands.iter().filter(|c| !t.contains('/') || key(c.without_ext()).ends_with(t)) {
            if Some(c.folder()) == here {
                return Some(c.clone());
            }
            best = best.or(Some(c));
        }
        best.cloned()
    }
}

const MAX_NEIGHBOR_DEPTH: usize = 3;
const MAX_NEIGHBORS_VISITED: usize = 500;

fn lower(s: &str) -> String {
    s.to_lowercase()
}

pub(crate) fn note_keys(rec: &NoteRecord) -> Vec<String> {
    let mut k = vec![fold_str(&rec.name), fold_str(rec.path.without_ext())];
    k.extend(rec.aliases.iter().map(|a| fold_str(a)));
    k
}

fn keys_that_would_resolve(target: &str) -> Vec<String> {
    let raw = target.trim().trim_end_matches(".md");
    let whole = fold_str(raw);
    let last = fold_str(raw.rsplit('/').next().unwrap_or(raw));
    if last == whole { vec![whole] } else { vec![whole, last] }
}

impl Resolver {
    fn has(&self, p: &NotePath) -> bool {
        self.exact.by_name.get(&lower(p.stem())).is_some_and(|v| v.contains(p))
    }

    pub fn build<'a>(records: impl Iterator<Item = &'a NoteRecord>) -> Self {
        let mut r = Self::default();
        for rec in records {
            r.exact.add(rec, &lower);
            r.folded.add(rec, &fold_str);
        }
        r.exact.sort();
        r.folded.sort();
        r
    }

    pub fn resolve(&self, target: &str, from: Option<&NotePath>) -> Option<NotePath> {
        let raw = target.trim().trim_end_matches(".md");
        if raw.is_empty() {
            return from.cloned();
        }
        let t = raw.to_lowercase();
        if let Some(p) = self.exact.path_or_name(&t, from, &lower) {
            return Some(p);
        }
        if let Some(p) = self.exact.by_alias.get(&t) {
            return Some(p.clone());
        }
        let f = fold_str(raw);
        self.folded.path_or_name(&f, from, &fold_str).or_else(|| self.folded.by_alias.get(&f).cloned())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Direction {
    In,
    Out,
    #[default]
    Both,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UnresolvedLists {
    SortedAfterwards,
    KeptInPathOrder,
}

#[derive(Debug, Default, Clone)]
pub struct LinkGraph {
    pub resolver: Resolver,
    outgoing: HashMap<NotePath, Vec<NotePath>>,
    backlinks: HashMap<NotePath, Vec<Backlink>>,
    unresolved: HashMap<String, Vec<NotePath>>,
    missing_keys: HashMap<String, usize>,
    missing_keys_of_note: HashMap<NotePath, Vec<String>>,
    typed: HashMap<NotePath, Vec<(String, NotePath)>>,
    derived: Vec<crate::relations::DerivedEdge>,
    relations: Relations,
}

fn line_around(src: &str, link: &Link) -> String {
    let start = src[..link.range.start.min(src.len())].rfind('\n').map_or(0, |i| i + 1);
    let end = src[link.range.end.min(src.len())..].find('\n').map_or(src.len(), |i| link.range.end + i);
    src[start..end].trim().to_string()
}

impl LinkGraph {
    pub fn build<'a>(
        records: impl Iterator<Item = &'a NoteRecord> + Clone,
        source: &dyn Fn(&NotePath) -> Option<&'a str>,
        cfg: &LinkConfig,
    ) -> Self {
        let resolver = Resolver::build(records.clone());
        let mut g = Self { resolver, ..Default::default() };
        for rec in records.clone() {
            g.add_note(rec, source(&rec.path), UnresolvedLists::SortedAfterwards);
        }
        g.order_all();
        g.relate(records, source, cfg);
        g
    }

    fn order_all(&mut self) {
        #[expect(clippy::iter_over_hash_type, reason = "sorts each list in place")]
        for v in self.backlinks.values_mut() {
            v.sort_by(|a, b| a.from.cmp(&b.from));
        }
        #[expect(clippy::iter_over_hash_type, reason = "sorts each list in place")]
        for v in self.unresolved.values_mut() {
            v.sort();
        }
    }

    fn add_note(&mut self, rec: &NoteRecord, src: Option<&str>, unresolved: UnresolvedLists) {
        let mut seen = HashSet::new();
        let mut typed: Vec<(String, NotePath)> = Vec::new();
        for link in rec.links.iter().filter(|l| l.is_internal()) {
            let heading_of_the_same_note = link.target.is_empty();
            if heading_of_the_same_note {
                continue;
            }
            if let Some(to) = self.resolver.resolve(&link.target, Some(&rec.path)) {
                if let Some(field) = &link.field {
                    typed.push((field.clone(), to.clone()));
                }
                if seen.insert(to.clone()) {
                    self.outgoing.entry(rec.path.clone()).or_default().push(to.clone());
                }
                if to != rec.path {
                    let context = src.map_or_else(|| link.display.clone(), |s| line_around(s, link));
                    self.backlinks.entry(to).or_default().push(Backlink { from: rec.path.clone(), link: Arc::clone(link), context });
                }
            } else {
                for k in keys_that_would_resolve(&link.target) {
                    *self.missing_keys.entry(k.clone()).or_default() += 1;
                    self.missing_keys_of_note.entry(rec.path.clone()).or_default().push(k);
                }
                let names_an_attachment = link.target.contains('.');
                if !names_an_attachment {
                    let v = self.unresolved.entry(link.target.clone()).or_default();
                    if unresolved == UnresolvedLists::KeptInPathOrder {
                        let at = v.partition_point(|q| q <= &rec.path);
                        v.insert(at, rec.path.clone());
                    } else {
                        v.push(rec.path.clone());
                    }
                }
            }
        }
        if !typed.is_empty() {
            self.typed.insert(rec.path.clone(), typed);
        }
    }

    fn relate<'a>(
        &mut self,
        records: impl Iterator<Item = &'a NoteRecord> + Clone,
        source: &dyn Fn(&NotePath) -> Option<&'a str>,
        cfg: &LinkConfig,
    ) {
        let mut typed: Vec<(NotePath, String, NotePath)> =
            self.typed.iter().flat_map(|(from, list)| list.iter().map(|(f, to)| (from.clone(), f.clone(), to.clone()))).collect();
        typed.sort_by(|a, b| a.0.cmp(&b.0));
        self.derived = crate::derived::derive(records, source, &self.resolver, cfg);
        self.relations = Relations::build(typed, self.derived.clone(), cfg);
    }

    pub fn can_add(&self, rec: &NoteRecord) -> bool {
        let t = &self.resolver.folded;
        !self.resolver.has(&rec.path)
            && note_keys(rec).iter().all(|k| {
                !t.by_name.contains_key(k)
                    && !t.notes_with_alias_key.contains_key(k)
                    && !t.notes_with_path_key.contains_key(k)
                    && !self.missing_keys.contains_key(k)
            })
    }

    pub fn can_remove(&self, rec: &NoteRecord) -> bool {
        self.resolver.has(&rec.path)
            && self.backlinks(&rec.path).is_empty()
            && self.resolver.exact.keys_alone(rec, &lower)
            && self.resolver.folded.keys_alone(rec, &fold_str)
    }

    pub fn patch<'a>(
        &mut self,
        changed: &[&'a NoteRecord],
        removed: &[NoteRecord],
        records: impl Iterator<Item = &'a NoteRecord> + Clone,
        source: &dyn Fn(&NotePath) -> Option<&'a str>,
        cfg: &LinkConfig,
    ) {
        for rec in removed {
            self.resolver.exact.remove(rec, &lower);
            self.resolver.folded.remove(rec, &fold_str);
        }
        for rec in changed {
            if !self.resolver.has(&rec.path) {
                self.resolver.exact.add(rec, &lower);
                self.resolver.folded.add(rec, &fold_str);
            }
        }
        let gone: HashSet<&NotePath> = changed.iter().map(|r| &r.path).chain(removed.iter().map(|r| &r.path)).collect();
        let typed_before: Vec<Option<Vec<(String, NotePath)>>> = gone.iter().map(|p| self.typed.get(*p).cloned()).collect();
        #[expect(clippy::iter_over_hash_type, reason = "each removed note is unlinked on its own")]
        for p in &gone {
            if let Some(outs) = self.outgoing.remove(*p) {
                for t in outs {
                    if let Some(v) = self.backlinks.get_mut(&t) {
                        v.retain(|b| &b.from != *p);
                        if v.is_empty() {
                            self.backlinks.remove(&t);
                        }
                    }
                }
            }
            self.typed.remove(*p);
            for k in self.missing_keys_of_note.remove(*p).unwrap_or_default() {
                if let Some(n) = self.missing_keys.get_mut(&k) {
                    *n -= 1;
                    if *n == 0 {
                        self.missing_keys.remove(&k);
                    }
                }
            }
        }
        self.unresolved.retain(|_, v| {
            v.retain(|q| !gone.contains(q));
            !v.is_empty()
        });
        let mut done: HashSet<&NotePath> = HashSet::new();
        for rec in changed {
            if done.insert(&rec.path) {
                self.add_note(rec, source(&rec.path), UnresolvedLists::KeptInPathOrder);
            }
        }
        let mut appended_to: Vec<NotePath> = changed.iter().flat_map(|r| self.outgoing(&r.path).to_vec()).collect();
        appended_to.sort();
        appended_to.dedup();
        for t in appended_to {
            if let Some(v) = self.backlinks.get_mut(&t) {
                v.sort_by(|a, b| a.from.cmp(&b.from));
            }
        }
        let typed_same = gone.iter().zip(typed_before).all(|(p, before)| self.typed.get(*p) == before.as_ref());
        let derived = crate::derived::derive(records.clone(), source, &self.resolver, cfg);
        if !typed_same || derived != self.derived {
            self.relate(records, source, cfg);
        }
    }

    #[cfg(test)]
    pub(crate) fn tables_text(&self) -> String {
        fn sorted<K: std::fmt::Debug + Ord, V: std::fmt::Debug>(m: &HashMap<K, V>) -> Vec<String> {
            let mut v: Vec<(&K, &V)> = m.iter().collect();
            v.sort_by(|a, b| a.0.cmp(b.0));
            v.into_iter().map(|(k, x)| format!("{k:?}={x:?}")).collect()
        }
        let t = |t: &Tables| {
            format!(
                "path {:?}\nname {:?}\nalias {:?}\npath_n {:?}\nalias_n {:?}",
                sorted(&t.by_path),
                sorted(&t.by_name),
                sorted(&t.by_alias),
                sorted(&t.notes_with_path_key),
                sorted(&t.notes_with_alias_key)
            )
        };
        let mut by: Vec<String> = self
            .missing_keys_of_note
            .iter()
            .map(|(p, k)| {
                let mut k = k.clone();
                k.sort();
                format!("{p} {k:?}")
            })
            .collect();
        by.sort();
        format!("{}\n{}\nmissing {:?}\n{by:?}", t(&self.resolver.exact), t(&self.resolver.folded), sorted(&self.missing_keys))
    }

    pub const fn relations(&self) -> &Relations {
        &self.relations
    }

    pub fn backlinks(&self, p: &NotePath) -> &[Backlink] {
        self.backlinks.get(p).map_or(&[], Vec::as_slice)
    }

    pub fn outgoing(&self, p: &NotePath) -> &[NotePath] {
        self.outgoing.get(p).map_or(&[], Vec::as_slice)
    }

    pub fn unresolved(&self) -> Vec<(&str, &[NotePath])> {
        let mut v: Vec<_> = self.unresolved.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
        v.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(b.0)));
        v
    }

    pub fn is_orphan(&self, p: &NotePath) -> bool {
        self.backlinks(p).is_empty() && self.outgoing(p).is_empty()
    }

    pub fn neighbors(&self, start: &NotePath, depth: usize, dir: Direction) -> Vec<(NotePath, usize)> {
        let depth = depth.clamp(1, MAX_NEIGHBOR_DEPTH);
        let mut seen: HashSet<NotePath> = HashSet::from([start.clone()]);
        let mut out = Vec::new();
        let mut frontier = vec![start.clone()];
        for d in 1..=depth {
            let mut next = Vec::new();
            for p in &frontier {
                let ins = matches!(dir, Direction::In | Direction::Both).then(|| self.backlinks(p).iter().map(|b| &b.from));
                let outs = matches!(dir, Direction::Out | Direction::Both).then(|| self.outgoing(p).iter());
                for n in ins.into_iter().flatten().chain(outs.into_iter().flatten()) {
                    if seen.len() >= MAX_NEIGHBORS_VISITED {
                        return out;
                    }
                    if seen.insert(n.clone()) {
                        out.push((n.clone(), d));
                        next.push(n.clone());
                    }
                }
            }
            frontier = next;
        }
        out
    }

    pub fn edges(&self) -> impl Iterator<Item = (&NotePath, &NotePath)> {
        self.outgoing.iter().flat_map(|(a, bs)| bs.iter().map(move |b| (a, b)))
    }
}
