// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! `quire-cli bench`: performance check on synthetic data (`docs/design/0.9.md` §9 baselines).
//!
//! * `bench [size_mb]`: the readable report.
//! * `bench --suite index,search,sections,semantic,mcp,pdf,mcp-pdfs [--runs N]`:
//!   the `docs/design/0.9.md` §9 measures as JSON lines `{"suite", "metric", "value"}` (ms), each
//!   the median of `N` runs, for the CI `perf` job
//!   (`packaging/perf-check.py`, docs/design/0.10-perf.md).
//! * `bench vault <dir> [notes] [--profile real|words]`: write a synthetic
//!   vault (`notes` notes and `Big.md` of 100 KB) for the desktop, sync and
//!   index runs. `real` (the default): words drawn from a Zipf distribution
//!   over a vocabulary of about 60,000 words, note sizes log-normal around
//!   4 KB (a tail to 1 MB), links mostly to a few popular notes, front matter,
//!   some code and some notes in other scripts. `words`: every note ~4 KB of
//!   18 words, the vault the numbers before 0.14 were measured on.
//! * `bench sync-013 <vault>` (built with `--features bench-hooks`): write
//!   the vault's sync record as Quire 0.13 kept it, so the next pass
//!   migrates it (the perf job's migration row,
//!   `docs/design/0.14-sync-speed.md` §2).

#![expect(clippy::disallowed_methods, reason = "benchmarks build and open their own temporary vaults")]

use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use quire_agent::{AgentStore, DeviceInfo, SystemClock};
use quire_app::index::chunk::chunk_note;
use quire_app::index::semantic::build_lsa_index;
use quire_app::index::{IndexService, SearchFilters};
use quire_app::intel::chat::CancelFlag;
use quire_app::intel::related_notes;
use quire_app::markdown::{blocks, extract, highlight, render};
use quire_app::text::{Buffer, Transaction};
use quire_app::vault::{MemFs, NotePath, Storage, Vault};
use quire_mcp::{Conn, Reply, Server, ServerConfig};
use serde_json::{Value, json};

use super::{CliCommand, load_with};

pub(crate) const COMMANDS: &[CliCommand] = &[CliCommand {
    name: "bench",
    rank: 18,
    usage: "  quire-cli bench     [size_mb]               performance check on synthetic data
  quire-cli bench     --suite NAME[,NAME] [--runs N]   design §9 measures as JSON lines (CI)
  quire-cli bench     vault <dir> [notes] [--profile real|words]   write a synthetic vault (default: 10000 notes, real)",
    run,
}];

/// Every suite `--suite all` runs.
const SUITES: &[&str] = &["index", "search", "sections", "semantic", "mcp", "pdf", "mcp-pdfs"];

fn run(args: &[String]) -> Result<(), String> {
    let flag = |name: &str| super::flag_value(args, name);
    if args.get(1).map(String::as_str) == Some("vault") {
        let dir = args.get(2).ok_or("bench vault <dir> [notes] [--profile real|words]")?;
        let notes = args.get(3).and_then(|n| n.parse().ok()).unwrap_or(10_000);
        let real = match flag("--profile").unwrap_or("real") {
            "real" => true,
            "words" => false,
            other => return Err(format!("bench vault: no profile “{other}” (real or words)")),
        };
        return write_vault(std::path::Path::new(dir), notes, real);
    }
    if args.get(1).map(String::as_str) == Some("sync-013") {
        let vault = args.get(2).ok_or("bench sync-013 <vault>")?;
        return sync_013(std::path::Path::new(vault));
    }
    if let Some(list) = flag("--suite") {
        let runs: usize = flag("--runs").and_then(|n| n.parse().ok()).unwrap_or(5).max(1);
        let names: Vec<&str> = if list == "all" { SUITES.to_vec() } else { list.split(',').collect() };
        for name in names {
            if !SUITES.contains(&name) {
                return Err(format!("no bench suite “{name}” (one of: {}, all)", SUITES.join(", ")));
            }
            suite(name, runs);
        }
        return Ok(());
    }
    bench(args.get(1).and_then(|s| s.parse().ok()).unwrap_or(1.0));
    Ok(())
}

