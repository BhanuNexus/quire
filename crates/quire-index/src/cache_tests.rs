// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, SystemTime};

use quire_base::cache::{self, Kind};
use quire_vault::changes::Manifest;

use super::*;
use crate::store::{self as st, Store, WRITES_LEFT_BEFORE_THE_CRASH};

const TEXT_THAT_MUST_NOT_STAY: &str = "zqxwvmarker";

fn np(s: &str) -> NotePath {
    NotePath::new(s)
}

fn older_than_the_manifests_racy_window() -> SystemTime {
    SystemTime::now() - Duration::from_hours(1)
}

fn put(dir: &Path, p: &str, text: &str) {
    let f = dir.join(p);
    std::fs::create_dir_all(f.parent().expect("has a folder")).expect("folder");
    std::fs::write(&f, text).expect("write");
    std::fs::File::options().write(true).open(&f).and_then(|h| h.set_modified(older_than_the_manifests_racy_window())).expect("time");
}

fn note(i: usize, variant: usize) -> String {
    let mut s = String::new();
    if i.is_multiple_of(3) {
        let _ = writeln!(s, "---\naliases: [Alias {i}]\nstatus: draft\ntags: [proj/{}]\n---", i % 4);
    }
    let _ = writeln!(
        s,
        "# Note {i}\n\nrope tree editor word{variant} and [[N{}]] and [[Alias {}]] #topic/{}",
        (i + 1) % 12,
        (i + 3) % 12,
        i % 2
    );
    let _ = writeln!(s, "- [ ] task {i} 📅 2026-12-0{}\n- [x] done {variant}", 1 + i % 9);
    let _ = writeln!(s, "\n## Part\n\nsee [[Missing {}]] and [[N{}#Part]]", i % 5, (i + 7) % 12);
    s
}

fn vault_of(dir: &Path, n: usize) -> Vault {
    for i in 0..n {
        put(dir, &format!("F{}/N{i}.md", i % 3), &note(i, 0));
    }
    Vault::open_local(dir).expect("vault")
}

fn everything_a_person_can_see(ix: &Index) -> String {
    let mut out = String::new();
    for q in ["rope", "ro", "word1", "editor task", "#topic", "#proj/1", "\"rope tree\"", "missing -draft", "alias"] {
        for h in ix.search(q, 100) {
            let _ = writeln!(out, "{q}: {} {} {}", h.path, h.score.to_bits(), h.snippet);
        }
    }
    for p in ix.paths() {
        let r = ix.get(&p).expect("indexed");
        let mut terms: Vec<(&str, u32)> = r.terms.iter().map(|(t, n)| (ix.term(*t), *n)).collect();
        terms.sort_unstable();
        let doc = ix.doc_id(&p).expect("a document");
        let mut bm25: Vec<(&str, u32)> =
            ix.fulltext().doc_terms(doc).iter().map(|t| (ix.term(*t), ix.fulltext().weight(*t, doc).expect("weight").to_bits())).collect();
        bm25.sort_unstable();
        let back: Vec<String> = ix.backlinks(&p).iter().map(|b| format!("{} {:?} {}", b.from, b.link.range, b.context)).collect();
        let _ = writeln!(
            out,
            "{p}: {} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?}",
            r.title,
            r.aliases,
            r.headings,
            r.links,
            r.tags,
            r.tasks,
            r.stats,
            r.properties,
            ix.plain(&p),
            terms,
            bm25,
            ix.fulltext().doc_len(doc),
            ix.source(&p),
            ix.modified(&p),
            back
        );
    }
    let _ = writeln!(out, "{:?}\n{:?}\n{:?}", ix.tasks(true), ix.tags(), ix.graph().unresolved());
    let _ = writeln!(out, "total {}", ix.fulltext().total_len().to_bits());
    out
}

fn cold(v: &Vault) -> String {
    let svc = IndexService::spawn();
    svc.load(v.clone());
    svc.flush();
    everything_a_person_can_see(&svc.read())
}

fn service(v: &Vault) -> IndexService {
    let svc = IndexService::spawn();
    svc.load_cached(v.clone(), Manifest::open(v));
    svc.flush();
    svc
}

fn cache_dir(v: &Vault) -> std::path::PathBuf {
    v.storage().absolute(&np(st::DIR)).expect("on disk")
}

fn cache_bytes(v: &Vault) -> Vec<u8> {
    let root = v.storage().absolute(&np(".quire/cache")).expect("on disk");
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let path = e.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            out.extend(std::fs::read(&path).unwrap_or_default());
            if let Some(seg) =
                cache::read(&path, Kind::RECORDS_SEGMENT, st::FORMAT, st::DERIVE_VERSION).and_then(|b| st::decode_segment(&b))
            {
                for (s, _) in seg.notes {
                    out.extend(format!("{:?}", s.rec).bytes());
                }
                out.extend(seg.texts.inflate().unwrap_or_default());
                out.extend(seg.table.names().join(" ").bytes());
            }
        }
    }
    out
}

fn holds(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

fn segments(v: &Vault) -> (Vec<u64>, Vec<u64>) {
    let dir = cache_dir(v);
    let mut on_disk: Vec<u64> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            u64::from_str_radix(n.strip_prefix("r-")?.strip_suffix(".seg")?, 16).ok()
        })
        .collect();
    on_disk.sort_unstable();
    let mut used: Vec<u64> = cache::read(&dir.join("records.idx"), Kind::RECORDS_INDEX, st::FORMAT, st::DERIVE_VERSION)
        .and_then(|b| st::decode_index(&b))
        .map_or_default(|rows| rows.values().map(|r| r.segment).collect());
    used.sort_unstable();
    used.dedup();
    (on_disk, used)
}

#[test]
fn a_warm_start_reads_no_note_and_answers_as_a_cold_one() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 40);
    {
        let svc = service(&v);
        assert_eq!(svc.notes_read(), 40, "a cold start reads every note");
        assert_eq!(everything_a_person_can_see(&svc.read()), cold(&v));
    }
    let svc = service(&v);
    assert_eq!(svc.notes_read(), 0, "a warm start opens no note");
    assert_eq!(everything_a_person_can_see(&svc.read()), cold(&v));
    let (on_disk, used) = segments(&v);
    assert_eq!(on_disk, used, "no segment left unreferenced");
}

