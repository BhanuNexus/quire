// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeSet, HashMap, VecDeque};

use quire_index::{Index, Joined};
use quire_vault::NotePath;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphNode {
    pub path: NotePath,
    pub title: String,
    pub degree: usize,
    pub depth: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Graph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<(usize, usize)>,
    pub edge_types: Vec<Option<String>>,
    pub types: Vec<String>,
    pub type_colors: std::collections::BTreeMap<String, [u8; 3]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    All { orphans: bool },
    Around { focus: NotePath, depth: usize },
}

impl Graph {
    pub fn build(ix: &Index, scope: &Scope) -> Self {
        Self::build_joined(&Joined::main_only(ix), scope)
    }

    pub fn build_joined(ix: &Joined<'_>, scope: &Scope) -> Self {
        let mut adj: HashMap<NotePath, BTreeSet<NotePath>> = HashMap::new();
        for p in ix.paths() {
            adj.entry(p.clone()).or_default();
            for t in &ix.outgoing(&p) {
                if *t != p && ix.get(t).is_some() {
                    adj.entry(p.clone()).or_default().insert(t.clone());
                    adj.entry(t.clone()).or_default().insert(p.clone());
                }
            }
        }
        let mut depth: HashMap<NotePath, usize> = HashMap::new();
        match scope {
            Scope::All { orphans } =>
            {
                #[expect(clippy::iter_over_hash_type, reason = "fills a map")]
                for (p, n) in &adj {
                    if *orphans || !n.is_empty() {
                        depth.insert(p.clone(), 0);
                    }
                }
            }
            Scope::Around { focus, depth: max } => {
                if adj.contains_key(focus) {
                    let mut queue = VecDeque::from([(focus.clone(), 0)]);
                    depth.insert(focus.clone(), 0);
                    while let Some((p, d)) = queue.pop_front() {
                        if d == *max {
                            continue;
                        }
                        for n in &adj[&p] {
                            if !depth.contains_key(n) {
                                depth.insert(n.clone(), d + 1);
                                queue.push_back((n.clone(), d + 1));
                            }
                        }
                    }
                }
            }
        }
        let mut paths: Vec<&NotePath> = depth.keys().collect();
        paths.sort();
        let index: HashMap<&NotePath, usize> = paths.iter().enumerate().map(|(i, p)| (*p, i)).collect();
        let mut edges = BTreeSet::new();
        for (i, p) in paths.iter().enumerate() {
            for n in &adj[*p] {
                if let Some(&j) = index.get(n) {
                    edges.insert((i.min(j), i.max(j)));
                }
            }
        }
        let mut degree = vec![0; paths.len()];
        for &(a, b) in &edges {
            degree[a] += 1;
            degree[b] += 1;
        }
        let nodes = paths
            .iter()
            .enumerate()
            .map(|(i, p)| GraphNode {
                path: (*p).clone(),
                title: ix.get(p).map_or_else(|| p.stem().to_string(), |r| r.title.clone()),
                degree: degree[i],
                depth: depth[*p],
            })
            .collect();
        let edges: Vec<(usize, usize)> = edges.into_iter().collect();
        let rel = ix.relations();
        let typed = |a: &NotePath, b: &NotePath| rel.of(a).iter().find(|e| !e.implied && e.to == *b).map(|e| e.field.clone());
        let edge_types: Vec<Option<String>> =
            edges.iter().map(|&(a, b)| typed(paths[a], paths[b]).or_else(|| typed(paths[b], paths[a]))).collect();
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for t in edge_types.iter().flatten() {
            *counts.entry(t.as_str()).or_default() += 1;
        }
        let mut types: Vec<(&str, usize)> = counts.into_iter().collect();
        types.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let types: Vec<String> = types.into_iter().map(|(t, _)| t.to_string()).collect();
        let cfg = ix.link_config();
        let type_colors = types.iter().filter_map(|t| cfg.color_of(t).map(|c| (t.clone(), c))).collect();
        Self { nodes, edges, edge_types, types, type_colors }
    }

