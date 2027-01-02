// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::tests_outside_test_module,
    reason = "an integration test: its tests sit at the top level, and its helpers unwrap or panic to fail the test"
)]
#![allow(clippy::disallowed_methods, reason = "tests build fixtures with std directly")]

use quire_pdf::PdfDoc;
use quire_pdf::annot;
use quire_pdf::find::{anchor_for, find, find_in, reanchor};
use quire_pdf::text::{LinkTarget, extract};

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)).expect("fixture")
}

fn gold(name: &str) -> String {
    String::from_utf8(fixture(name)).expect("utf-8 gold")
}

fn accuracy(got: &str, want: &str) -> f64 {
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let (g, w) = (norm(got), norm(want));
    1.0 - strsim::levenshtein(&g, &w) as f64 / w.chars().count().max(1) as f64
}

#[test]
fn born_digital_pages_match_their_gold_text() {
    for (pdf, txt) in [("text.pdf", "text.txt"), ("two-column.pdf", "two-column.txt"), ("cid.pdf", "cid.txt")] {
        let pages = extract(&fixture(pdf)).unwrap();
        let got = pages.iter().map(quire_pdf::PageText::text).collect::<Vec<_>>().join("\n\u{c}\n");
        let want = gold(txt);
        let acc = accuracy(&got, &want);
        eprintln!("{pdf}: {:.1} % of characters right", acc * 100.0);
        assert!(acc >= 0.95, "{pdf}: {acc:.3}\n--- got\n{got}\n--- want\n{want}");
        for p in &pages {
            assert_eq!(p.chars.len(), p.text().chars().count(), "{pdf}: a box per char");
            assert!(!p.image_only);
        }
    }
}

#[test]
fn reading_order_and_spaces() {
    let pages = extract(&fixture("text.pdf")).unwrap();
    assert_eq!(pages.len(), 2);
    assert!(pages[0].text().contains("Words spaced by gaps."), "gaps become spaces: {}", pages[0].text());
    let cols = extract(&fixture("two-column.pdf")).unwrap();
    let t = cols[0].text();
    let left = t.find("moving to the right one.").unwrap();
    let right = t.find("The right column holds").unwrap();
    assert!(left < right, "the left column is read first:\n{t}");
}

#[test]
fn scans_are_reported_for_ocr() {
    let pages = extract(&fixture("scanned.pdf")).unwrap();
    assert_eq!(pages.len(), 1);
    assert!(pages[0].image_only);
    assert_eq!(pages[0].text(), "");
}

#[test]
fn a_small_file_may_have_bytes_before_its_header() {
    let refused_for_its_header = |bytes: &[u8]| PdfDoc::open(bytes.to_vec()).err().is_some_and(|e| e.to_string().contains("not a PDF"));
    assert!(!refused_for_its_header(b"junk\n%PDF-1.4\n%%EOF"));
    assert!(refused_for_its_header(b"junk\n%PNG"));
}

#[test]
fn links_and_page_geometry() {
    let doc = PdfDoc::open(fixture("text.pdf")).unwrap();
    let info = doc.page_info(0).unwrap();
    assert_eq!((info.width, info.height), (612.0, 792.0));
    let (x, y) = info.view_point(72.0, 720.0);
    assert!((x - 72.0).abs() < 0.01 && (y - 72.0).abs() < 0.01);
    let links = doc.page_links(0);
    assert_eq!(links.len(), 2, "{links:?}");
    assert_eq!(links[0].target, LinkTarget::Uri("https://en.wikipedia.org/wiki/Rope_(data_structure)".into()));
    assert_eq!(links[1].target, LinkTarget::Page(1));
    assert_eq!(doc.page_links(1), []);
}

#[test]
fn a_highlight_round_trips_through_the_note_and_re_anchors_after_a_re_save() {
    let v1 = extract(&fixture("text.pdf")).unwrap();
    let hit = find(&v1, "undo is cheap because subtrees").remove(0);
    let a = anchor_for(&v1[hit.page], hit.page, hit.start..hit.end, "yellow");
    assert_eq!(a.p, 1);
    assert_eq!(a.t, "undo is cheap because subtrees");
    assert_eq!(a.q.len(), 1);
    let q = a.q[0];
    assert!(q[0] > 72.0 && q[1] > 600.0 && q[2] > q[0] && q[3] > q[1], "{q:?}");

    let pdf_path = "papers/text.pdf".into();
    let note = annot::new_note(&pdf_path, &quire_pdf::sha256_hex(&fixture("text.pdf")));
    let note = annot::add(&note, &pdf_path, "h0001", &a, &a.t, "Why undo is cheap.");
    let back = annot::entries(&note);
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].anchor, a, "the anchor survives the note");

    let saved_again_with_a_new_first_line = extract(&fixture("text-v2.pdf")).unwrap();
    let b = reanchor(&back[0].anchor, &saved_again_with_a_new_first_line).expect("found again");
    assert_eq!(b.t, a.t);
    assert!(b.q[0][1] < q[1], "lower on the page now: {:?} vs {q:?}", b.q[0]);
    let note2 = annot::move_anchor(&note, &pdf_path, "h0001", &b).unwrap();
    let note2 = annot::set_pdf_sha(&note2, &quire_pdf::sha256_hex(&fixture("text-v2.pdf")));
    let e = &annot::entries(&note2)[0];
    assert_eq!(e.anchor, b);
    assert_eq!(e.comment, "Why undo is cheap.");
    let page = &saved_again_with_a_new_first_line[usize::try_from(b.p).unwrap() - 1];
    let r = find_in(&page.text(), &a.t).remove(0);
    assert_eq!(page.quads(r), b.q, "the boxes cover the quoted text on the new page");
}