#[test]
fn a_warm_start_after_edits_while_closed_equals_a_cold_one() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 24);
    drop(service(&v));
    let mut seed = 0x5eed_cafe_u64;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        usize::try_from(seed % n as u64).expect("small")
    };
    for round in 1..8 {
        let mut same_size_and_time = 0;
        for _ in 0..6 {
            let i = next(30);
            let p = format!("F{}/N{i}.md", i % 3);
            match next(4) {
                0 => {
                    let _ = std::fs::remove_file(dir.path().join(&p));
                }
                1 if dir.path().join(&p).exists() => {
                    let f = dir.path().join(&p);
                    let old = std::fs::read_to_string(&f).expect("read");
                    let time = std::fs::metadata(&f).and_then(|m| m.modified()).expect("time");
                    std::fs::write(&f, old.replacen("rope", "ROPE", 1)).expect("write");
                    std::fs::File::options().write(true).open(&f).and_then(|h| h.set_modified(time)).expect("time");
                    same_size_and_time += 1;
                }
                _ => put(dir.path(), &p, &note(i, round * 10 + next(5))),
            }
        }
        let svc = IndexService::spawn();
        let m = Manifest::open(&v);
        svc.load_cached(v.clone(), m.clone());
        svc.flush();
        m.verify().expect("verify");
        svc.flush();
        assert_eq!(
            everything_a_person_can_see(&svc.read()),
            cold(&v),
            "round {round} ({same_size_and_time} edits only a verify pass sees)"
        );
        svc.flush_cache();
        let (on_disk, used) = segments(&v);
        assert_eq!(on_disk, used, "round {round}: no segment left unreferenced");
    }
}

#[test]
fn between_the_phases_answers_are_complete_and_texts_come_on_demand() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), st::SEGMENT_NOTES + 40);
    drop(service(&v));
    let want = {
        let svc = IndexService::spawn();
        svc.load(v.clone());
        svc.flush();
        let ix = svc.read();
        let hits: Vec<String> = ["rope", "ro", "editor task", "#topic", "\"rope tree\"", "missing -draft"]
            .iter()
            .flat_map(|q| {
                ix.search(q, 1000)
                    .into_iter()
                    .map(move |h| format!("{q}: {} {} {} {:?}", h.path, h.score.to_bits(), h.snippet, h.highlights))
            })
            .collect();
        let texts: Vec<(NotePath, String, u32)> = ix
            .paths()
            .into_iter()
            .map(|p| {
                let s = ix.source(&p).expect("text").to_string();
                let line = ix.line_of(&p, s.len() / 2);
                (p, s, line)
            })
            .collect();
        (hits, texts, ix.tasks(true), ix.tags())
    };
    let index = RwLock::new(Index::new());
    let shared = Shared::default();
    let (_c, parse, texts) = load_cached(&v, Manifest::open(&v), crate::relations::LinkConfig::default(), &index, &shared).expect("listed");
    assert!(parse.is_empty(), "every note comes from the cache");
    assert_eq!(texts.len(), 2, "two segments, their texts not decoded yet");
    {
        let ix = index.read().expect("lock");
        let hits: Vec<String> = ["rope", "ro", "editor task", "#topic", "\"rope tree\"", "missing -draft"]
            .iter()
            .flat_map(|q| {
                ix.search(q, 1000)
                    .into_iter()
                    .map(move |h| format!("{q}: {} {} {} {:?}", h.path, h.score.to_bits(), h.snippet, h.highlights))
            })
            .collect();
        assert_eq!(hits, want.0, "keyword hits and snippets as a full build gives them");
        assert_eq!((ix.tasks(true), ix.tags()), (want.2.clone(), want.3.clone()));
        for (p, text, line) in want.1.iter().rev() {
            assert_eq!(ix.source(p), Some(text.as_str()), "{p}");
            assert_eq!(ix.line_of(p, text.len() / 2), *line, "{p}");
        }
    }
    assert_eq!(fill_texts(&texts, &index, 2), []);
    let ix = index.read().expect("lock");
    for (p, text, line) in &want.1 {
        assert_eq!(ix.source(p), Some(text.as_str()));
        assert_eq!(ix.line_of(p, text.len() / 2), *line);
    }
}

fn seen_after_a_restart(v: &Vault) -> String {
    let svc = service(v);
    let got = everything_a_person_can_see(&svc.read());
    drop(svc);
    got
}

#[test]
fn a_flush_stopped_anywhere_costs_parses_never_results() {
    for stop_after in 0..8 {
        let dir = tempfile::tempdir().expect("temp");
        let more_than_a_segment = st::SEGMENT_NOTES + 20;
        let v = vault_of(dir.path(), more_than_a_segment);
        put(dir.path(), "Gone.md", &format!("# Gone\n{TEXT_THAT_MUST_NOT_STAY}\n"));
        let m = Manifest::open(&v);
        m.scan().expect("scan");
        let index = RwLock::new(Index::new());
        let shared = Shared::default();
        let cfg = crate::relations::LinkConfig::default();
        let (mut c, parse, _texts) = load_cached(&v, m, cfg, &index, &shared).expect("listed");
        assert_eq!(parse.len(), st::SEGMENT_NOTES + 21);
        let full = |c: &mut Cached, index: &RwLock<Index>| {
            let mut ix = index.write().expect("lock");
            for p in v.notes().expect("notes") {
                let src = v.read(&p).expect("read");
                c.store.as_mut().expect("on disk").note(&p, FileHash::of(src.as_bytes()), 0);
                ix.insert_record(NoteRecord::from_source(p, &src), src);
            }
            ix.refresh();
        };
        full(&mut c, &index);
        let store = c.store.as_mut().expect("on disk");
        assert!(store.flush(&index.read().expect("lock"), None).expect("flush"));
        put(dir.path(), "F0/N0.md", &note(0, 99));
        std::fs::remove_file(dir.path().join("Gone.md")).expect("remove");
        put(dir.path(), "New.md", "# New\nrope\n");
        {
            let mut ix = index.write().expect("lock");
            ix.remove_no_refresh(&np("Gone.md"));
            store.gone(&np("Gone.md"));
            for p in ["F0/N0.md", "New.md"] {
                let src = v.read(&np(p)).expect("read");
                store.note(&np(p), FileHash::of(src.as_bytes()), 0);
                ix.insert_record(NoteRecord::from_source(np(p), &src), src);
            }
        }
        WRITES_LEFT_BEFORE_THE_CRASH.set(Some(stop_after));
        let done = store.flush(&index.read().expect("lock"), None);
        WRITES_LEFT_BEFORE_THE_CRASH.set(None);
        drop(c);
        assert_eq!(seen_after_a_restart(&v), cold(&v), "stopped after {stop_after} writes ({done:?})");
        drop(service(&v));
        let (on_disk, used) = segments(&v);
        assert_eq!(on_disk, used, "stopped after {stop_after}: unreferenced segments deleted");
        assert!(!holds(&cache_bytes(&v), TEXT_THAT_MUST_NOT_STAY), "stopped after {stop_after}: the removed note's text is gone");
        if matches!(done, Ok(true)) {
            break;
        }
        assert!(stop_after < 7, "a flush here takes a few writes");
    }
}