fn synthetic(bytes: usize, seed: u64) -> String {
    let words = [
        "rope", "editor", "tree", "buffer", "undo", "markdown", "note", "link", "search", "index", "quick", "fast", "local", "graph",
        "tag", "plain", "file", "sync",
    ];
    let mut s = String::with_capacity(bytes + 256);
    let mut x = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let mut n = 0;
    while s.len() < bytes {
        n += 1;
        match n % 12 {
            0 => {
                let _ = write!(s, "\n## Section {n}\n\n");
            }
            5 => s.push_str("- [ ] follow up on **this** item with `code` #todo\n"),
            7 => {
                let _ = writeln!(s, "See [[Note {}]] and [[Note {}|alias]].", next() % 500, next() % 500);
            }
            _ => {
                for _ in 0..14 {
                    s.push_str(words[(next() % words.len() as u64) as usize]);
                    s.push(' ');
                }
                s.push_str("*emphasis* end.\n");
            }
        }
    }
    s
}

/// A seeded xorshift generator (the benches must be the same on every run).
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// Uniform in [0, 1).
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }

    /// Standard normal (Box-Muller).
    fn normal(&mut self) -> f64 {
        let u = self.unit().max(1e-12);
        let v = self.unit();
        (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()
    }
}

/// Common English words first (the head of a real vault's distribution), then
/// made-up words from syllables, then words in other scripts; drawn with a
/// Zipf distribution (exponent 1.07), so a vault's distinct words grow with
/// its size as a real one's do.
struct Vocabulary {
    latin: Vec<String>,
    other: Vec<String>,
    /// Cumulative Zipf weights over `latin`.
    cumulative: Vec<f64>,
}

const COMMON: &[&str] = &[
    "the", "of", "and", "to", "a", "in", "is", "it", "that", "for", "on", "was", "with", "as", "be", "this", "at", "by", "not", "or",
    "from", "but", "are", "have", "an", "they", "which", "one", "you", "were", "all", "we", "can", "there", "their", "more", "if", "about",
    "when", "time", "would", "what", "so", "some", "how", "like", "work", "make", "use", "need", "should", "project", "meeting", "idea",
    "data", "plan", "notes", "team", "week", "review", "draft", "question", "design", "research", "book", "read", "write", "build", "test",
    "change", "problem", "people", "system", "model", "paper", "source", "result", "goal", "today", "next", "rope", "editor", "tree",
    "buffer", "undo", "markdown", "note", "link", "search", "index", "quick", "fast", "local", "graph", "tag", "plain", "file", "sync",
];

impl Vocabulary {
    const SIZE: usize = 60_000;

    fn new() -> Self {
        const ONSETS: &[&str] =
            &["b", "br", "c", "ch", "d", "f", "g", "gr", "h", "k", "l", "m", "n", "p", "pl", "r", "s", "st", "t", "tr", "v", "w", "z"];
        const VOWELS: &[&str] = &["a", "e", "i", "o", "u", "ai", "ea", "ou"];
        const CODAS: &[&str] = &["", "n", "r", "s", "t", "l", "nd", "st", "ck"];
        const CYR: &[&str] = &["ка", "ро", "ми", "на", "те", "ли", "до", "за", "пе", "ст", "вы", "го"];
        const KANA: &[&str] = &["か", "き", "の", "し", "た", "に", "ま", "る", "こ", "と", "日", "本", "語", "書"];
        let mut rng = Rng::new(0x5eed_a7e5);
        let mut seen: std::collections::HashSet<String> = COMMON.iter().map(|w| (*w).to_string()).collect();
        let mut latin: Vec<String> = COMMON.iter().map(|w| (*w).to_string()).collect();
        while latin.len() < Self::SIZE {
            let syllables = 1 + rng.below(4);
            let mut w = String::new();
            for _ in 0..syllables {
                w.push_str(ONSETS[rng.below(ONSETS.len())]);
                w.push_str(VOWELS[rng.below(VOWELS.len())]);
                w.push_str(CODAS[rng.below(CODAS.len())]);
            }
            if seen.insert(w.clone()) {
                latin.push(w);
            }
        }
        // Cyrillic and Japanese words for the notes in other scripts.
        let mut other = Vec::new();
        for i in 0..4_000 {
            let set = if i % 2 == 0 { CYR } else { KANA };
            let w: String = (0..2 + rng.below(3)).map(|_| set[rng.below(set.len())]).collect();
            other.push(w);
        }
        let mut cumulative = Vec::with_capacity(latin.len());
        let mut total = 0.0;
        for rank in 1..=latin.len() {
            total += 1.0 / (rank as f64).powf(1.07);
            cumulative.push(total);
        }
        Self { latin, other, cumulative }
    }

    fn word(&self, rng: &mut Rng) -> &str {
        let total = self.cumulative.last().copied().unwrap_or(1.0);
        let x = rng.unit() * total;
        let i = self.cumulative.partition_point(|c| *c < x).min(self.latin.len() - 1);
        &self.latin[i]
    }

