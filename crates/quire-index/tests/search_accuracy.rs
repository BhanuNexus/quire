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

const INFRA: &[(&str, &str)] = &[
    ("Cluster.md", "# Cluster\n\nCertificates rotate every ninety days on the cluster."),
    ("Chain.md", "# Chain\n\nReplace the chain of the bicycle when it is worn."),
    ("Notebook.md", "# Notebook app\n\nHandwriting on a tablet."),
    ("Übersetzung.md", "# Plan\n\nDanach folgen die Übersetzungen."),
    ("여행.md", "부산에서 사흘 동안 머문다."),
];

#[test]
fn other_forms_of_a_word_are_found_below_the_form_as_written() {
    let ix = index(INFRA);
    for (query, note) in [
        ("rotating certificate ", "Cluster.md"),
        ("replacing chains ", "Chain.md"),
        ("übersetzung folgen ", "Übersetzung.md"),
        ("부산 사흘 ", "여행.md"),
    ] {
        assert_eq!(found(&ix, query), [note], "{query}");
    }
    let forms = index(&[("A.md", "baking bread"), ("B.md", "bake bread")]);
    assert_eq!(found(&forms, "bake "), ["B.md", "A.md"]);
    assert_eq!(found(&forms, "baking "), ["A.md", "B.md"]);
}

#[test]
fn a_misspelled_or_split_word_still_finds_its_note() {
    let ix = index(INFRA);
    assert_eq!(found(&ix, "certifcates"), ["Cluster.md"]);
    assert_eq!(found(&ix, "bycicle chain "), ["Chain.md"]);
    assert_eq!(found(&ix, "note book "), ["Notebook.md"]);
    assert_eq!(found(&ix, "zeppelin"), [] as [&str; 0]);
    let hit = ix.search("certifcates", 1).remove(0);
    assert_eq!(hit.highlights.iter().map(|r| &hit.snippet[r.clone()]).collect::<Vec<_>>(), ["Certificate"]);
}

#[test]
fn a_question_finds_the_note_with_most_of_its_rare_words() {
    let ix = index(INFRA);
    assert_eq!(found(&ix, "how often do the certificates rotate on the new cluster?"), ["Cluster.md"]);
    assert_eq!(found(&ix, "how do I bake sourdough bread?"), [] as [&str; 0]);
    assert_eq!(found(&ix, "zebra certificates"), [] as [&str; 0]);
}