    pub fn neighbours(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        self.edges.iter().filter_map(move |&(a, b)| {
            if a == i {
                Some(b)
            } else if b == i {
                Some(a)
            } else {
                None
            }
        })
    }
}

const IDEAL_EDGE_LENGTH: f32 = 60.0;
const START_SPREAD: f32 = 1.2;
const HEAT_AFTER_A_GRAPH_CHANGE: f32 = 0.5;
const SETTLED_HEAT: f32 = 0.02;
const COOLING_PER_STEP: f32 = 0.985;
const REPULSION_REACH_IN_EDGES: f32 = 2.0;
const PULL_TO_THE_MIDDLE: f32 = 0.02;
const PULL_TO_THE_MIDDLE_UNLINKED: f32 = 0.06;
const FORCE_TO_VELOCITY: f32 = 0.02;
const VELOCITY_KEPT_PER_STEP: f32 = 0.55;
const SAME_SPOT_DISTANCE_SQUARED: f32 = 0.01;
const SAME_SPOT_NUDGE: [f32; 2] = [0.1, 0.05];
const SAME_SPOT_NUDGE_SQUARED: f32 = 0.0125;
const SHORTEST_EDGE: f32 = 0.01;

#[derive(Debug, Clone)]
pub struct Layout {
    pub pos: Vec<[f32; 2]>,
    vel: Vec<[f32; 2]>,
    k: f32,
    heat: f32,
    pub pinned: Option<usize>,
}

fn stable_start(p: &NotePath) -> [f32; 2] {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let mut h = FNV_OFFSET;
    for b in p.as_str().bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(FNV_PRIME);
    }
    let x = (h & 0xffff) as f32 / 65535.0 - 0.5;
    let y = ((h >> 16) & 0xffff) as f32 / 65535.0 - 0.5;
    [x, y]
}

impl Layout {
    pub fn new(g: &Graph) -> Self {
        let k = IDEAL_EDGE_LENGTH;
        let spread = k * (g.nodes.len() as f32).sqrt().max(1.0) * START_SPREAD;
        let pos = g.nodes.iter().map(|n| stable_start(&n.path)).map(|[x, y]| [x * spread, y * spread]).collect();
        Self { pos, vel: vec![[0.0; 2]; g.nodes.len()], k, heat: 1.0, pinned: None }
    }

    pub fn carry_over(&mut self, old_graph: &Graph, old: &Self, g: &Graph) {
        let at: HashMap<&NotePath, [f32; 2]> = old_graph.nodes.iter().zip(&old.pos).map(|(n, p)| (&n.path, *p)).collect();
        for (i, n) in g.nodes.iter().enumerate() {
            if let Some(p) = at.get(&n.path) {
                self.pos[i] = *p;
            }
        }
        self.heat = HEAT_AFTER_A_GRAPH_CHANGE;
    }

    pub fn settled(&self) -> bool {
        self.heat < SETTLED_HEAT
    }

    pub fn reheat(&mut self, to: f32) {
        self.heat = self.heat.max(to);
    }

