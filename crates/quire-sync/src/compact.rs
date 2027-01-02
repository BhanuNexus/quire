// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::BuildHasher;

use serde::{Deserialize, Serialize};

use crate::crypto::hex;
use crate::keyring::KeySet;
use crate::protocol::{DeviceId, FileId, LanePos, RevId, SpaceId};

const DAY_SECS: i64 = 24 * 3600;
const DAY_MS: i64 = DAY_SECS * 1000;
pub const SETTLE: i64 = 7 * DAY_SECS;
pub const PART_BYTES: usize = 1 << 20;
pub const FORMAT: u32 = 1;
const DROPPED_REVISIONS_WORTH_A_SNAPSHOT: u64 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    pub keep_days: u32,
    pub min_versions: usize,
}

impl Policy {
    pub const DEFAULT: Self = Self { keep_days: 90, min_versions: 10 };
}

impl Default for Policy {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub lines: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stats {
    pub kept: u64,
    pub dropped: u64,
    pub kept_bytes: u64,
    pub dropped_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub space: SpaceId,
    #[serde(default)]
    pub lane: String,
    pub generation: u32,
    pub maker: DeviceId,
    pub made: i64,
    pub epoch: u32,
    pub cut: BTreeMap<DeviceId, LanePos>,
    pub parts: Vec<Part>,
    pub starts: BTreeMap<FileId, RevId>,
    pub links: Vec<(RevId, RevId)>,
    pub stats: Stats,
    #[serde(default)]
    pub mac: String,
}

const MANIFEST_MAC: &str = "quire-sync/snapshot/v1";

impl Manifest {
    pub fn name(&self) -> String {
        name(self.generation, &self.maker)
    }

    fn body(&self) -> Vec<u8> {
        serde_json::to_vec(&Self { mac: String::new(), ..self.clone() }).unwrap_or_default()
    }

    pub fn seal(&mut self, keys: &KeySet) {
        self.epoch = keys.current();
        self.mac = hex(&keys.current_keys().mac(MANIFEST_MAC, &self.body()));
    }

    pub fn verify(&self, keys: &KeySet, space: &SpaceId, lane: &str) -> bool {
        self.format == FORMAT
            && self.space == *space
            && self.lane == lane
            && keys
                .get(self.epoch)
                .is_some_and(|k| crate::crypto::unhex(&self.mac).is_some_and(|t| k.verify_mac(MANIFEST_MAC, &self.body(), &t)))
    }
}

pub use quire_base::enc::sha256_hex;

pub fn name(generation: u32, maker: &DeviceId) -> String {
    format!("{generation:06}-{maker}")
}

pub fn parse_name(s: &str) -> Option<(u32, DeviceId)> {
    let (g, d) = (s.get(..6)?, s.get(6..)?.strip_prefix('-')?);
    if !g.bytes().all(|b| b.is_ascii_digit()) || !crate::folder::is_device_name(d) {
        return None;
    }
    Some((g.parse().ok()?, DeviceId(d.to_string())))
}

pub(crate) fn part_name(number: usize) -> String {
    format!("part-{number:06}.jsonl")
}

pub fn parse_part(s: &str) -> bool {
    s.strip_prefix("part-").is_some_and(crate::folder::is_segment_name)
}

pub fn winner<'a>(complete: impl IntoIterator<Item = &'a Manifest>) -> Option<&'a Manifest> {
    complete.into_iter().min_by(|a, b| (std::cmp::Reverse(a.generation), &a.maker).cmp(&(std::cmp::Reverse(b.generation), &b.maker)))
}

#[derive(Debug, Clone)]
pub struct Node {
    pub file: FileId,
    pub parents: Vec<RevId>,
    pub at: i64,
    pub bytes: u64,
    pub opaque: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub keep: HashSet<RevId>,
    pub starts: BTreeMap<FileId, RevId>,
    pub links: Vec<(RevId, RevId)>,
    pub stats: Stats,
}

type Nodes<S> = HashMap<RevId, Node, S>;
type Links<T> = HashMap<RevId, Vec<RevId>, T>;

fn ancestry<S: BuildHasher, T: BuildHasher>(nodes: &Nodes<S>, links: &Links<T>, r: &RevId) -> HashSet<RevId> {
    let mut seen = HashSet::new();
    let mut todo = vec![r.clone()];
    while let Some(x) = todo.pop() {
        if !seen.insert(x.clone()) {
            continue;
        }
        if let Some(n) = nodes.get(&x) {
            todo.extend(n.parents.iter().cloned());
        }
        if let Some(l) = links.get(&x) {
            todo.extend(l.iter().cloned());
        }
    }
    seen
}