    fn other_word(&self, rng: &mut Rng) -> &str {
        // Zipf-like over the other scripts' words too: low indexes more often.
        let i = ((rng.unit().powi(3)) * self.other.len() as f64) as usize;
        &self.other[i.min(self.other.len() - 1)]
    }
}

/// Note `i` of a `notes`-note vault of the `real` profile.
fn realistic(vocab: &Vocabulary, i: usize, notes: usize) -> String {
    let mut rng = Rng::new(0xbe9c_0000 + i as u64);
    // Log-normal size: median 2.25 KB, mean about 4 KB, at most 1 MB.
    let bytes = (2250.0 * (1.1 * rng.normal()).exp()).clamp(120.0, 1_048_576.0) as usize;
    let foreign = rng.below(100) < 7;
    // Links mostly go to a few popular notes (a power law over note numbers).
    let target = |rng: &mut Rng| (rng.unit().powi(3) * notes as f64) as usize;
    let mut s = String::with_capacity(bytes + 512);
    if rng.below(100) < 35 {
        let _ = writeln!(s, "---");
        let _ = writeln!(s, "tags: [area/{}, {}]", rng.below(12), vocab.word(&mut rng));
        let _ = writeln!(s, "status: {}", ["draft", "active", "done", "someday"][rng.below(4)]);
        if rng.below(4) == 0 {
            let _ = writeln!(s, "aliases: [{} {}]", vocab.word(&mut rng), i);
        }
        let _ = writeln!(s, "created: 2025-{:02}-{:02}", 1 + rng.below(12), 1 + rng.below(28));
        let _ = writeln!(s, "---");
    }
    let _ = writeln!(s, "# {} {}\n", vocab.word(&mut rng), vocab.word(&mut rng));
    let mut line = 0;
    while s.len() < bytes {
        line += 1;
        match rng.below(40) {
            0 | 1 => {
                let _ = write!(s, "\n## {} {}\n\n", vocab.word(&mut rng), vocab.word(&mut rng));
            }
            2 => {
                let _ = writeln!(
                    s,
                    "- [{}] {} {} {} 📅 2026-{:02}-{:02}",
                    if rng.below(3) == 0 { "x" } else { " " },
                    vocab.word(&mut rng),
                    vocab.word(&mut rng),
                    vocab.word(&mut rng),
                    1 + rng.below(12),
                    1 + rng.below(28)
                );
            }
            3 if line > 3 => {
                let _ = writeln!(s, "\n```rust\nfn {}(x: u32) -> u32 {{\n    x + {}\n}}\n```\n", vocab.word(&mut rng), rng.below(100));
            }
            4..=6 => {
                let _ = writeln!(s, "See [[Note {}]] and [[Note {}|{}]].", target(&mut rng), target(&mut rng), vocab.word(&mut rng));
            }
            _ => {
                let words = 6 + rng.below(18);
                for k in 0..words {
                    let w = if foreign && rng.below(3) != 0 { vocab.other_word(&mut rng) } else { vocab.word(&mut rng) };
                    if k == 0 {
                        let mut c = w.chars();
                        if let Some(f) = c.next() {
                            s.extend(f.to_uppercase());
                            s.push_str(c.as_str());
                        }
                    } else {
                        s.push_str(w);
                    }
                    s.push(if k + 1 == words { '.' } else { ' ' });
                }
                if rng.below(8) == 0 {
                    let _ = write!(s, " #topic/{}", (rng.unit().powi(2) * 200.0) as usize);
                }
                s.push('\n');
            }
        }
    }
    s
}

fn time<T>(label: &str, f: impl FnOnce() -> T) -> T {
    let t = Instant::now();
    let r = f();
    println!("{label:<44} {:>9.2} ms", t.elapsed().as_secs_f64() * 1000.0);
    r
}

