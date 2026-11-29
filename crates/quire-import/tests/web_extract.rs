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

use quire_import::web::{Article, HttpUrl, extract, extract_markdown};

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

/// Every link, image and reference definition destination of `md`, as the
/// note renderer (pulldown-cmark) decodes it, read as `CommonMark` and with
/// the renderer's extensions.
fn parsed_destinations(md: &str) -> Vec<String> {
    use pulldown_cmark::{Event, Options, Parser, Tag};
    let mut out = Vec::new();
    // The readings the capture checks (`web/safe_links.rs`): CommonMark, each renderer's, and all.
    let quire = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_MATH;
    let preview = Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_DEFINITION_LIST
        | Options::ENABLE_MATH;
    for opts in [
        Options::empty(),
        quire | Options::ENABLE_GFM,
        preview,
        preview - Options::ENABLE_MATH,
        quire | Options::ENABLE_WIKILINKS,
        Options::all(),
    ] {
        let parser = Parser::new_ext(md, opts);
        out.extend(parser.reference_definitions().iter().map(|(_, d)| d.dest.to_string()));
        for event in parser {
            if let Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) = event {
                out.push(dest_url.to_string());
            }
        }
    }
    out
}

/// No destination the renderer would follow is a script or a `data:` page.
fn assert_renders_no_script(md: &str) {
    for d in parsed_destinations(md) {
        let bare: String = d.chars().filter(|c| !c.is_whitespace() && !c.is_control()).collect::<String>().to_lowercase();
        assert!(
            bare.starts_with("https://") || bare.starts_with("http://") || bare.starts_with("mailto:") || bare.starts_with("data:image/"),
            "{d:?} in {md}"
        );
    }
}

/// Link targets Markdown decodes (entities, `&colon;`, `\:`), link text over
/// lines or longer than any look-back, reference definitions and autolinks:
/// in a page, and in a page served as Markdown.
#[test]
fn links_are_checked_as_the_renderer_reads_them() {
    let md = page("hostile").markdown;
    assert_renders_no_script(&md);
    for text in ["two", "lines", "entity", "named entity", "escaped colon"] {
        assert!(md.contains(text), "{text}: {md}");
    }
    let long = "word ".repeat(1_000);
    let html = format!(
        "<html><body><article><p>A long enough paragraph for the extractor to keep it as the article of this page.</p>\
         <p><a href=\"javascript:alert(1)\">{long}</a> and <a href=\"javascript:alert(2)\">a<br>b<br>c</a>.</p></article></body></html>"
    );
    let a = extract(&html, &base());
    assert_renders_no_script(&a.markdown);
    assert!(a.markdown.contains("word word") && !a.markdown.to_lowercase().contains("javascript"), "{}", a.markdown);

    let served = std::fs::read_to_string(dir().join("hostile-served.markdown")).unwrap();
    let a = extract_markdown(&served, &base());
    assert_renders_no_script(&a.markdown);
    let rendered = a.markdown.replace(['\\', '\n'], " ");
    for text in ["entity", "hex", "named", "escaped", "angle", "two lines", "ref one", "r2", "image", "inner"] {
        assert!(rendered.contains(text), "{text}: {}", a.markdown);
    }
    for kept in [
        "(https://blog.example.com/posts/2026/notes/a.md)",
        "(https://safe.example/ok)",
        "(mailto:me@safe.example)",
        "<https://safe.example/auto>",
    ] {
        assert!(a.markdown.contains(kept), "{kept}: {}", a.markdown);
    }
    // The autolinks are text now, and the definitions are gone.
    assert!(a.markdown.contains("\\<javascript:alert('LEAK-7')>") && !a.markdown.contains("[r1]:"), "{}", a.markdown);
}