#[test]
fn a_temporary_file_left_by_a_crash_is_swept() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 3);
    drop(service(&v));
    let left = cache_dir(&v).join(".records.idx.0123456789abcdef.tmp");
    std::fs::write(&left, "half").expect("write");
    std::fs::File::options().write(true).open(&left).and_then(|f| f.set_modified(older_than_the_manifests_racy_window())).expect("time");
    drop(service(&v));
    assert!(!left.exists());
}

type Damage<'a> = Box<dyn Fn() + 'a>;

#[test]
fn a_damaged_or_foreign_cache_equals_a_cold_build() {
    let other = tempfile::tempdir().expect("temp");
    let ov = vault_of(other.path(), 10);
    put(other.path(), "F0/N0.md", "# Other\nanother vault's note\n");
    drop(service(&ov));
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 10);
    drop(service(&v));
    let cd = cache_dir(&v);
    let idx = cd.join("records.idx");
    let good_idx = std::fs::read(&idx).expect("written");
    let seg = segments(&v).0[0];
    let seg_file = cd.join(format!("r-{seg:016x}.seg"));
    let good_seg = std::fs::read(&seg_file).expect("written");
    let want = cold(&v);
    let cases: Vec<(&str, Damage<'_>)> = vec![
        (
            "index byte",
            Box::new(|| {
                let mut b = good_idx.clone();
                let n = b.len() - 3;
                b[n] ^= 1;
                std::fs::write(&idx, b).expect("write");
            }),
        ),
        (
            "segment byte",
            Box::new(|| {
                let mut b = good_seg.clone();
                let n = b.len() / 2;
                b[n] ^= 1;
                std::fs::write(&seg_file, b).expect("write");
            }),
        ),
        ("segment cut", Box::new(|| std::fs::write(&seg_file, &good_seg[..good_seg.len() - 10]).expect("write"))),
        ("segment gone", Box::new(|| std::fs::remove_file(&seg_file).expect("remove"))),
        (
            "another vault's files",
            Box::new(|| {
                for e in std::fs::read_dir(cache_dir(&ov)).expect("other").flatten() {
                    std::fs::copy(e.path(), cd.join(e.file_name())).expect("copy");
                }
            }),
        ),
    ];
    for (what, damage) in cases {
        damage();
        let svc = service(&v);
        assert_eq!(everything_a_person_can_see(&svc.read()), want, "{what}");
        drop(svc);
        let svc = service(&v);
        assert_eq!(svc.notes_read(), 0, "{what}: rewritten");
        drop(svc);
        std::fs::write(&idx, &good_idx).expect("restore");
        std::fs::write(&seg_file, &good_seg).expect("restore");
    }
    assert_eq!(
        cache::write(&idx, Kind::RECORDS_INDEX, st::FORMAT + 1, st::DERIVE_VERSION, b"from a newer Quire").expect("write"),
        cache::Written::Written
    );
    let newer = std::fs::read(&idx).expect("read");
    let svc = service(&v);
    assert_eq!(everything_a_person_can_see(&svc.read()), want);
    svc.upsert(np("F0/N1.md"), "# Changed\n".into());
    svc.flush();
    svc.flush_cache();
    drop(svc);
    assert_eq!(std::fs::read(&idx).expect("read"), newer, "not overwritten");
}

#[test]
fn a_cache_of_an_older_format_is_ignored_and_rebuilt() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 10);
    drop(service(&v));
    for e in std::fs::read_dir(cache_dir(&v)).expect("cache").flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let kind = if name == "records.idx" {
            Kind::RECORDS_INDEX
        } else if name.starts_with("r-") {
            Kind::RECORDS_SEGMENT
        } else {
            continue;
        };
        let body = cache::read(&e.path(), kind, st::FORMAT, st::DERIVE_VERSION).expect("current");
        std::fs::remove_file(e.path()).expect("remove");
        assert_eq!(cache::write(&e.path(), kind, st::FORMAT - 1, st::DERIVE_VERSION, &body).expect("write"), cache::Written::Written);
    }
    let svc = service(&v);
    assert_eq!(svc.notes_read(), 10, "an older format is no cache");
    assert_eq!(everything_a_person_can_see(&svc.read()), cold(&v));
    drop(svc);
    let svc = service(&v);
    assert_eq!(svc.notes_read(), 0, "written again in this format");
    assert_eq!(everything_a_person_can_see(&svc.read()), cold(&v));
}

#[test]
fn locked_deleted_and_moved_away_text_leaves_the_cache() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 6);
    for p in ["Secret/S1.md", "Secret/S2.md", "Moved/M.md", "Gone/G.md"] {
        put(dir.path(), p, &format!("# {p}\nrope {TEXT_THAT_MUST_NOT_STAY}\n"));
    }
    let m = Manifest::open(&v);
    let a = IndexService::spawn();
    a.load_cached(v.clone(), m.clone());
    a.flush();
    let b = service(&v);
    a.flush_cache();
    assert!(holds(&cache_bytes(&v), TEXT_THAT_MUST_NOT_STAY), "the test sees the text when it is there");
    quire_vault::lock::lock_folder(&v, "Secret", Some("correct horse"), quire_vault::lock::Kdf::TEST, 1).expect("lock");
    a.purge_cache();
    std::fs::remove_file(dir.path().join("Moved/M.md")).expect("remove");
    std::fs::remove_file(dir.path().join("Gone/G.md")).expect("remove");
    m.scan().expect("scan");
    a.flush();
    b.flush_cache();
    a.flush_cache();
    assert!(!holds(&cache_bytes(&v), TEXT_THAT_MUST_NOT_STAY), "locked, moved away and deleted text is gone after the next flush");
    assert_eq!(a.read().search(TEXT_THAT_MUST_NOT_STAY, 5), []);
    drop((a, b));
    put(dir.path(), "Later/L.md", &format!("# L\n{TEXT_THAT_MUST_NOT_STAY}\n"));
    drop(service(&v));
    assert!(holds(&cache_bytes(&v), TEXT_THAT_MUST_NOT_STAY));
    quire_vault::lock::lock_folder(&v, "Later", Some("correct horse"), quire_vault::lock::Kdf::TEST, 1).expect("lock");
    let mut segments_read = 0;
    let _ = Store::open(&v).expect("on disk").load(&[], 1, |_| segments_read += 1);
    assert_eq!(segments_read, 0);
    assert!(!holds(&cache_bytes(&v), TEXT_THAT_MUST_NOT_STAY), "locked while Quire was closed: purged before any segment is read");
}