pub fn plan<S: BuildHasher, T: BuildHasher>(
    nodes: &HashMap<RevId, Node, S>,
    heads: &BTreeMap<FileId, RevId>,
    links: &HashMap<RevId, Vec<RevId>, T>,
    policy: Policy,
    now: i64,
) -> Plan {
    let recent = now - i64::from(policy.keep_days) * DAY_MS;
    let mut keep: HashSet<RevId> = HashSet::new();
    #[expect(clippy::iter_over_hash_type, reason = "fills a set")]
    for (id, n) in nodes {
        let has_no_current_revision = !heads.contains_key(&n.file);
        if n.at >= recent || n.opaque || has_no_current_revision {
            keep.insert(id.clone());
        }
    }
    let mut by_file: HashMap<&FileId, Vec<&RevId>> = HashMap::new();
    #[expect(clippy::iter_over_hash_type, reason = "groups ids by file; each group is only used to fill a set")]
    for (id, n) in nodes {
        by_file.entry(&n.file).or_default().push(id);
    }
    let mut starts = BTreeMap::new();
    for (file, head) in heads {
        if !nodes.contains_key(head) {
            continue;
        }
        let ancestors = ancestry(nodes, links, head);
        keep_newest_versions(&mut keep, nodes, head, policy, now, recent);
        for unmerged in by_file.get(file).into_iter().flatten().filter(|id| !ancestors.contains(**id)) {
            keep_back_to_its_fork(&mut keep, nodes, unmerged, &ancestors);
        }
        starts.insert(file.clone(), oldest_kept_on_the_way_to(head, &keep, nodes));
    }
    keep.retain(|k| nodes.contains_key(k));
    let links = links_across_dropped(&keep, nodes, links);
    let mut stats = Stats::default();
    #[expect(clippy::iter_over_hash_type, reason = "adds up counts")]
    for (id, n) in nodes {
        if keep.contains(id) {
            stats.kept += 1;
            stats.kept_bytes += n.bytes;
        } else {
            stats.dropped += 1;
            stats.dropped_bytes += n.bytes;
        }
    }
    Plan { keep, starts, links, stats }
}

fn keep_newest_versions<S: BuildHasher>(keep: &mut HashSet<RevId>, nodes: &Nodes<S>, head: &RevId, policy: Policy, now: i64, recent: i64) {
    let mut cur = head.clone();
    let mut versions = 0;
    keep.insert(cur.clone());
    while let Some(replaced) = nodes.get(&cur).and_then(|n| n.parents.first()).filter(|p| nodes.contains_key(*p)).cloned() {
        let replaced_at = nodes.get(&cur).map_or(0, |n| if n.opaque { now } else { n.at });
        versions += 1;
        if versions < policy.min_versions || replaced_at >= recent {
            keep.insert(replaced.clone());
        }
        let runs_in_a_circle = versions > nodes.len();
        if runs_in_a_circle {
            break;
        }
        cur = replaced;
    }
}

fn keep_back_to_its_fork<S: BuildHasher>(keep: &mut HashSet<RevId>, nodes: &Nodes<S>, unmerged: &RevId, heads_ancestors: &HashSet<RevId>) {
    keep.insert(unmerged.clone());
    let mut cur = unmerged.clone();
    for _ in 0..nodes.len() {
        let Some(parent) = nodes.get(&cur).and_then(|n| n.parents.first()).cloned() else { break };
        keep.insert(parent.clone());
        if heads_ancestors.contains(&parent) || !nodes.contains_key(&parent) {
            break;
        }
        cur = parent;
    }
}

fn oldest_kept_on_the_way_to<S: BuildHasher>(head: &RevId, keep: &HashSet<RevId>, nodes: &Nodes<S>) -> RevId {
    let mut start = head.clone();
    while let Some(p) = nodes.get(&start).and_then(|n| n.parents.first()).filter(|p| keep.contains(*p) && nodes.contains_key(*p)) {
        start = p.clone();
    }
    start
}