fn bench(size_mb: f64) {
    let bytes = (size_mb * 1024.0 * 1024.0) as usize;
    println!("Synthetic document: {:.1} MB\n", bytes as f64 / 1_048_576.0);
    let doc = synthetic(bytes, 7);
    let mut buf = time("rope: build from string", || Buffer::from(doc.as_str()));
    time("rope: 10,000 random inserts", || {
        let mut x: usize = 12345;
        for _ in 0..10_000 {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let pos = x % buf.len_chars().max(1);
            Transaction::insert(pos, "x").apply(&mut buf).expect("in bounds");
        }
    });
    time("rope: 10,000 line lookups", || {
        let lines = buf.len_lines();
        (0..10_000).map(|i| buf.line_to_char((i * 7919) % lines)).sum::<usize>()
    });
    let hundred_kb = &doc[..doc.len().min(100 * 1024)];
    let hundred_kb = &hundred_kb[..hundred_kb.rfind('\n').unwrap_or(hundred_kb.len())];
    time("highlight: 100 KB (per keystroke budget)", || highlight(hundred_kb).len());
    time("highlight: whole document", || highlight(&doc).len());
    let fences = time("blocks: scan fences/front matter (whole doc)", || blocks::verbatim_blocks(&doc));
    let mid = doc.len() / 2;
    let mid = (mid..doc.len()).find(|&i| doc.is_char_boundary(i)).unwrap_or(0);
    time("highlight: 60-line window mid-document", || blocks::highlight_window(&doc, mid..mid + 6000, &fences).len());
    time("extract: whole document", || extract(&doc).links.len());
    time("render HTML: whole document", || render::to_html(&doc, &|_| None).len());

    let dir = std::env::temp_dir().join(format!("quire-bench-{}", std::process::id()));
    let notes = 2_000;
    time(&format!("vault: write {notes} notes (~4 KB)"), || {
        let v = Vault::open_local(&dir).expect("temp vault");
        for i in 0..notes {
            v.write(&NotePath::new(format!("Note {i}.md")), &synthetic(4096, i as u64)).expect("write");
        }
    });
    // A cold build every time: the startup cache would make it a warm one.
    let (_, svc, ms) = load_with(dir.to_str().unwrap_or("."), false).expect("load");
    println!("{:<44} {:>9.2} ms", format!("index: parse + index {notes} notes"), ms);
    let ix = svc.read();
    time("search: \"rope undo\" (BM25, AND)", || ix.search("rope undo", 20).len());
    time("search: prefix \"edi\"", || ix.search("edi", 20).len());
    time("quick open: \"nt 42\"", || ix.quick_open("nt 42", 20).len());
    let p = NotePath::new("Note 42.md");
    time("backlinks: Note 42", || ix.backlinks(&p).len());
    time("related notes: Note 42", || related_notes(&ix, &p, 6).len());
    let chunks: Vec<_> =
        time("chunk all notes into passages", || ix.paths().iter().flat_map(|p| chunk_note(p, ix.source(p).unwrap_or(""))).collect());
    let n = chunks.len();
    let sem = time(&format!("semantic index: fit LSA on {n} passages"), || build_lsa_index(chunks));
    time("semantic search: top 20 passages", || sem.search("undo buffer editor", 20).len());
    drop(ix);
    drop(svc);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- suites (CI)

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(f64::NAN)
}

/// The `p`th percentile (0–100).
fn percentile(mut v: Vec<f64>, p: usize) -> f64 {
    v.sort_by(f64::total_cmp);
    if v.is_empty() {
        return f64::NAN;
    }
    v[(v.len() * p / 100).min(v.len() - 1)]
}

#[cfg(feature = "bench-hooks")]
fn sync_013(vault: &std::path::Path) -> Result<(), String> {
    let n = quire_app::vault_sync::bench_write_013_state(vault)?;
    println!("Wrote the sync record as Quire 0.13 kept it ({n} bytes); the next pass migrates it.");
    Ok(())
}

#[cfg(not(feature = "bench-hooks"))]
fn sync_013(_vault: &std::path::Path) -> Result<(), String> {
    Err("this quire-cli was built without the bench-hooks feature".into())
}

fn emit(suite: &str, metric: &str, value: f64) {
    println!("{}", json!({"suite": suite, "metric": metric, "value": (value * 1000.0).round() / 1000.0}));
}