#[cfg(unix)]
#[test]
fn only_files_the_manifest_lists_are_indexed() {
    let outside = tempfile::tempdir().expect("temp");
    put(outside.path(), "Out.md", &format!("# Out\n{TEXT_THAT_MUST_NOT_STAY}\n"));
    put(outside.path(), "OutDir/In.md", &format!("# In\n{TEXT_THAT_MUST_NOT_STAY}\n"));
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 3);
    std::os::unix::fs::symlink(outside.path().join("Out.md"), dir.path().join("Link.md")).expect("symlink");
    std::os::unix::fs::symlink(outside.path().join("OutDir"), dir.path().join("Linked")).expect("symlink");
    let m = Manifest::open(&v);
    let svc = IndexService::spawn();
    svc.load_cached(v.clone(), m.clone());
    svc.flush();
    let before = everything_a_person_can_see(&svc.read());
    for p in ["Link.md", "Linked/In.md"] {
        svc.upsert(np(p), v.read(&np(p)).expect("readable through the link"));
    }
    svc.flush();
    assert_eq!(everything_a_person_can_see(&svc.read()), before, "the index is unchanged");
    assert_eq!(svc.read().search(TEXT_THAT_MUST_NOT_STAY, 5), []);
    v.write(&np("Saved.md"), "# Saved\nfresh words\n").expect("write");
    let hash = m.note_written(&np("Saved.md"), b"# Saved\nfresh words\n");
    svc.upsert_hashed(np("Saved.md"), "# Saved\nfresh words\n".into(), hash);
    put(dir.path(), "Watched.md", "# Watched\nother words\n");
    svc.upsert(np("Watched.md"), "# Watched\nother words\n".into());
    svc.flush();
    assert!(svc.read().contains(&np("Saved.md")), "the manifest heard of the save first");
    assert!(svc.read().contains(&np("Watched.md")), "only the watcher saw it");
    svc.flush_cache();
    assert!(!holds(&cache_bytes(&v), TEXT_THAT_MUST_NOT_STAY), "nothing from outside the vault is cached");
}

#[test]
fn an_observed_change_reaches_the_index_once() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 6);
    let m = Manifest::open(&v);
    let svc = IndexService::spawn();
    svc.load_cached(v.clone(), m.clone());
    svc.flush();
    let p = np("F1/N1.md");
    let text = "# Changed\nobservedword here\n";
    std::fs::write(dir.path().join(p.as_str()), text).expect("write");
    m.observed(&p, text.as_bytes());
    svc.flush();
    assert_eq!(svc.read().search("observedword", 5).len(), 1, "taken in without a scan");
    let version = svc.version();
    m.observed(&p, text.as_bytes());
    m.scan().expect("scan");
    svc.flush();
    assert_eq!(svc.version(), version + 1, "only the flush's batch: no second update");
    assert_eq!(everything_a_person_can_see(&svc.read()), cold(&v));
}

#[test]
fn only_the_lock_holder_writes_and_another_takes_over() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 8);
    let a = service(&v);
    a.flush_cache();
    let b = service(&v);
    assert_eq!(b.notes_read(), 0, "the reader uses the writer's cache");
    let idx = cache_dir(&v).join("records.idx");
    let written = std::fs::read(&idx).expect("written");
    put(dir.path(), "F1/N1.md", &note(1, 7));
    b.upsert(np("F1/N1.md"), note(1, 7));
    b.flush();
    b.flush_cache();
    assert_eq!(std::fs::read(&idx).expect("read"), written, "a reader never writes");
    drop(a);
    b.flush_cache();
    assert_ne!(std::fs::read(&idx).expect("read"), written, "the reader took over");
    drop(b);
    let c = service(&v);
    assert_eq!(c.notes_read(), 0);
    assert_eq!(everything_a_person_can_see(&c.read()), cold(&v));
}

#[test]
fn a_reload_scans_so_it_never_installs_an_older_record_or_drops_a_new_note() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 8);
    let m = Manifest::open(&v);
    let svc = IndexService::spawn();
    svc.load_cached(v.clone(), m.clone());
    svc.flush();
    svc.flush_cache();
    put(dir.path(), "F1/N1.md", &note(1, 77));
    svc.upsert(np("F1/N1.md"), note(1, 77));
    svc.flush();
    put(dir.path(), "Fresh.md", "# Fresh\nfreshword\n");
    svc.load_cached(v.clone(), m);
    svc.flush();
    assert_eq!(everything_a_person_can_see(&svc.read()), cold(&v));
}

struct NoListing(Arc<dyn quire_vault::Storage>);

impl quire_vault::Storage for NoListing {
    fn list(&self) -> quire_vault::Result<Vec<NotePath>> {
        self.0.list()
    }
    fn list_stat(&self) -> quire_vault::Result<Vec<(NotePath, Option<quire_vault::FileStat>)>> {
        Err(quire_vault::VaultError::Watch("the listing failed".into()))
    }
    fn read_bytes(&self, path: &NotePath) -> quire_vault::Result<Vec<u8>> {
        self.0.read_bytes(path)
    }
    fn write_bytes_atomic(&self, path: &NotePath, bytes: &[u8]) -> quire_vault::Result<()> {
        self.0.write_bytes_atomic(path, bytes)
    }
    fn rename(&self, from: &NotePath, to: &NotePath) -> quire_vault::Result<()> {
        self.0.rename(from, to)
    }
    fn trash(&self, path: &NotePath) -> quire_vault::Result<()> {
        self.0.trash(path)
    }
    fn exists(&self, path: &NotePath) -> bool {
        self.0.exists(path)
    }
    fn modified(&self, path: &NotePath) -> quire_vault::Result<SystemTime> {
        self.0.modified(path)
    }
    fn absolute(&self, path: &NotePath) -> Option<std::path::PathBuf> {
        self.0.absolute(path)
    }
    fn list_under(&self, folder: &str) -> quire_vault::Result<Vec<NotePath>> {
        self.0.list_under(folder)
    }
    fn remove(&self, path: &NotePath) -> quire_vault::Result<()> {
        self.0.remove(path)
    }
}