/// A captured page's links as the desktop preview shows them, in the note
/// Quire saves (front matter first): a link only one renderer sees (in a
/// definition list, in a table that front matter hides from another) is
/// dropped too.
#[test]
fn links_only_one_renderer_sees_are_dropped() {
    for served in [
        "Release notes\n: see below\n\n    [Download](file:///C:/Windows/System32/calc.exe)\n",
        "---\n| h | h |\n|---|---|\n| `a | [x](smb://evil/share) ` |\n---\n",
        // Math hides the link from the full edition's preview, not from Lite's.
        "| h | h |\n|---|---|\n| `a | $`[x](smb://evil/share)`$ |\n",
    ] {
        let got = extract_markdown(served, &base()).markdown;
        assert_renders_no_script(&got);
        let note = format!("---\nsource: https://e.com\n---\n# T\n\n{got}");
        let preview = quire_markdown::render::for_preview(&note, &|_| None);
        assert_renders_no_script(&preview);
    }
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
    let mut open = String::from("<html><head><title>Open</title></head><body><p>");
    for i in 0..250 {
        write!(open, "<b id=\"b{i}\">").unwrap();
    }
    open.push_str("</p>");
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

/// Markup the parser reads differently from a naive tag scan does not hide
/// a costly page: a stray quote in an unquoted attribute, the comment
/// `<!-->`, end tags inside raw-text elements (`xmp`, `iframe`, `noembed`,
/// `noframes`, `noscript`) and inside SVG CDATA, `<div/>` (not empty in
/// HTML), and end tags the parser ignores. Each returns quickly; a page
/// nested 10,000 deep is kept as plain text (but with `noscript`, whose
/// `</div>` closes a `div` with scripting off: then it is shallow).
#[test]
fn markup_that_hides_its_cost_from_a_scan_is_still_kept_as_text() {
    let formatting = |prefix: &str, each: &str| {
        let mut html = format!("<html><head><title>Open</title></head><body>{prefix}<p>");
        for i in 0..250 {
            write!(html, "<b id=b{i}>{each}").unwrap();
        }
        html.push_str("</p>");
        for i in 0..20_000 {
            write!(html, "<p>para {i}</p>").unwrap();
        }
        html
    };
    let nested = |prefix: &str, each: &str| {
        format!(
            "<html><body><article><p>A long enough paragraph for the extractor to keep it as the article of this page.</p>{prefix}{}deep text</article></body></html>",
            format!("<div>{each}").repeat(10_000)
        )
    };
    let mut pages = Vec::new();
    for (name, prefix, each) in [
        ("stray quote", "<p a=b\">", ""),
        ("short comment", "<!-->", ""),
        ("xmp", "", "<xmp></div></b></xmp>"),
        ("iframe", "", "<iframe></div></b></iframe>"),
        ("noembed", "", "<noembed></div></b></noembed>"),
        ("noframes", "", "<noframes></div></b></noframes>"),
        ("noscript", "", "<noscript></div></b></noscript>"),
        ("svg cdata", "", "<svg><![CDATA[</div></b></svg>]]></svg>"),
        ("ignored end tags", "", "</span></i>"),
    ] {
        // A comment closed only at the very end would hide everything from a scan that skips to `-->`.
        let suffix = if name == "short comment" { "<!-- end -->" } else { "" };
        pages.push((format!("{name}, formatting"), format!("{}{suffix}", formatting(prefix, each)), "para 19999"));
        pages.push((format!("{name}, nested"), format!("{}{suffix}", nested(prefix, each)), "deep text"));
    }
    pages.push(("self-closing div".into(), nested("", "").replace("<div>", "<div/>"), "deep text"));
    for (name, html, last) in &pages {
        let t = Instant::now();
        let a = extract(html, &base());
        assert!(t.elapsed() < Duration::from_secs(5), "{name}: {:?}", t.elapsed());
        assert!(a.markdown.contains(last), "{name}: {}", &a.markdown[a.markdown.len().saturating_sub(200)..]);
        if name.ends_with("nested") && !name.starts_with("noscript") || name.starts_with("self-closing") {
            assert!(a.whole_page && !a.markdown.contains("**"), "{name}: kept as plain text");
        }
    }
}

/// Shapes the tree builder turns costly that a tag count misses, each kept
/// as plain text quickly: `noscript` (elements, with scripting off) around
/// deep nesting, `</form>` leaving its children open (each pass removes the
/// form from deep in the stack), and `template` or `table` nesting.
#[test]
fn shapes_only_the_tree_builder_sees_are_kept_as_text_quickly() {
    let article = "<article><p>A long enough paragraph for the extractor to keep it as the article of this page.</p>";
    let pages = [
        ("noscript", format!("<html><body>{article}<noscript>{}hidden</noscript></article></body></html>", "<div>".repeat(100_000))),
        ("form", format!("<html><body>{article}{}deep text</article></body></html>", "<form><div></form>".repeat(8_500))),
        ("template", format!("<html><body>{article}{}deep text</article></body></html>", "<template><div>".repeat(5_000))),
        ("table", format!("<html><body>{article}{}deep text</article></body></html>", "<table><tr><td>".repeat(5_000))),
    ];
    for (name, html) in &pages {
        let t = Instant::now();
        let a = std::thread::Builder::new().stack_size(256 * 1024).spawn({
            let html = html.clone();
            move || extract(&html, &base())
        });
        let a = a.unwrap().join().unwrap();
        assert!(t.elapsed() < Duration::from_secs(5), "{name}: {:?}", t.elapsed());
        let last = if matches!(*name, "noscript" | "template") { "the article of this page" } else { "deep text" };
        assert!(a.whole_page && a.markdown.contains(last), "{name}: {}", &a.markdown[..a.markdown.len().min(300)]);
    }
}

/// Ordinary markup the parser handles cheaply stays Markdown: anchors left
/// open (each new `a` closes the last) and bold left open in paragraphs.
#[test]
fn cheap_unclosed_markup_stays_markdown() {
    let article = "<article><h1>Title</h1><p>A long enough paragraph for the extractor to keep it as the article of this page, with <em>marker</em> words.</p>";
    let mut anchors = format!("<html><body>{article}");
    for i in 0..100 {
        write!(anchors, "<a name=\"s{i}\">Section {i} text<p>Body {i}.</p>").unwrap();
    }
    anchors.push_str("</article></body></html>");
    let bold = format!("<html><body>{article}{}</article></body></html>", "<p><b>x</p>".repeat(65));
    for (name, html) in [("anchors", anchors), ("bold", bold)] {
        let a = extract(&html, &base());
        assert!(a.markdown.contains("_marker_") || a.markdown.contains("*marker*"), "{name}: kept as plain text: {}", a.markdown);
    }
}

/// Shapes slow in the tokenizer, the tree builder or Readability, whatever
/// the nesting: thousands of attributes on one tag, millions of end tags
/// the parser ignores deep in the page, and text full of entities. Each
/// returns within the time limit.
#[test]
fn pages_slow_to_parse_return_in_bounded_time() {
    let mut attrs = String::from("<html><body><p>Start.</p><div ");
    for i in 0..100_000 {
        write!(attrs, "a{i} ").unwrap();
    }
    attrs.push_str(">end</div></body></html>");
    let ends = format!("<html><body><p>Start.</p>{}{}end</body></html>", "<span>".repeat(250), "</x>".repeat(2_000_000));
    let amps = format!("<html><body><p>Start.</p><p>{}end</p></body></html>", "a&b ".repeat(800_000));
    // Under 2 MiB, so only the count of entity characters keeps it from Readability.
    let nbsp = format!("<html><body><p>Start.</p><p>{}end</p></body></html>", "a\u{a0}b ".repeat(400_000));
    for (name, html) in [("attributes", attrs), ("ignored end tags", ends), ("entities", amps), ("no-break spaces", nbsp)] {
        let t = Instant::now();
        let a = extract(&html, &base());
        // At worst: the 10 s the worker is given, then at most 4 s of plain-text reading.
        assert!(t.elapsed() < Duration::from_secs(30), "{name}: {:?}", t.elapsed());
        assert!(a.markdown.contains("Start."), "{name}");
    }
}

/// The deepest markup kept as Markdown converts on a small calling thread:
/// the conversion has its own stack.
#[test]
fn the_deepest_markup_converted_needs_no_large_caller_stack() {
    for tag in ["span", "code"] {
        // html, body and 252 nested: within the depth limit, so converted.
        let html = format!("<html><body><p>Start.</p>{}x{}</body></html>", format!("<{tag}>").repeat(252), format!("</{tag}>").repeat(252));
        let a = std::thread::Builder::new().stack_size(128 * 1024).spawn(move || extract(&html, &base())).unwrap().join().unwrap();
        assert!(a.markdown.contains('x'), "{tag}: {}", &a.markdown[..a.markdown.len().min(200)]);
    }
}