/// A temporary folder that goes away with it.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(what: &str) -> Self {
        let d = std::env::temp_dir().join(format!("quire-bench-{what}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        Self(d)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_notes(dir: &std::path::Path, notes: usize) -> Result<(), String> {
    let v = Vault::open_local(dir).map_err(|e| e.to_string())?;
    for i in 0..notes {
        v.write(&NotePath::new(format!("Folder {}/Note {i}.md", i % 50)), &synthetic(4096, i as u64)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// `bench vault`: the desktop, sync and index runs' vault.
fn write_vault(dir: &std::path::Path, notes: usize, real: bool) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    if real {
        let v = Vault::open_local(dir).map_err(|e| e.to_string())?;
        let vocab = Vocabulary::new();
        for i in 0..notes {
            v.write(&NotePath::new(format!("Folder {}/Note {i}.md", i % 50)), &realistic(&vocab, i, notes)).map_err(|e| e.to_string())?;
        }
    } else {
        write_notes(dir, notes)?;
    }
    let big = synthetic(100 * 1024, 99);
    std::fs::write(dir.join("Big.md"), big).map_err(|e| e.to_string())?;
    println!("Wrote {notes} notes and Big.md (100 KB) to {}", dir.display());
    Ok(())
}

fn suite(name: &str, runs: usize) {
    match name {
        "index" => index_suite(runs),
        "search" | "sections" | "semantic" => search_suite(name, runs),
        "mcp" => mcp_suite(runs),
        "pdf" => pdf_suite(runs),
        _ => mcp_pdfs_suite(runs),
    }
}

/// `docs/design/0.9.md` §9: parse and index 2,000 notes (≤ 420 ms).
fn index_suite(runs: usize) {
    let dir = TempDir::new("index");
    if let Err(e) = write_notes(&dir.0, 2_000) {
        eprintln!("bench: {e}");
        return;
    }
    let mut v = Vec::new();
    for _ in 0..runs {
        // Cold every run, as the budget is for a build (not the startup cache).
        if let Ok((_, svc, t)) = load_with(dir.0.to_str().unwrap_or("."), false) {
            v.push(t);
            drop(svc);
        }
    }
    emit("index", "build_2000_ms", median(v));
}

const QUERIES: &[&str] = &["rope undo", "editor buffer", "graph link", "plain file sync", "quick search", "markdown tag"];

/// The 2,000-note vault indexed in memory, semantic index included.
fn two_thousand() -> IndexService {
    let notes: Vec<(String, String)> = (0..2_000).map(|i| (format!("Folder {}/Note {i}.md", i % 20), synthetic(4096, i))).collect();
    let files: Vec<(&str, &str)> = notes.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
    let svc = IndexService::spawn();
    svc.load(Vault::in_memory(&files));
    svc.flush_semantic();
    svc
}

/// `docs/design/0.9.md` §9: note search ≤ 10 ms, section search ≤ 15 ms (2,000 notes); the
/// semantic scan (part of section search) on its own.
fn search_suite(name: &str, runs: usize) {
    let svc = two_thousand();
    let f = SearchFilters::default();
    // Once each, so caches are warm.
    for q in QUERIES {
        let _ = svc.search_sections(q, &f, 10);
    }
    let mut v = Vec::new();
    for _ in 0..runs {
        for q in QUERIES {
            let t = Instant::now();
            match name {
                "search" => {
                    let _ = svc.read().search(q, 20);
                }
                "sections" => {
                    let _ = svc.search_sections(q, &f, 10);
                }
                _ => {
                    if let Some(sem) = svc.semantic() {
                        let _ = sem.search(q, 80);
                    }
                }
            }
            v.push(ms(t.elapsed()));
        }
    }
    match name {
        "search" => emit("search", "bm25_p50_ms", median(v)),
        "sections" => {
            emit("sections", "p50_ms", median(v.clone()));
            emit("sections", "p95_ms", percentile(v, 95));
        }
        _ => {
            let n = svc.semantic().map_or(0, |s| s.len());
            emit("semantic", "scan_p50_ms", median(v));
            emit("semantic", "passages", n as f64);
        }
    }
}

fn mcp_call(srv: &Server, conn: &Conn, tool: &str, args: &Value) -> Value {
    let msg = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args,
        "_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}}});
    match srv.handle(&msg, conn, &CancelFlag::new()) {
        Reply::Response(v) => v["result"].clone(),
        _ => Value::Null,
    }
}

/// The listing tools the `mcp` suite times and counts (`docs/design/0.14-agent-tools.md` G4, G5),
/// with arguments that make them work on its vault.
fn listing_calls() -> Vec<(&'static str, Value)> {
    vec![
        ("list", json!({})),
        ("tags", json!({})),
        ("properties", json!({})),
        ("tasks", json!({})),
        ("links", json!({"path": "Folder 3/Note 3.md"})),
        ("vault_info", json!({})),
        ("query_view", json!({"spec": "group: status"})),
    ]
}

/// A storage that counts the calls the listing budget counts: `exists`, `modified`, `read`,
/// `read_bytes` and `absolute`.
struct Counting {
    inner: Arc<dyn Storage>,
    calls: AtomicUsize,
}

impl Counting {
    fn count(&self) {
        self.calls.fetch_add(1, Ordering::Relaxed);
    }
}

impl Storage for Counting {
    fn list(&self) -> quire_app::vault::Result<Vec<NotePath>> {
        self.inner.list()
    }
    fn read_bytes(&self, path: &NotePath) -> quire_app::vault::Result<Vec<u8>> {
        self.count();
        self.inner.read_bytes(path)
    }
    fn read(&self, path: &NotePath) -> quire_app::vault::Result<String> {
        self.count();
        self.inner.read(path)
    }
    fn write_bytes_atomic(&self, path: &NotePath, bytes: &[u8]) -> quire_app::vault::Result<()> {
        self.inner.write_bytes_atomic(path, bytes)
    }
    fn rename(&self, from: &NotePath, to: &NotePath) -> quire_app::vault::Result<()> {
        self.inner.rename(from, to)
    }
    fn trash(&self, path: &NotePath) -> quire_app::vault::Result<()> {
        self.inner.trash(path)
    }
    fn exists(&self, path: &NotePath) -> bool {
        self.count();
        self.inner.exists(path)
    }
    fn modified(&self, path: &NotePath) -> quire_app::vault::Result<std::time::SystemTime> {
        self.count();
        self.inner.modified(path)
    }
    fn absolute(&self, path: &NotePath) -> Option<std::path::PathBuf> {
        self.count();
        self.inner.absolute(path)
    }
    fn list_under(&self, folder: &str) -> quire_app::vault::Result<Vec<NotePath>> {
        self.inner.list_under(folder)
    }
    fn remove(&self, path: &NotePath) -> quire_app::vault::Result<()> {
        self.inner.remove(path)
    }
    fn append_line(&self, path: &NotePath, line: &str) -> quire_app::vault::Result<()> {
        self.inner.append_line(path, line)
    }
    fn write_bytes_if(&self, path: &NotePath, still: &dyn Fn(Option<&[u8]>) -> bool, bytes: &[u8]) -> quire_app::vault::Result<bool> {
        self.inner.write_bytes_if(path, still, bytes)
    }
    fn take_listing_notice(&self) -> Option<String> {
        self.inner.take_listing_notice()
    }
    fn set_locked_folders(&self, folders: &[String]) {
        self.inner.set_locked_folders(folders);
    }
    fn trash_if(&self, path: &NotePath, still: &dyn Fn(Option<&[u8]>) -> bool) -> quire_app::vault::Result<bool> {
        self.inner.trash_if(path, still)
    }
}

/// The words of the `mcp` suite's notes and queries.
const WORDS: [&str; 12] = ["rope", "undo", "tree", "editor", "buffer", "cursor", "merge", "sync", "note", "index", "query", "vault"];

/// p95 of MCP `search` (two-word queries), `ask` (10-word questions) and a worst-case prefix
/// search: `1`, the most common first character of the notes' terms (their numbers), with
/// thousands of completions.
fn search_and_ask(srv: &Server, conn: &Conn, runs: usize) -> (f64, f64, f64) {
    let (mut search, mut ask, mut prefix) = (Vec::new(), Vec::new(), Vec::new());
    for i in 0..(50 * runs) {
        let w = |k: usize| WORDS[(i + k * 5) % WORDS.len()];
        let t = Instant::now();
        let _ = mcp_call(srv, conn, "search", &json!({"query": format!("{} {}", w(0), WORDS[(i + 3) % WORDS.len()]), "max_tokens": 2000}));
        search.push(ms(t.elapsed()));
        if i % 5 == 0 {
            let question: Vec<&str> = (0..10).map(w).collect();
            let t = Instant::now();
            let _ = mcp_call(srv, conn, "ask", &json!({"question": question.join(" ")}));
            ask.push(ms(t.elapsed()));
            let t = Instant::now();
            let _ = mcp_call(srv, conn, "search", &json!({"query": "1", "max_tokens": 2000}));
            prefix.push(ms(t.elapsed()));
        }
    }
    (percentile(search, 95), percentile(ask, 95), percentile(prefix, 95))
}

/// `docs/design/0.14-agent-index.md` G5–G7: the same notes with 10% of them denied to agents (5
/// of the 50 folders), so `search` and `ask` rank through a restricted view; the view's build
/// time and its memory.
fn mcp_restricted(files: &[(&str, &str)], runs: usize) {
    let state = TempDir::new("mcp-state");
    let mut policy = String::from("format = 1\ndefault = \"read\"\n");
    for f in 0..5 {
        let _ = write!(policy, "[[zone]]\npath = \"Folder {f}/\"\nrole = \"private\"\nmode = \"deny\"\n");
    }
    let mut all = files.to_vec();
    all.push((".quire/shared/agent-policy.toml", policy.as_str()));
    let device = DeviceInfo { id: "bench".into(), name: "bench".into() };
    let vault = Vault::new(Arc::new(MemFs::with_files(all.iter().copied())));
    let store = AgentStore::open(&vault, device.clone(), Arc::new(SystemClock));
    store.set_state_dir(Some(state.0.clone()));
    if let Err(e) = store.approve_policy(store.policy_state().file_hash().as_ref()) {
        eprintln!("bench mcp: the policy was not approved: {e}");
        return;
    }
    let srv = Server::with_config(
        vault,
        None,
        ServerConfig { device: Some(device), state_dir: Some(state.0.clone()), ..ServerConfig::default() },
    );
    srv.index().flush();
    let conn = Conn::stdio(srv.new_conn());
    let (search, ask, prefix) = search_and_ask(&srv, &conn, runs);
    emit("mcp", "search_restricted_p95_ms", search);
    emit("mcp", "ask_restricted_p95_ms", ask);
    emit("mcp", "search_prefix_restricted_p95_ms", prefix);
    // A view of the same notes under a new key: built on this thread, as a new rule's first call is.
    let denied = |p: &NotePath, _: &[String]| (0..5).any(|f| p.as_str().starts_with(&format!("Folder {f}/")));
    let mut build = Vec::new();
    let mut heap = 0;
    for k in 0..runs {
        let t = Instant::now();
        let sc = srv.index().scoped(
            [u8::try_from(k % 200).unwrap_or(0).wrapping_add(17); 32],
            quire_app::index::visible(move |p: &NotePath, t: &[String]| !denied(p, t)),
        );
        build.push(ms(t.elapsed()));
        heap = sc.view().heap_bytes();
    }
    emit("mcp", "view_build_p50_ms", median(build));
    emit("mcp", "view_heap_bytes", heap as f64);
}

/// `docs/design/0.9.md` §9: MCP read tools on 10,000 notes: `view` ≤ 10 ms, `search` p95 ≤ 50 ms
/// (as `crates/quire-mcp/tests/bench.rs`). `docs/design/0.14-agent-tools.md` G4 and G5: the
/// listing tools' p50, and their storage calls on one call (an exact count: 50 folders, two lock
/// files each, and a few for the call).
fn mcp_suite(runs: usize) {
    // `QUIRE_BENCH_MCP_NOTES` (default 10,000; the budgets are for 10,000) for a report at 50,000.
    let n: usize = std::env::var("QUIRE_BENCH_MCP_NOTES").ok().and_then(|v| v.parse().ok()).unwrap_or(10_000).max(100);
    let notes: Vec<(String, String)> = (0..n)
        .map(|i| {
            let mut t = format!("---\ntags: [t{}, shared]\nstatus: s{}\n---\n# Note {i}\n\n## Part one\n", i % 7, i % 3);
            for j in 0..30 {
                let _ = write!(t, "{} {} {} {i} ", WORDS[(i + j) % WORDS.len()], WORDS[(i * 7 + j) % WORDS.len()], WORDS[j % WORDS.len()]);
            }
            let _ = write!(t, "\n\n## Part two\nMore text about ropes and undo, see [[Note {}]].\n\n- [ ] task {i}\n", (i + 1) % n);
            (format!("Folder {}/Note {i}.md", i % 50), t)
        })
        .collect();
    let files: Vec<(&str, &str)> = notes.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
    let storage = Arc::new(Counting { inner: Arc::new(MemFs::with_files(files.iter().copied())), calls: AtomicUsize::new(0) });
    let srv = Server::with_config(
        Vault::new(Arc::<Counting>::clone(&storage)),
        None,
        ServerConfig { device: Some(DeviceInfo { id: "bench".into(), name: "bench".into() }), ..ServerConfig::default() },
    );
    srv.index().flush();
    let conn = Conn::stdio(srv.new_conn());
    let mut view = Vec::new();
    for i in 0..(50 * runs) {
        let t = Instant::now();
        let _ = mcp_call(
            &srv,
            &conn,
            "view",
            &json!({"path": format!("Folder {}/Note {}.md", (i * 197 % n) % 50, i * 197 % n), "max_tokens": 4000}),
        );
        view.push(ms(t.elapsed()));
    }
    emit("mcp", "view_p50_ms", median(view));
    let (search, ask, prefix) = search_and_ask(&srv, &conn, runs);
    emit("mcp", "search_p95_ms", search);
    emit("mcp", "ask_p95_ms", ask);
    emit("mcp", "search_prefix_p95_ms", prefix);
    // Keyword only, as a restricted view searches in 0.14.0: what the view itself costs is the
    // restricted figures against these.
    srv.index().set_meaning(false);
    let (search, ask, _) = search_and_ask(&srv, &conn, runs);
    srv.index().set_meaning(true);
    emit("mcp", "search_keyword_p95_ms", search);
    emit("mcp", "ask_keyword_p95_ms", ask);
    mcp_restricted(&files, runs);
    for (tool, args) in listing_calls() {
        // The first call warms what a call may cache; the counted one is the steady state.
        let _ = mcp_call(&srv, &conn, tool, &args);
        storage.calls.store(0, Ordering::Relaxed);
        let _ = mcp_call(&srv, &conn, tool, &args);
        emit("mcp", &format!("{tool}_storage_calls"), storage.calls.load(Ordering::Relaxed) as f64);
        let mut times = Vec::new();
        for _ in 0..runs {
            let t = Instant::now();
            let _ = mcp_call(&srv, &conn, tool, &args);
            times.push(ms(t.elapsed()));
        }
        emit("mcp", &format!("{tool}_p50_ms"), median(times));
    }
}

/// A PDF of `pages` pages of Helvetica text (as `make_fixtures.py` writes them).
pub(crate) fn synthetic_pdf(pages: usize, lines_per_page: usize, seed: u64) -> Vec<u8> {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        String::new(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
    ];
    let mut kids = Vec::new();
    for p in 0..pages {
        let text = synthetic(lines_per_page * 90, seed.wrapping_add(p as u64));
        let mut content = String::from("BT /F1 10 Tf 12 TL 50 760 Td\n");
        for line in text.lines().filter(|l| !l.trim().is_empty()).take(lines_per_page) {
            let line: String = line.chars().filter(|c| c.is_ascii() && !matches!(c, '(' | ')' | '\\')).take(95).collect();
            let _ = writeln!(content, "({line}) Tj T*");
        }
        content.push_str("ET");
        let page_obj = objects.len() + 1;
        kids.push(format!("{page_obj} 0 R"));
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            page_obj + 1
        ));
        objects.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
    }
    objects[1] = format!("<< /Type /Pages /Kids [{}] /Count {pages} >>", kids.join(" "));
    let mut out = String::from("%PDF-1.7\n");
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        let _ = write!(out, "{} 0 obj\n{body}\nendobj\n", i + 1);
    }
    let xref = out.len();
    let _ = write!(out, "xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for o in offsets {
        let _ = writeln!(out, "{o:010} 00000 n ");
    }
    let _ = write!(out, "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1);
    out.into_bytes()
}

/// `docs/design/0.9.md` §9: PDF text extraction ≤ 50 ms a page: a 40-page synthetic PDF, and
/// any PDFs named in `QUIRE_BENCH_PDFS` (a folder; CI points it at the
/// quire-pdf fixtures).
fn pdf_suite(runs: usize) {
    let mut docs = vec![synthetic_pdf(40, 55, 3)];
    if let Some(dir) = std::env::var_os("QUIRE_BENCH_PDFS") {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("pdf"))
                && let Ok(b) = std::fs::read(e.path())
            {
                docs.push(b);
            }
        }
    }
    let mut per_page = Vec::new();
    for _ in 0..runs {
        for bytes in &docs {
            let t = Instant::now();
            let Ok(doc) = quire_pdf::PdfDoc::open(bytes.clone()) else { continue };
            let n = doc.page_count().max(1);
            for i in 0..doc.page_count() {
                let _ = doc.page_text(i).map(|p| p.text());
            }
            per_page.push(ms(t.elapsed()) / n as f64);
        }
    }
    emit("pdf", "text_per_page_p50_ms", median(per_page.clone()));
    emit("pdf", "text_per_page_max_ms", per_page.iter().copied().fold(0.0, f64::max));
}