struct DriveThatGoesAway {
    inner: Arc<dyn quire_vault::Storage>,
    gone: AtomicBool,
}

impl DriveThatGoesAway {
    fn check(&self) -> quire_vault::Result<()> {
        if self.gone.load(Ordering::SeqCst) {
            return Err(quire_vault::VaultError::Watch("the drive went away".into()));
        }
        Ok(())
    }
}

impl quire_vault::Storage for DriveThatGoesAway {
    fn list(&self) -> quire_vault::Result<Vec<NotePath>> {
        self.check()?;
        self.inner.list()
    }
    fn list_stat(&self) -> quire_vault::Result<Vec<(NotePath, Option<quire_vault::FileStat>)>> {
        self.check()?;
        self.inner.list_stat()
    }
    fn read_bytes(&self, path: &NotePath) -> quire_vault::Result<Vec<u8>> {
        self.inner.read_bytes(path)
    }
    fn write_bytes_atomic(&self, path: &NotePath, bytes: &[u8]) -> quire_vault::Result<()> {
        self.inner.write_bytes_atomic(path, bytes)
    }
    fn rename(&self, from: &NotePath, to: &NotePath) -> quire_vault::Result<()> {
        self.inner.rename(from, to)
    }
    fn trash(&self, path: &NotePath) -> quire_vault::Result<()> {
        self.inner.trash(path)
    }
    fn exists(&self, path: &NotePath) -> bool {
        self.inner.exists(path)
    }
    fn modified(&self, path: &NotePath) -> quire_vault::Result<SystemTime> {
        self.inner.modified(path)
    }
    fn absolute(&self, path: &NotePath) -> Option<std::path::PathBuf> {
        self.inner.absolute(path)
    }
    fn list_under(&self, folder: &str) -> quire_vault::Result<Vec<NotePath>> {
        self.inner.list_under(folder)
    }
    fn remove(&self, path: &NotePath) -> quire_vault::Result<()> {
        self.inner.remove(path)
    }
}

#[test]
fn a_vault_that_cant_be_listed_keeps_the_index_and_says_so() {
    let dir = tempfile::tempdir().expect("temp");
    drop(vault_of(dir.path(), 8));
    let inner = Arc::clone(Vault::open_local(dir.path()).expect("vault").storage());
    let drive = Arc::new(DriveThatGoesAway { inner, gone: false.into() });
    let v = Vault::new(Arc::<DriveThatGoesAway>::clone(&drive));
    let gone = |is: bool| drive.gone.store(is, Ordering::SeqCst);
    let reloads: [fn(&IndexService, &Vault); 2] = [|svc, v| svc.load(v.clone()), |svc, v| svc.load_cached(v.clone(), Manifest::open(v))];
    for reload in reloads {
        gone(false);
        let svc = IndexService::spawn();
        reload(&svc, &v);
        svc.flush();
        assert_eq!((svc.read().len(), svc.take_listing_failure()), (8, None));
        gone(true);
        reload(&svc, &v);
        svc.flush();
        assert_eq!((svc.read().len(), svc.note_count()), (8, 8), "a failed listing isn't an empty vault");
        assert!(svc.load_report().listing_failure.is_some());
        assert!(svc.take_listing_failure().is_some_and(|why| why.contains("the drive went away")));
        assert_eq!(svc.take_listing_failure(), None, "told once");
        drop(svc);
        let first_load = IndexService::spawn();
        reload(&first_load, &v);
        first_load.flush();
        assert_eq!(first_load.read().len(), 0);
        assert!(first_load.take_listing_failure().is_some(), "nothing to keep, so it has to be said");
    }
}

#[test]
fn a_failed_scan_at_load_leaves_the_cache_alone() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 8);
    drop(service(&v));
    let idx = cache_dir(&v).join("records.idx");
    let before = std::fs::read(&idx).expect("written");
    let broken = Vault::new(Arc::new(NoListing(Arc::clone(v.storage()))));
    let svc = service(&broken);
    assert_eq!(everything_a_person_can_see(&svc.read()), cold(&v), "every note, from the files");
    svc.flush_cache();
    drop(svc);
    assert_eq!(std::fs::read(&idx).expect("still there"), before, "not rewritten without the notes");
}

#[test]
fn an_unusable_index_file_purges_the_segments_at_load() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 4);
    put(dir.path(), "Later/L.md", &format!("# L\n{TEXT_THAT_MUST_NOT_STAY}\n"));
    drop(service(&v));
    assert!(holds(&cache_bytes(&v), TEXT_THAT_MUST_NOT_STAY));
    let idx = cache_dir(&v).join("records.idx");
    let mut b = std::fs::read(&idx).expect("written");
    let n = b.len() - 1;
    b[n] ^= 1;
    std::fs::write(&idx, b).expect("write");
    quire_vault::lock::lock_folder(&v, "Later", Some("correct horse"), quire_vault::lock::Kdf::TEST, 1).expect("lock");
    let mut segments_read = 0;
    let _ = Store::open(&v).expect("on disk").load(&[], 1, |_| segments_read += 1);
    assert_eq!(segments_read, 0);
    assert!(!holds(&cache_bytes(&v), TEXT_THAT_MUST_NOT_STAY), "no segment left from before");
}

