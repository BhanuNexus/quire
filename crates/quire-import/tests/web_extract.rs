// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Web capture's HTML to Markdown (`web::extract`) on saved pages: golden
//! files (`tests/fixtures/web/<page>.md`, `QUIRE_BLESS=1` re-records them),
//! active content that must never reach a note, and hostile markup that must
//! not panic. A change of the HTML parser or converter (htmd) shows here as a
//! diff to read, page by page.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::tests_outside_test_module,
    clippy::disallowed_methods,
    reason = "an integration test: its tests sit at the top level, and it unwraps or panics to fail the test; it reads and blesses fixtures with std directly"
)]

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use quire_import::web::{Article, HttpUrl, extract};

const PAGES: [&str; 8] = ["article", "table", "lists", "code", "footnotes", "no-article", "entities", "hostile"];

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/web")
}

fn base() -> HttpUrl {
    HttpUrl::parse("https://blog.example.com/posts/2026/ropes.html").unwrap()
}

fn page(name: &str) -> Article {
    extract(&std::fs::read_to_string(dir().join(format!("{name}.html"))).unwrap(), &base())
}

fn render(a: &Article) -> String {
    format!(
        "title: {}\nbyline: {}\nsite: {}\nwhole page: {}\n---\n{}",
        a.title,
        a.byline.as_deref().unwrap_or("-"),
        a.site_name.as_deref().unwrap_or("-"),
        a.whole_page,
        a.markdown
    )
}

#[test]
fn saved_pages_convert_as_recorded() {
    let bless = std::env::var_os("QUIRE_BLESS").is_some();
    let mut changed = Vec::new();
    for name in PAGES {
        let got = render(&page(name));
        let golden = dir().join(format!("{name}.md"));
        if bless {
            std::fs::write(&golden, &got).unwrap();
        } else if std::fs::read_to_string(&golden).unwrap_or_default() != got {
            changed.push(format!("--- {name}.md now reads:\n{got}"));
        }
    }
    assert!(changed.is_empty(), "converted pages changed (QUIRE_BLESS=1 to re-record, after reading each diff):\n{}", changed.join("\n"));
}

/// No text of script, style, iframe, form, svg, template and the like, and
/// no event handler, reaches the note.
#[test]
fn active_content_never_reaches_the_note() {
    let md = page("hostile").markdown;
    assert!(!md.contains("LEAK"), "{md}");
    assert!(!md.contains("onerror") && !md.contains("onclick"), "{md}");
    // A plain `javascript:` link loses its target.
    assert!(md.contains("Links: click me,"), "{md}");
    // No link, image or autolink target is a script or a `data:` page, in any case or spacing.
    for target in targets(&md) {
        let bare: String = target.chars().filter(|c| !c.is_whitespace() && !c.is_control() && *c != '<').collect::<String>().to_lowercase();
        for bad in ["javascript:", "vbscript:", "data:text"] {
            assert!(!bare.starts_with(bad), "{target:?} in {md}");
        }
    }
    // The article's own text and the safe link stay.
    assert!(md.contains("None of it should reach the note") && md.contains("(https://safe.example/ok)"), "{md}");
}

/// Every link and image target, `[t](target)`, and every autolink, `<target>`.
fn targets(md: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (i, _) in md.match_indices("](") {
        let rest = &md[i + 2..];
        out.push(rest[..rest.find([')', '\n']).unwrap_or(rest.len())].to_string());
    }
    for (i, _) in md.match_indices('<') {
        let escaped = md[..i].chars().rev().take_while(|&c| c == '\\').count() % 2 == 1;
        let rest = &md[i + 1..];
        if let Some(end) = rest.find(['>', '<', ' ', '\n'])
            && !escaped
            && rest[end..].starts_with('>')
            && rest[..end].contains(':')
        {
            out.push(rest[..end].to_string());
        }
    }
    out
}

/// Malformed and deep markup returns, without a panic, in bounded time:
/// a page nested deeper than the converter can follow is kept as plain text.
#[test]
fn malformed_and_deep_markup_returns() {
    let deep = format!(
        "<html><body><article><p>A long enough paragraph for the extractor to keep it as the article of this page.</p>{}deep text{}</article></body></html>",
        "<div>".repeat(2_000),
        "</div>".repeat(2_000)
    );
    let lists = format!(
        "<html><body><article><p>A long enough paragraph for the extractor to keep it as the article of this page.</p>{}x{}</article></body></html>",
        "<ul><li>item text ".repeat(2_000),
        "</li></ul>".repeat(2_000)
    );
    let unclosed =
        "<html><body><article><p>Unclosed <b>bold <i>italic <a href=\"/x\">link <table><tr><td>cell <ul><li>item <pre><code>code"
            .repeat(200);
    let garbage = "<<<>>></p></div><p <a href=\"\"\"><img src=><!-- <!-- --><![CDATA[ x ]]></body></html><body>after</body>";
    for (name, html) in [("deep", deep.as_str()), ("lists", lists.as_str()), ("unclosed", unclosed.as_str()), ("garbage", garbage)] {
        // On a small stack: `extract` converts on a thread of its own with a stack it chooses.
        let html = html.to_string();
        let t = Instant::now();
        let a = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || extract(&html, &base())).unwrap().join();
        assert!(a.is_ok(), "{name}: panicked");
        assert!(t.elapsed() < Duration::from_secs(30), "{name}: {:?}", t.elapsed());
    }
}

/// Pages the HTML parser would take seconds and much memory over are kept
/// as plain text, quickly: formatting elements left open (each later
/// paragraph would re-open every one) and elements nested 10,000 deep.
#[test]
fn costly_markup_is_kept_as_text_in_bounded_time() {
    let mut open = String::from("<html><head><title>Open</title></head><body>");
    for i in 0..250 {
        write!(open, "<b id=\"b{i}\">").unwrap();
    }
    for i in 0..20_000 {
        write!(open, "<p>para {i}</p>").unwrap();
    }
    let nested = format!(
        "<html><body><article><p>A long enough paragraph for the extractor to keep it as the article of this page.</p>{}deep text{}</article></body></html>",
        "<div>".repeat(10_000),
        "</div>".repeat(10_000)
    );
    for (name, html, last) in [("open formatting", open.as_str(), "para 19999"), ("nested", nested.as_str(), "deep text")] {
        let t = Instant::now();
        let a = extract(html, &base());
        assert!(t.elapsed() < Duration::from_secs(5), "{name}: {:?}", t.elapsed());
        assert!(a.whole_page && a.markdown.contains(last), "{name}: {}", &a.markdown[a.markdown.len().saturating_sub(200)..]);
    }
}

/// The deepest markup kept as Markdown converts on a small calling thread:
/// the conversion has its own stack.
#[test]
fn the_deepest_markup_converted_needs_no_large_caller_stack() {
    let html = format!("<html><body><p>Start.</p>{}x{}</body></html>", "<code>".repeat(250), "</code>".repeat(250));
    let a = std::thread::Builder::new().stack_size(128 * 1024).spawn(move || extract(&html, &base())).unwrap().join().unwrap();
    assert!(a.markdown.contains('x'), "{}", a.markdown);
}
