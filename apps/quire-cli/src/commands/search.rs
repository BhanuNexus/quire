// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reading the vault: index stats, search, ask, quick open, backlinks,
//! related notes and link suggestions.

use std::time::Instant;

use quire_app::intel::{extractive_answer, related_notes, retrieve, suggest_links, unlinked_mentions};

use super::{CliCommand, find_note, load};

pub(crate) const COMMANDS: &[CliCommand] = &[
    CliCommand {
        name: "index",
        rank: 1,
        usage: "  quire-cli index     <vault> [--timings [--json]]   index a vault and print stats (--timings: each load phase, the cache's use and writes)",
        run: index,
    },
    CliCommand {
        name: "search",
        rank: 2,
        usage: "  quire-cli search    <vault> <query…>        keyword + meaning search (BM25, #tag, \"phrase\", -exclude; ≈ = by meaning)",
        run: search,
    },
    CliCommand {
        name: "ask",
        rank: 3,
        usage: "  quire-cli ask       <vault> <question…>     answer from your notes with citations (offline)",
        run: ask,
    },
    CliCommand { name: "open", rank: 5, usage: "  quire-cli open      <vault> <query>         fuzzy quick-open", run: open_note },
    CliCommand {
        name: "backlinks",
        rank: 6,
        usage: "  quire-cli backlinks <vault> <note>          links and unlinked mentions pointing at a note",
        run: backlinks,
    },
    CliCommand { name: "related", rank: 7, usage: "  quire-cli related   <vault> <note>          notes related by content", run: related },
    CliCommand {
        name: "suggest",
        rank: 8,
        usage: "  quire-cli suggest   <vault> <note>          unlinked note names inside a note",
        run: suggest,
    },
];

fn index(args: &[String]) -> Result<(), String> {
    let arg = |i: usize| super::arg(args, i);
    let (_, svc, ms) = load(arg(1)?)?;
    let ix = svc.read();
    let links: usize = ix.records().map(|r| r.links.iter().filter(|l| l.is_internal()).count()).sum();
    println!("notes      {}", ix.len());
    println!("words      {}", ix.total_words());
    println!("links      {links}");
    println!("tags       {}", ix.tags().len());
    println!("tasks      {} open", ix.tasks(false).len());
    println!("unresolved {}", ix.graph().unresolved().len());
    println!("orphans    {}", ix.orphans().len());
    println!("indexed in {ms:.1} ms");
    drop(ix);
    if super::has_flag(args, "--timings") {
        timings(&svc, ms, super::has_flag(args, "--json"));
    }
    Ok(())
}

/// `index --timings`: what the load did, phase by phase, and the cache
/// write a one-shot command makes (the CI `perf` job reads `--json`).
fn timings(svc: &quire_app::index::IndexService, ms: f64, json: bool) {
    let r = svc.load_report();
    // Peak memory of the load, before the cache is written.
    let peak = peak_mb();
    let t = Instant::now();
    let write_ms = if r.writes {
        svc.flush_cache();
        t.elapsed().as_secs_f64() * 1000.0
    } else {
        0.0
    };
    let (flushes, written) = svc.cache_writes();
    let mode = if !r.cached {
        "off (--no-cache)"
    } else if r.cache_found {
        "used"
    } else {
        "missing"
    };
    if json {
        println!(
            "{}",
            serde_json::json!({
                "cache": mode, "notes": r.notes, "from_cache": r.from_cache, "parsed": r.parsed, "hashed": r.hashed,
                "files_opened": r.files_opened(), "scan_ms": r.scan_ms, "install_ms": r.install_ms, "texts_ms": r.texts_ms,
                "parse_ms": r.parse_ms, "graph_ms": r.graph_ms, "keyword_ms": r.keyword_ms, "total_ms": r.total_ms, "load_ms": ms,
                "peak_mb": peak, "writes": r.writes, "write_ms": write_ms, "flushes": flushes, "bytes_written": written,
            })
        );
        return;
    }
    println!();
    println!("cache      {mode}: {} notes from the cache, {} read and parsed", r.from_cache, r.parsed);
    println!("files      {} opened ({} hashed by the scan, {} parsed)", r.files_opened(), r.hashed, r.parsed);
    println!("scan       {:>8.1} ms", r.scan_ms);
    println!("install    {:>8.1} ms", r.install_ms);
    println!("texts      {:>8.1} ms", r.texts_ms);
    println!("parse      {:>8.1} ms", r.parse_ms);
    println!("graph      {:>8.1} ms", r.graph_ms);
    println!("keyword    {:>8.1} ms  (keyword search complete)", r.keyword_ms);
    println!("total      {:>8.1} ms", r.total_ms);
    if let Some(p) = peak {
        println!("peak       {p:>8.1} MB");
    }
    if r.writes {
        println!("written    {write_ms:>8.1} ms: {flushes} flush, {:.1} MB (if this process got the writer lock)", written as f64 / 1e6);
    } else if r.cached {
        println!("written    no: the cache is up to date enough for a one-shot command");
    } else {
        println!("written    no (--no-cache)");
    }
}