#[test]
fn a_dropped_row_gets_its_segment_rewritten() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 6);
    drop(service(&v));
    let idx = cache_dir(&v).join("records.idx");
    let mut rows = cache::read(&idx, Kind::RECORDS_INDEX, st::FORMAT, st::DERIVE_VERSION).and_then(|b| st::decode_index(&b)).expect("rows");
    let (a, b) = (np("F0/N0.md"), np("F1/N1.md"));
    let slot_of_another_note = rows[&b].slot;
    rows.get_mut(&a).expect("row").slot = slot_of_another_note;
    assert_eq!(
        cache::write(&idx, Kind::RECORDS_INDEX, st::FORMAT, st::DERIVE_VERSION, &st::encode_index(&rows)).expect("write"),
        cache::Written::Written
    );
    drop(service(&v));
    let rows = cache::read(&idx, Kind::RECORDS_INDEX, st::FORMAT, st::DERIVE_VERSION).and_then(|b| st::decode_index(&b)).expect("rows");
    let mut copies = 0;
    for e in std::fs::read_dir(cache_dir(&v)).expect("cache").flatten() {
        let Some(id) = e.file_name().to_str().and_then(|n| u64::from_str_radix(n.strip_prefix("r-")?.strip_suffix(".seg")?, 16).ok())
        else {
            continue;
        };
        let seg = cache::read(&e.path(), Kind::RECORDS_SEGMENT, st::FORMAT, st::DERIVE_VERSION)
            .and_then(|b| st::decode_segment(&b))
            .expect("segment");
        for (slot, (s, _)) in seg.notes.iter().enumerate() {
            copies += 1;
            let row = rows.get(&s.rec.path).expect("a row for every copy");
            assert_eq!((row.segment, row.slot as usize), (id, slot), "{}: the copy its row points to", s.rec.path);
        }
    }
    assert_eq!(copies, rows.len());
}

#[test]
fn a_newer_index_file_means_no_segment_is_written() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 4);
    let idx = cache_dir(&v).join("records.idx");
    assert_eq!(
        cache::write(&idx, Kind::RECORDS_INDEX, st::FORMAT + 1, st::DERIVE_VERSION, b"newer").expect("write"),
        cache::Written::Written
    );
    drop(service(&v));
    let names: Vec<String> =
        std::fs::read_dir(cache_dir(&v)).expect("cache").flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(names.iter().all(|n| !n.starts_with("r-")), "{names:?}");
}

#[test]
fn every_load_is_a_new_build() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 3);
    let svc = service(&v);
    let first = svc.read().build();
    svc.load_cached(v.clone(), Manifest::open(&v));
    svc.flush();
    let second = svc.read().build();
    svc.load(v);
    svc.flush();
    let third = svc.read().build();
    assert!(first != second && second != third);
    svc.upsert(np("F0/N0.md"), "# edited".into());
    svc.flush();
    assert_eq!(svc.read().build(), third, "an update is the same build");
}

#[test]
fn a_reader_never_purges_the_writers_files_at_load() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 4);
    let a = service(&v);
    a.flush_cache();
    let idx = cache_dir(&v).join("records.idx");
    let mut b = std::fs::read(&idx).expect("written");
    let n = b.len() - 1;
    b[n] ^= 1;
    std::fs::write(&idx, b).expect("write");
    let (before, _) = segments(&v);
    assert!(!before.is_empty(), "{before:?}");
    let mut segments_read = 0;
    let _ = Store::open(&v).expect("on disk").load(&[], 1, |_| segments_read += 1);
    assert_eq!(segments_read, 0, "nothing read from an unusable index");
    assert_eq!(segments(&v).0, before, "the reader deleted none of the writer's segments");
    drop(a);
    let _ = Store::open(&v).expect("on disk").load(&[], 1, |_| ());
    assert_eq!(segments(&v).0, Vec::<u64>::new(), "with no writer left, the next load takes the lock and purges");
}

fn meaning_paths(svc: &IndexService) -> (std::collections::BTreeSet<NotePath>, std::collections::BTreeSet<NotePath>) {
    let sem = svc.semantic().expect("a meaning index after a load");
    let rows = sem.passages().map(|(_, p)| p.path.clone()).collect();
    let ix = svc.read();
    let want = ix.paths().into_iter().filter(|p| !crate::chunk::chunk_note(p, ix.source(p).unwrap_or_default()).is_empty()).collect();
    (rows, want)
}

#[test]
fn a_warm_start_builds_the_meaning_index() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 9);
    let first = service(&v);
    first.flush_cache();
    drop(first);
    let svc = service(&v);
    svc.flush_semantic();
    let (rows, want) = meaning_paths(&svc);
    assert!(!want.is_empty());
    assert_eq!(rows, want, "a row for every note with a passage");
}

#[test]
fn a_cached_reload_and_a_vault_switch_rebuild_the_meaning_index() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 9);
    let svc = service(&v);
    svc.flush_semantic();
    svc.flush_cache();
    std::fs::remove_file(dir.path().join("F1/N4.md")).expect("remove");
    svc.load_cached(v.clone(), Manifest::open(&v));
    svc.flush_semantic();
    let (rows, want) = meaning_paths(&svc);
    assert!(!rows.contains(&np("F1/N4.md")), "the removed note's rows went");
    assert_eq!(rows, want);
    let other = tempfile::tempdir().expect("temp");
    put(other.path(), "Elsewhere/Only.md", "# Only\n\nThe other vault has its own words about gardens and tomatoes.\n");
    let w = Vault::open_local(other.path()).expect("vault");
    svc.load_cached(w.clone(), Manifest::open(&w));
    svc.flush_semantic();
    let (rows, want) = meaning_paths(&svc);
    assert_eq!(rows, want, "only the new vault's notes");
    assert!(rows.iter().all(|p| p.as_str().starts_with("Elsewhere/")), "{rows:?}");
}

#[test]
fn a_reader_loading_while_the_writer_rewrites_answers_as_a_cold_load() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 30);
    let want = cold(&v);
    let writer = service(&v);
    writer.flush_cache();
    let stop = Arc::new(AtomicBool::new(false));
    let churn = {
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            let mut rounds = 0;
            while !stop.load(Ordering::Relaxed) || rounds < 3 {
                writer.purge_cache();
                writer.flush_cache();
                rounds += 1;
            }
            (writer, rounds)
        })
    };
    for _ in 0..12 {
        let reader = service(&v);
        assert_eq!(everything_a_person_can_see(&reader.read()), want, "a reader during a rewrite");
        reader.flush_cache();
        assert_eq!(reader.cache_writes(), (0, 0), "a reader never writes");
    }
    stop.store(true, Ordering::Relaxed);
    let (writer, rounds) = churn.join().expect("writer");
    assert!(rounds >= 3, "the writer rewrote the cache while the readers loaded");
    writer.flush_cache();
    drop(writer);
    let warm = service(&v);
    assert_eq!(warm.notes_read(), 0, "the writer's last cache is whole");
    assert_eq!(everything_a_person_can_see(&warm.read()), want);
}

