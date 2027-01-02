// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

#![expect(clippy::tests_outside_test_module, reason = "an integration test: its test sits at the top level")]

use quire_index::NoteRecord;
use quire_index::chunk::chunk_note;
use quire_index::store::DERIVE_VERSION;
use quire_vault::NotePath;

const GOLDEN: (u32, u64) = (2, 13_120_708_438_010_390_196);

fn fnv(h: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(h, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

#[test]
fn derive_version_matches_what_is_derived() {
    let corpus = include_str!("fixtures/derive-corpus.md");
    let notes: Vec<&str> = corpus.split("\n<!-- next note -->\n").collect();
    assert_eq!(notes.len(), 103);
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for (i, src) in notes.iter().enumerate() {
        let path = NotePath::new(format!("Folder {}/Note {i}.md", i % 7));
        let rec = NoteRecord::from_source(path.clone(), src);
        let prose = format!("{:?}", rec.plain.text(src));
        h = fnv(h, format!("{rec:?}").replace(&format!("{:?}", rec.plain), &prose).as_bytes());
        h = fnv(h, format!("{:?}", chunk_note(&path, src)).as_bytes());
    }
    assert_eq!(
        (DERIVE_VERSION, h),
        GOLDEN,
        "what the index derives from a note changed: bump `DERIVE_VERSION` (crates/quire-index/src/store.rs) and set this hash"
    );
}