#[test]
fn damaged_files_are_errors_not_crashes() {
    let mut bytes = fixture("text.pdf");
    bytes.truncate(bytes.len() / 2);
    let _result = extract(&bytes);
    assert!(PdfDoc::open(b"%PDF-1.4\n garbage".to_vec()).is_err() || extract(b"%PDF-1.4\n garbage").is_ok());
    assert!(PdfDoc::open(b"not a pdf at all".to_vec()).is_err());
}

const RELEASE_BUDGET_MS: f64 = 50.0;
const TEN_TIMES_THE_RELEASE_BUDGET_MS: f64 = 10.0 * RELEASE_BUDGET_MS;

#[test]
fn extraction_speed() {
    let bytes = fixture("cid.pdf");
    let doc = PdfDoc::open(bytes).unwrap();
    let t = std::time::Instant::now();
    for i in 0..doc.page_count() {
        doc.page_text(i).unwrap();
    }
    let per_page = t.elapsed().as_secs_f64() * 1000.0 / doc.page_count() as f64;
    assert!(per_page < TEN_TIMES_THE_RELEASE_BUDGET_MS, "{per_page:.1} ms a page");
    eprintln!("text extraction: {per_page:.1} ms a page (dev build)");
}

#[cfg(feature = "render")]
#[test]
fn renders_pages_and_survives_odd_files() {
    let doc = PdfDoc::open(fixture("text.pdf")).unwrap();
    let img = quire_pdf::render_page(&doc, 0, 1.0).unwrap();
    assert_eq!((img.width, img.height), (612, 792));
    assert_eq!(img.rgba.len(), 612 * 792 * 4);
    assert!(img.rgba.chunks(4).any(|p| p[0] < 100), "some dark text pixels");
    let scan = PdfDoc::open(fixture("scanned.pdf")).unwrap();
    assert!(quire_pdf::render_page(&scan, 0, 0.5).is_ok());
    assert!(quire_pdf::render_page(&doc, 9, 1.0).is_err(), "no such page");
}

#[cfg(feature = "render")]
fn pdf_with_media_box(media_box: &str) -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox {media_box} /Contents 4 0 R >>"),
        "<< /Length 0 >>\nstream\n\nendstream".to_string(),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).bytes());
    for o in offsets {
        out.extend(format!("{o:010} 00000 n \n").bytes());
    }
    out.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).bytes());
    out
}

#[cfg(feature = "render")]
#[test]
fn page_size_limits_hold_for_any_media_box() {
    use quire_pdf::{MAX_PIXELS, MAX_SIDE, page_scale};
    assert_eq!(page_scale(1.0, 612.0, 792.0), Some(1.0));
    for (w, h) in [(20_000.0, 20_000.0), (1.0e9, 1.0e9), (200_000.0, 200_000.0), (f32::MAX, f32::MAX), (8_000.0, 8_000.0)] {
        let s = page_scale(300.0 / 72.0, w, h).expect("a big page is scaled down, not refused");
        let (pw, ph) = (f64::from(w) * f64::from(s), f64::from(h) * f64::from(s));
        assert!(pw <= f64::from(MAX_SIDE) + 1.0 && ph <= f64::from(MAX_SIDE) + 1.0, "{w}x{h}: {pw}x{ph}");
        assert!(pw * ph <= f64::from(MAX_PIXELS) * 1.001, "{w}x{h}: {} pixels", pw * ph);
    }
    for (w, h) in [(0.0, 100.0), (100.0, 0.0), (-5.0, 10.0), (f32::NAN, 10.0), (10.0, f32::NAN), (f32::INFINITY, 10.0), (1.0e9, 0.001)] {
        assert_eq!(page_scale(1.0, w, h), None, "{w}x{h}");
    }
    assert!(page_scale(f32::NAN, 100.0, 100.0).is_some_and(f32::is_finite));
    assert!(page_scale(f32::INFINITY, 100.0, 100.0).is_some_and(|s| s <= MAX_SIDE / 100.0));
    assert!(page_scale(1.0, 0.01, 0.01).is_some_and(|s| s * 0.01 >= 0.999), "a tiny page is scaled up to a pixel a side");
}

#[cfg(feature = "render")]
const STACK_OF_AN_ORDINARY_THREAD: usize = 2 << 20;

#[cfg(feature = "render")]
#[test]
fn rendering_a_hostile_media_box_stays_small_or_fails() {
    std::thread::Builder::new()
        .stack_size(STACK_OF_AN_ORDINARY_THREAD)
        .spawn(|| {
            for mb in [
                "[0 0 20000 20000]",
                "[0 0 99999999999999999999 99999999999999999999]",
                "[0 0 0 0]",
                "[0 0 0.001 0.001]",
                "[0 0 612 0]",
                "[0 0 -5 -5]",
                "[0 0 1000000 1]",
            ] {
                let Ok(doc) = PdfDoc::open(pdf_with_media_box(mb)) else { continue };
                if let Ok(img) = quire_pdf::render_page(&doc, 0, 300.0 / 72.0) {
                    assert!(
                        u64::from(img.width) * u64::from(img.height) <= quire_pdf::MAX_PIXELS as u64,
                        "{mb}: {}x{}",
                        img.width,
                        img.height
                    );
                    assert_eq!(img.rgba.len(), img.width as usize * img.height as usize * 4, "{mb}");
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