#[test]
fn a_reader_that_takes_over_rewrites_rows_whose_segment_is_gone() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 8);
    let a = service(&v);
    a.flush_cache();
    let b = service(&v);
    assert_eq!(b.notes_read(), 0);
    put(dir.path(), "F1/N1.md", &note(1, 7));
    a.upsert(np("F1/N1.md"), note(1, 7));
    a.flush();
    a.flush_cache();
    drop(a);
    b.upsert(np("F1/N1.md"), note(1, 7));
    b.flush();
    b.flush_cache();
    assert!(b.cache_writes().0 >= 1, "the reader took over");
    drop(b);
    let (on_disk, used) = segments(&v);
    assert_eq!(on_disk, used, "every row names a segment that is there");
    let c = service(&v);
    assert_eq!(c.notes_read(), 0, "no dangling row: nothing is parsed again");
    assert_eq!(everything_a_person_can_see(&c.read()), cold(&v));
}

fn one_shot(v: &Vault) -> IndexService {
    let svc = IndexService::spawn();
    svc.set_cache_writes(CacheWrites::WhenStale);
    svc.load_cached(v.clone(), Manifest::open(v));
    svc.flush();
    svc
}

#[test]
fn a_one_shot_load_writes_only_a_missing_or_stale_cache() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 40);
    let first = one_shot(&v);
    let r = first.load_report();
    assert!(r.cached && !r.cache_found && r.writes, "{r:?}");
    assert_eq!((r.notes, r.from_cache, r.parsed), (40, 0, 40));
    assert_eq!(r.hashed, 40, "a first scan hashes every file");
    drop(first);
    let idx = cache_dir(&v).join("records.idx");
    let written = std::fs::read(&idx).expect("a one-shot command writes a missing cache");
    let warm = one_shot(&v);
    let r = warm.load_report();
    assert!(r.cache_found && !r.writes, "{r:?}");
    assert_eq!((r.from_cache, r.parsed, r.files_opened()), (40, 0, 0));
    assert_eq!(everything_a_person_can_see(&warm.read()), cold(&v));
    drop(warm);
    assert_eq!(std::fs::read(&idx).expect("read"), written);
    for i in [1, 2] {
        put(dir.path(), &format!("F{}/N{i}.md", i % 3), &note(i, 3));
    }
    let few = one_shot(&v);
    let r = few.load_report();
    assert_eq!((r.from_cache, r.parsed, r.hashed, r.writes), (38, 2, 2, false), "5 % parsed is not stale: {r:?}");
    assert_eq!(everything_a_person_can_see(&few.read()), cold(&v));
    drop(few);
    assert_eq!(std::fs::read(&idx).expect("read"), written);
    put(dir.path(), "F0/N3.md", &note(3, 3));
    let more = one_shot(&v);
    assert!(more.load_report().writes, "7.5 % parsed is");
    drop(more);
    assert_ne!(std::fs::read(&idx).expect("read"), written);
    let warm = one_shot(&v);
    assert_eq!(warm.load_report().parsed, 0);
    assert_eq!(everything_a_person_can_see(&warm.read()), cold(&v));
}

#[test]
fn a_flush_out_of_time_keeps_what_it_wrote() {
    let dir = tempfile::tempdir().expect("temp");
    let n = st::SEGMENT_NOTES + 88;
    let v = vault_of(dir.path(), n);
    let svc = IndexService::spawn();
    svc.load(v.clone());
    svc.flush();
    let m = Manifest::open(&v);
    m.scan().expect("scan");
    let mut store = Store::open(&v).expect("on disk");
    let ix = svc.read();
    for p in ix.paths() {
        store.note(&p, m.get(&p).expect("listed").hash, 0);
    }
    let rows = |v: &Vault| {
        cache::read(&cache_dir(v).join("records.idx"), Kind::RECORDS_INDEX, st::FORMAT, st::DERIVE_VERSION)
            .and_then(|b| st::decode_index(&b))
            .map_or(0, |r| r.len())
    };
    assert!(!store.flush(&ix, Some(std::time::Instant::now())).expect("io"), "not all written");
    assert_eq!(rows(&v), st::SEGMENT_NOTES, "the index file names the one segment written");
    let (on_disk, used) = segments(&v);
    assert_eq!(on_disk, used);
    assert!(store.flush(&ix, None).expect("io"));
    assert_eq!(rows(&v), n);
    drop(ix);
    drop(store);
    drop(svc);
    let warm = service(&v);
    assert_eq!(warm.notes_read(), 0);
    assert_eq!(everything_a_person_can_see(&warm.read()), cold(&v));
}

fn two_vaults(dir: &Path) -> (Vault, Vault) {
    let a = vault_of(&dir.join("a"), 12);
    for i in 0..12 {
        put(&dir.join("b"), &format!("G/B{i}.md"), &format!("# B {i}\n\nrope undo betazq word{i} [[B{}]]\n", (i + 1) % 12));
    }
    (a, Vault::open_local(dir.join("b")).expect("vault"))
}

#[test]
fn a_vault_switch_drops_the_meaning_model_and_never_publishes_a_stale_fit() {
    let dir = tempfile::tempdir().expect("temp");
    let (a, b) = two_vaults(dir.path());
    let svc = service(&a);
    svc.flush_semantic();
    assert!(svc.semantic().expect("A's model").fitted().iter().all(|p| p.as_str().starts_with('F')));
    let (go_tx, go_rx) = crossbeam_channel::bounded::<()>(1);
    let (started_tx, started_rx) = crossbeam_channel::bounded::<()>(1);
    let hold_this_fit = Arc::new(AtomicBool::new(true));
    svc.set_fit_hook(Some(Arc::new(move || {
        if hold_this_fit.swap(false, Ordering::SeqCst) {
            let _ = started_tx.send(());
            let _ = go_rx.recv();
        }
    })));
    svc.load_cached(a.clone(), Manifest::open(&a));
    svc.flush();
    started_rx.recv().expect("A's fit started");
    svc.detach();
    svc.load_cached(b.clone(), Manifest::open(&b));
    svc.flush();
    assert!(svc.semantic().is_none(), "no model of A serves B");
    assert!(svc.meaning_loading(), "B is searched by keyword meanwhile");
    go_tx.send(()).expect("release");
    svc.flush_semantic();
    let model = svc.semantic().expect("B's model");
    assert!(!model.fitted().is_empty() && model.fitted().iter().all(|p| p.as_str().starts_with("G/")), "{:?}", model.fitted());
    let ix = svc.read();
    assert!(ix.paths().iter().all(|p| p.as_str().starts_with("G/")));
}