    pub fn step(&mut self, g: &Graph) -> f32 {
        let n = g.nodes.len();
        if n == 0 {
            return 0.0;
        }
        let k = self.k;
        let mut force = vec![[0.0f32; 2]; n];
        let cell = REPULSION_REACH_IN_EDGES * k;
        let key = |p: [f32; 2]| ((p[0] / cell).floor() as i32, (p[1] / cell).floor() as i32);
        let mut grid: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for (i, p) in self.pos.iter().enumerate() {
            grid.entry(key(*p)).or_default().push(i);
        }
        for (i, p) in self.pos.iter().enumerate() {
            let (cx, cy) = key(*p);
            for dx in -1..=1 {
                for dy in -1..=1 {
                    let Some(bucket) = grid.get(&(cx + dx, cy + dy)) else { continue };
                    for &j in bucket {
                        if j == i {
                            continue;
                        }
                        let q = self.pos[j];
                        let (mut ddx, mut ddy) = (p[0] - q[0], p[1] - q[1]);
                        let mut d2 = ddx * ddx + ddy * ddy;
                        if d2 < SAME_SPOT_DISTANCE_SQUARED {
                            ddx = if i < j { SAME_SPOT_NUDGE[0] } else { -SAME_SPOT_NUDGE[0] };
                            ddy = SAME_SPOT_NUDGE[1];
                            d2 = SAME_SPOT_NUDGE_SQUARED;
                        }
                        if d2 >= cell * cell {
                            continue;
                        }
                        let fade_to_zero_at_reach = 1.0 - d2 / (cell * cell);
                        let f = k * k / d2 * fade_to_zero_at_reach;
                        force[i][0] += ddx * f;
                        force[i][1] += ddy * f;
                    }
                }
            }
        }
        for &(a, b) in &g.edges {
            let (dx, dy) = (self.pos[b][0] - self.pos[a][0], self.pos[b][1] - self.pos[a][1]);
            let d = dx.hypot(dy).max(SHORTEST_EDGE);
            let f = d / k;
            force[a][0] += dx * f;
            force[a][1] += dy * f;
            force[b][0] -= dx * f;
            force[b][1] -= dy * f;
        }
        for (i, p) in self.pos.iter().enumerate() {
            let pull = if g.nodes[i].degree == 0 { PULL_TO_THE_MIDDLE_UNLINKED } else { PULL_TO_THE_MIDDLE };
            force[i][0] -= p[0] * pull;
            force[i][1] -= p[1] * pull;
        }
        let max_step = k * self.heat;
        let mut moved = 0.0f32;
        for (i, ((v, p), f)) in self.vel.iter_mut().zip(self.pos.iter_mut()).zip(&force).enumerate() {
            if self.pinned == Some(i) {
                *v = [0.0; 2];
                continue;
            }
            *v = [(v[0] + f[0] * FORCE_TO_VELOCITY) * VELOCITY_KEPT_PER_STEP, (v[1] + f[1] * FORCE_TO_VELOCITY) * VELOCITY_KEPT_PER_STEP];
            let len = v[0].hypot(v[1]);
            let scale = if len > max_step { max_step / len } else { 1.0 };
            p[0] += v[0] * scale;
            p[1] += v[1] * scale;
            moved = moved.max(len * scale);
        }
        self.heat *= COOLING_PER_STEP;
        moved
    }

    pub fn bounds(&self) -> ([f32; 2], [f32; 2]) {
        let mut lo = [f32::INFINITY; 2];
        let mut hi = [f32::NEG_INFINITY; 2];
        for p in &self.pos {
            lo = [lo[0].min(p[0]), lo[1].min(p[1])];
            hi = [hi[0].max(p[0]), hi[1].max(p[1])];
        }
        if lo[0].is_infinite() { ([0.0; 2], [0.0; 2]) } else { (lo, hi) }
    }
}