/// 0.10: `quire-cli mcp`/`serve` with 200 PDFs answers at once; PDFs are
/// read in the background.
fn mcp_pdfs_suite(runs: usize) {
    let (mut first, mut all) = (Vec::new(), Vec::new());
    for r in 0..runs {
        let dir = TempDir::new("pdfs");
        let v = match Vault::open_local(&dir.0) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("bench: {e}");
                return;
            }
        };
        let _ = v.write(&NotePath::new("Note.md"), "# Note\n\nRopes.\n");
        for i in 0..200 {
            let _ =
                v.storage().write_bytes_atomic(&NotePath::new(format!("papers/p{i:03}.pdf")), &synthetic_pdf(2, 30, (r * 1000 + i) as u64));
        }
        let t = Instant::now();
        let srv = Server::with_config(
            v,
            None,
            ServerConfig { device: Some(DeviceInfo { id: "bench".into(), name: "bench".into() }), ..ServerConfig::default() },
        );
        let conn = Conn::stdio(srv.new_conn());
        let _ = mcp_call(&srv, &conn, "search", &json!({"query": "rope", "kind": "all"}));
        first.push(ms(t.elapsed()));
        let _ = srv.wait_for_pdfs(Duration::from_mins(5));
        all.push(ms(t.elapsed()));
    }
    emit("mcp-pdfs", "first_answer_200_pdfs_ms", median(first));
    emit("mcp-pdfs", "all_read_200_pdfs_ms", median(all));
}
