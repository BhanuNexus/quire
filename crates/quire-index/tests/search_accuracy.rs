// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
#![expect(clippy::tests_outside_test_module, reason = "an integration test: its tests sit at the top level")]

use quire_index::Index;
use quire_vault::NotePath;

fn index(notes: &[(&str, &str)]) -> Index {
    let mut ix = Index::new();
    for (path, text) in notes {
        ix.upsert(NotePath::new(*path), text);
    }
    ix.refresh();
    ix
}

fn found(ix: &Index, query: &str) -> Vec<String> {
    ix.search(query, 10).into_iter().map(|h| h.path.to_string()).collect()
}

#[test]
fn words_joined_by_punctuation_are_found_by_their_parts() {
    let ix = index(&[
        ("Router.md", "The Wi-Fi drops when Siobhán’s laptop is on."),
        ("Code.md", "`flush_segment` lives in Cargo.toml, next to SearchIndexWriter and mergePolicy."),
        ("Équipe.md", "L'équipe choisit l'hébergement."),
    ]);
    for (query, note) in [
        ("wifi ", "Router.md"),
        ("siobhan ", "Router.md"),
        ("segment toml ", "Code.md"),
        ("index writer policy ", "Code.md"),
        ("hebergement equipe ", "Équipe.md"),
    ] {
        assert_eq!(found(&ix, query), [note], "{query}");
    }
}

#[test]
fn words_of_a_script_without_spaces_match_as_written() {
    let ix = index(&[("旅行.md", "東京でデータベースを見た。"), ("東.md", "京都の東にある。"), ("备份.md", "每天备份数据到硬盘。")]);
    assert_eq!(found(&ix, "東京 "), ["旅行.md"]);
    assert_eq!(found(&ix, "ベース "), ["旅行.md"]);
    assert_eq!(found(&ix, "备份数据 "), ["备份.md"]);
    assert_eq!(found(&ix, "東 ").len(), 2);
}