impl crate::workspace::Workspace {
    pub fn link_graph(&self, scope: &Scope) -> Graph {
        let mut g = self.with_notes(|n| Graph::build_joined(n, scope));
        if !self.settings.editing.display_titles {
            for n in &mut g.nodes {
                n.title = n.path.stem().to_string();
            }
        }
        g
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quire_index::NoteRecord;

    fn index(files: &[(&str, &str)]) -> Index {
        let mut ix = Index::new();
        for (p, s) in files {
            ix.insert_record(NoteRecord::from_source(NotePath::new(*p), s), (*s).to_string());
        }
        ix.refresh();
        ix
    }

    fn files() -> Vec<(&'static str, &'static str)> {
        vec![
            ("A.md", "[[B]] [[C]] [[Missing]] [[A]]"),
            ("B.md", "[[C]]"),
            ("C.md", "[[D]]"),
            ("D.md", "end"),
            ("Lonely.md", "nobody links here"),
        ]
    }

    #[test]
    fn builds_undirected_edges_and_scopes() {
        let ix = index(&files());
        let all = Graph::build(&ix, &Scope::All { orphans: true });
        assert_eq!(all.nodes.len(), 5);
        let name = |i: usize| all.nodes[i].path.stem().to_string();
        let edges: Vec<(String, String)> = all.edges.iter().map(|&(a, b)| (name(a), name(b))).collect();
        assert_eq!(edges, [("A", "B"), ("A", "C"), ("B", "C"), ("C", "D")].map(|(a, b)| (a.to_string(), b.to_string())));
        assert_eq!(all.nodes.iter().find(|n| n.path.stem() == "C").unwrap().degree, 3);

        let linked = Graph::build(&ix, &Scope::All { orphans: false });
        assert!(!linked.nodes.iter().any(|n| n.path.stem() == "Lonely"));

        let near = Graph::build(&ix, &Scope::Around { focus: NotePath::new("A.md"), depth: 1 });
        let mut names: Vec<&str> = near.nodes.iter().map(|n| n.path.stem()).collect();
        names.sort_unstable();
        assert_eq!(names, ["A", "B", "C"]);
        assert_eq!(near.nodes.iter().find(|n| n.path.stem() == "A").unwrap().depth, 0);
        let two = Graph::build(&ix, &Scope::Around { focus: NotePath::new("A.md"), depth: 2 });
        assert_eq!(two.nodes.len(), 4);
        assert!(all.edge_types.iter().all(Option::is_none) && all.types.is_empty());
    }

    #[test]
    fn edges_carry_their_link_type() {
        let ix = index(&[("A.md", "up:: [[B]]\n[[C]]"), ("B.md", "[supports:: [[C]]]"), ("C.md", "up:: [[B]]\n[[A]]")]);
        let g = Graph::build(&ix, &Scope::All { orphans: true });
        let name = |i: usize| g.nodes[i].path.stem().to_string();
        let typed: Vec<(String, String, Option<&str>)> =
            g.edges.iter().zip(&g.edge_types).map(|(&(a, b), t)| (name(a), name(b), t.as_deref())).collect();
        assert_eq!(
            typed,
            [("A".into(), "B".into(), Some("up")), ("A".into(), "C".into(), None), ("B".into(), "C".into(), Some("supports"))]
        );
        assert_eq!(g.types, ["supports", "up"]);
    }

    #[test]
    fn layout_settles_with_linked_notes_closer_than_unlinked() {
        let ix = index(&files());
        let g = Graph::build(&ix, &Scope::All { orphans: true });
        let mut l = Layout::new(&g);
        let mut steps = 0;
        while !l.settled() && steps < 2000 {
            l.step(&g);
            steps += 1;
        }
        assert!(l.settled(), "settles in {steps} steps");
        let at = |s: &str| l.pos[g.nodes.iter().position(|n| n.path.stem() == s).unwrap()];
        let dist = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).hypot(a[1] - b[1]);
        assert!(dist(at("C"), at("D")) < dist(at("D"), at("Lonely")));
        assert!(l.pos.iter().all(|p| p[0].is_finite() && p[1].is_finite()));
        let mut again = Layout::new(&g);
        for _ in 0..steps {
            again.step(&g);
        }
        assert_eq!(again.pos, l.pos);
    }

    #[test]
    fn thousands_of_notes_step_quickly() {
        let files: Vec<(String, String)> =
            (0..3000).map(|i| (format!("N{i}.md"), format!("[[N{}]] [[N{}]]", (i * 7 + 1) % 3000, (i + 1) % 3000))).collect();
        let refs: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let g = Graph::build(&index(&refs), &Scope::All { orphans: true });
        let mut l = Layout::new(&g);
        let t = std::time::Instant::now();
        for _ in 0..10 {
            l.step(&g);
        }
        let per_step = t.elapsed() / 10;
        assert!(per_step < std::time::Duration::from_millis(if cfg!(debug_assertions) { 400 } else { 40 }), "{per_step:?} per step");
    }
}