/// The process's peak memory so far, MB (Linux: `VmHWM`).
fn peak_mb() -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let kb: f64 = status.lines().find_map(|l| l.strip_prefix("VmHWM:"))?.trim().trim_end_matches("kB").trim().parse().ok()?;
    Some(kb / 1000.0 * 1.024)
}

fn search(args: &[String]) -> Result<(), String> {
    let arg = |i: usize| super::arg(args, i);
    arg(2)?; // the query, before the vault is opened
    let (vault, svc, _) = load(arg(1)?)?;
    // PDF pages too ("paper.pdf p. 3"), from the cache Quire keeps.
    if quire_app::pdf_state::index_pdfs(&vault, &svc) > 0 {
        svc.flush();
    }
    svc.flush_semantic();
    let q = args[2..].join(" ");
    let t = Instant::now();
    let hits = svc.hybrid_search(&q, 20);
    let filters = quire_app::index::SearchFilters { kind: quire_app::index::SearchKind::Attachments, ..Default::default() };
    let pages = svc.search_sections(&q, &filters, 10);
    let us = t.elapsed().as_micros();
    for h in &hits {
        let mark = if h.by_meaning { "≈" } else { " " };
        let head = h.heading.as_deref().map(|x| format!(" › {x}")).unwrap_or_default();
        println!("{mark} {:.4}  {}{head}\n        {}", h.score, h.path, h.snippet);
    }
    for h in &pages {
        let mark = if h.by_meaning { "≈" } else { " " };
        println!("{mark} {:.4}  {}\n        {}", h.score, h.place(), h.snippet);
    }
    println!("{} results in {us} µs", hits.len() + pages.len());
    Ok(())
}

fn ask(args: &[String]) -> Result<(), String> {
    let arg = |i: usize| super::arg(args, i);
    arg(2)?; // the question, before the vault is opened
    let (_, svc, _) = load(arg(1)?)?;
    svc.flush_semantic();
    let q = args[2..].join(" ");
    let sem = svc.semantic();
    let ix = svc.read();
    let sources = retrieve(&ix, sem.as_deref(), &q, 6);
    println!("{}\n", extractive_answer(&q, &sources, sem.as_deref()));
    for s in &sources {
        println!("  {}. {}  ({:.2})", s.n, s.citation(), s.score);
    }
    Ok(())
}

fn open_note(args: &[String]) -> Result<(), String> {
    let arg = |i: usize| super::arg(args, i);
    let (_, svc, _) = load(arg(1)?)?;
    let hits = svc.read().quick_open(arg(2)?, 10);
    for h in hits {
        println!("{:>5}  {}", h.score, h.path);
    }
    Ok(())
}

fn backlinks(args: &[String]) -> Result<(), String> {
    let arg = |i: usize| super::arg(args, i);
    let (_, svc, _) = load(arg(1)?)?;
    let ix = svc.read();
    let p = find_note(&ix, arg(2)?)?;
    println!("Backlinks to {p}:");
    for b in ix.backlinks(&p) {
        println!("  {}  — {}", b.from, b.context);
    }
    println!("Unlinked mentions:");
    for m in unlinked_mentions(&ix, &p) {
        println!("  {}  — {}", m.from, m.context);
    }
    Ok(())
}

fn related(args: &[String]) -> Result<(), String> {
    let arg = |i: usize| super::arg(args, i);
    let (_, svc, _) = load(arg(1)?)?;
    let ix = svc.read();
    let p = find_note(&ix, arg(2)?)?;
    for r in related_notes(&ix, &p, 10) {
        println!("{:>5.3}  {}{}  ({})", r.score, r.path, if r.linked { " [linked]" } else { "" }, r.because.join(", "));
    }
    Ok(())
}

fn suggest(args: &[String]) -> Result<(), String> {
    let arg = |i: usize| super::arg(args, i);
    let (_, svc, _) = load(arg(1)?)?;
    let ix = svc.read();
    let p = find_note(&ix, arg(2)?)?;
    let src = ix.source(&p).unwrap_or_default().to_string();
    for s in suggest_links(&src, &ix, Some(&p)) {
        println!("“{}” → [[{}]]", s.text, s.target.stem());
    }
    Ok(())
}