#[test]
fn an_update_made_for_one_vault_never_reaches_the_next_ones_index() {
    let dir = tempfile::tempdir().expect("temp");
    let (a, b) = two_vaults(dir.path());
    let svc = service(&a);
    let epoch_a = svc.bound_to(&vault_folder(&a).expect("on disk")).expect("holds A");
    svc.detach();
    svc.load_cached(b.clone(), Manifest::open(&b));
    svc.upsert_bound(np("G/B0.md"), format!("# A's text {TEXT_THAT_MUST_NOT_STAY}\n"), Some(epoch_a));
    svc.remove_bound(np("G/B1.md"), Some(epoch_a));
    svc.upsert_bound(np("F0/N0.md"), format!("# A's text {TEXT_THAT_MUST_NOT_STAY}\n"), Some(epoch_a));
    svc.flush();
    {
        let ix = svc.read();
        assert!(ix.source(&np("G/B0.md")).is_some_and(|s| !s.contains(TEXT_THAT_MUST_NOT_STAY)), "B's note keeps B's text");
        assert!(ix.get(&np("G/B1.md")).is_some(), "B's note stays");
        assert!(ix.get(&np("F0/N0.md")).is_none(), "A's note doesn't enter B's index");
        assert_eq!(ix.search(TEXT_THAT_MUST_NOT_STAY, 5), []);
    }
    let epoch_b = svc.bound_to(&vault_folder(&b).expect("on disk")).expect("holds B");
    assert!(svc.bound_to(&vault_folder(&a).expect("on disk")).is_none());
    put(&dir.path().join("b"), "G/B0.md", &format!("# B 0 {TEXT_THAT_MUST_NOT_STAY}\n"));
    svc.upsert_bound(np("G/B0.md"), format!("# B 0 {TEXT_THAT_MUST_NOT_STAY}\n"), Some(epoch_b));
    svc.flush();
    assert_eq!(svc.read().search(TEXT_THAT_MUST_NOT_STAY, 5).len(), 1, "an update bound to B applies");
}

#[test]
fn a_one_shot_load_that_does_not_write_never_wakes_for_a_flush() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 40);
    drop(service(&v));
    put(dir.path(), "F1/N1.md", &note(1, 5));
    let svc = IndexService::spawn();
    svc.set_cache_quiet(Duration::from_millis(20));
    svc.set_cache_writes(CacheWrites::WhenStale);
    svc.load_cached(v.clone(), Manifest::open(&v));
    svc.flush();
    let r = svc.load_report();
    assert!(r.parsed == 1 && !r.writes, "{r:?}");
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(svc.flush_wakeups(), 0, "no wake-up for a flush this process won't make");
    let w = IndexService::spawn();
    w.set_cache_quiet(Duration::from_millis(20));
    w.load_cached(v.clone(), Manifest::open(&v));
    w.flush();
    std::thread::sleep(Duration::from_millis(400));
    assert!((1..=3).contains(&w.flush_wakeups()), "a writer wakes for its flush, not again and again: {}", w.flush_wakeups());
}

#[test]
fn an_update_with_the_same_text_keeps_the_notes_time() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 6);
    let p = np("F1/N4.md");
    let svc = IndexService::spawn();
    svc.load(v.clone());
    svc.flush();
    let at_load = svc.read().modified(&p).expect("a time");
    let version = svc.version();
    svc.upsert(p.clone(), note(4, 0));
    svc.flush();
    assert_eq!(svc.read().modified(&p), Some(at_load), "the same text: the file's time stays");
    assert_eq!(everything_a_person_can_see(&svc.read()), cold(&v));
    assert!(svc.version() > version);
    drop(svc);
    let warm = service(&v);
    let cached = warm.read().modified(&p);
    warm.upsert(p.clone(), note(4, 0));
    warm.flush();
    assert_eq!(warm.read().modified(&p), cached, "through the cache as well");
    std::fs::write(dir.path().join("F1/N4.md"), note(4, 9)).expect("write");
    warm.upsert(p.clone(), note(4, 9));
    warm.flush();
    assert!(warm.read().modified(&p).expect("a time") > at_load + 30 * 60 * 1000, "a new text takes the file's new time");
    assert_eq!(everything_a_person_can_see(&warm.read()), cold(&v));
}

#[test]
fn a_rewrite_with_the_same_text_takes_the_files_new_time() {
    let dir = tempfile::tempdir().expect("temp");
    let v = vault_of(dir.path(), 6);
    let p = np("F2/N5.md");
    let svc = service(&v);
    let before = svc.read().modified(&p).expect("a time");
    let f = dir.path().join("F2/N5.md");
    let newer = SystemTime::now() - Duration::from_mins(5);
    std::fs::write(&f, note(5, 0)).expect("write");
    std::fs::File::options().write(true).open(&f).and_then(|h| h.set_modified(newer)).expect("time");
    let version = svc.version();
    svc.upsert(p.clone(), note(5, 0));
    svc.flush();
    let now = svc.read().modified(&p).expect("a time");
    assert!(now > before, "the file's newer time");
    assert_eq!(everything_a_person_can_see(&svc.read()), cold(&v), "as a cold load reports it");
    assert!(svc.version() > version);
}

#[test]
fn results_come_in_job_order_and_stop_when_told() {
    let jobs: Vec<u64> = (0..200).collect();
    let run = |stop_at: u64| {
        let mut seen = Vec::new();
        st::pool_in_order(
            &jobs,
            4,
            |j| {
                std::thread::sleep(Duration::from_micros((j * 7919) % 300));
                assert_ne!(*j, 150, "this job fails on purpose");
                j * 2
            },
            |j, r| {
                seen.push((*j, r));
                *j != stop_at
            },
        );
        seen
    };
    let want = |n: u64| (0..n).map(|j| (j, (j != 150).then_some(j * 2))).collect::<Vec<_>>();
    assert_eq!(run(u64::MAX), want(200));
    assert_eq!(run(20), want(21));
    st::pool_in_order(&[] as &[u64], 4, |j| *j, |_, _| unreachable!("no jobs"));
}