fn links_across_dropped<S: BuildHasher, T: BuildHasher>(keep: &HashSet<RevId>, nodes: &Nodes<S>, links: &Links<T>) -> Vec<(RevId, RevId)> {
    let mut out_links = Vec::new();
    #[expect(clippy::iter_over_hash_type, reason = "the links found are sorted below")]
    for k in keep {
        let Some(n) = nodes.get(k) else { continue };
        let mut todo: VecDeque<RevId> = n.parents.iter().filter(|p| !keep.contains(*p)).cloned().collect();
        todo.extend(links.get(k).into_iter().flatten().cloned());
        let mut seen = HashSet::new();
        while let Some(x) = todo.pop_front() {
            if !seen.insert(x.clone()) {
                continue;
            }
            if keep.contains(&x) {
                out_links.push((k.clone(), x));
                continue;
            }
            if let Some(m) = nodes.get(&x) {
                todo.extend(m.parents.iter().cloned());
            }
            todo.extend(links.get(&x).into_iter().flatten().cloned());
        }
    }
    out_links.sort();
    out_links.dedup();
    out_links
}

pub const fn worth_it(s: &Stats) -> bool {
    s.dropped >= DROPPED_REVISIONS_WORTH_A_SNAPSHOT && s.dropped_bytes >= s.kept_bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u32) -> RevId {
        RevId(format!("{n:032x}"))
    }

    fn node(file: &FileId, parents: &[u32], at: i64) -> Node {
        Node { file: file.clone(), parents: parents.iter().map(|p| id(*p)).collect(), at, bytes: 300, opaque: false }
    }

    #[test]
    fn old_history_goes_ties_and_their_fork_points_stay() {
        let f = FileId("f".repeat(32));
        let now = 1000 * DAY_MS;
        let mut nodes = HashMap::new();
        nodes.insert(id(1), node(&f, &[], DAY_MS));
        for n in 2..=30 {
            nodes.insert(id(n), node(&f, &[n - 1], i64::from(n) * DAY_MS));
        }
        let (head, fork_point, lost_a_tie_and_never_merged) = (30, 5, 31);
        nodes.insert(id(lost_a_tie_and_never_merged), node(&f, &[fork_point], 6 * DAY_MS));
        let heads = BTreeMap::from([(f.clone(), id(head))]);
        let p = plan(&nodes, &heads, &HashMap::new(), Policy { keep_days: 90, min_versions: 3 }, now);
        let kept: HashSet<u32> = (1..=31).filter(|n| p.keep.contains(&id(*n))).collect();
        assert_eq!(kept, HashSet::from([28, 29, head, lost_a_tie_and_never_merged, fork_point]));
        assert_eq!(p.starts[&f], id(28));
        assert!(p.links.contains(&(id(28), id(fork_point))), "the way from 28 to 5 was dropped, so a link says it: {:?}", p.links);
        assert_eq!(p.stats.dropped, 26);
    }

    #[test]
    fn recent_history_and_unreadable_revisions_stay() {
        let f = FileId("a".repeat(32));
        let now = 1000 * DAY_MS;
        let mut nodes = HashMap::new();
        nodes.insert(id(1), node(&f, &[], 1));
        nodes.insert(id(2), node(&f, &[1], now - 10 * DAY_MS));
        nodes.insert(id(3), Node { opaque: true, ..node(&f, &[2], 0) });
        let heads = BTreeMap::from([(f.clone(), id(3))]);
        let p = plan(&nodes, &heads, &HashMap::new(), Policy { keep_days: 90, min_versions: 1 }, now);
        assert_eq!(p.keep.len(), 3, "1 is old, but was replaced only 10 days ago");
        assert_eq!(p.starts[&f], id(1));
    }

    #[test]
    fn concurrent_snapshots_pick_the_same_winner() {
        let space = SpaceId("1".repeat(32));
        let m = |g: u32, d: &str| Manifest {
            format: FORMAT,
            space: space.clone(),
            lane: String::new(),
            generation: g,
            maker: DeviceId(d.repeat(32)),
            made: 0,
            epoch: 0,
            cut: BTreeMap::new(),
            parts: vec![],
            starts: BTreeMap::new(),
            links: vec![],
            stats: Stats::default(),
            mac: String::new(),
        };
        let all = [m(2, "b"), m(2, "a"), m(1, "0")];
        assert_eq!(winner(&all).unwrap().maker.0, "a".repeat(32));
        let read_in_another_order: Vec<Manifest> = all.iter().rev().cloned().collect();
        assert_eq!(winner(&read_in_another_order).unwrap().maker.0, "a".repeat(32));
        assert_eq!(parse_name(&all[0].name()), Some((2, DeviceId("b".repeat(32)))));
        assert_eq!(parse_name("2-x"), None);
    }
}
