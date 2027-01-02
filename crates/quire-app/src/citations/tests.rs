// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::write::bib_value;
use super::*;

const BIB: &str = r"% My library
@string{sm = {Scientific Memoirs}}

@article{ada,
  author = {Lovelace, Ada and Babbage, Charles},
  title = {Notes on the {Analytical Engine}},
  journal = sm,
  year = {1843},
  volume = {3},
  pages = {666--731},
  file = {Full Text:papers/notes.pdf:application/pdf},
  abstract = {On the {Engine}.},
}

@book{knuth1,
  author = {Donald E. Knuth},
  title = {The Art of Computer Programming},
  publisher = {Addison-Wesley},
  date = {1968-01-01},
}

@book{knuth2,
  author = {Knuth, Donald E.},
  title = {Literate Programming},
  year = 1968,
}
";

#[test]
fn reads_bibtex_and_formats_author_date() {
    let refs = parse_bibtex(BIB).unwrap();
    assert_eq!(refs.len(), 3);
    let lib = Library::new(refs, Vec::new(), Vec::new());
    let ada = lib.get("ada").unwrap();
    assert_eq!(ada.container, "Scientific Memoirs", "@string macros resolve");
    assert_eq!(ada.title, "Notes on the Analytical Engine");
    assert_eq!(ada.pdf_name().as_deref(), Some("notes.pdf"));
    assert_eq!(lib.authors("ada"), "Lovelace and Babbage");
    assert_eq!((lib.year("knuth1"), lib.year("knuth2")), ("1968b".into(), "1968a".into()), "same author and year: a, b by title");
    assert_eq!(
        lib.reference("ada"),
        "Lovelace, Ada, and Charles Babbage. 1843. “Notes on the Analytical Engine.” *Scientific Memoirs* 3: 666–731."
    );
    assert_eq!(lib.reference("knuth1"), "Knuth, Donald E. 1968b. *The Art of Computer Programming*. Addison-Wesley.");
    let out = cite::render("See [@ada, p. 670] and @knuth1.\n", &lib);
    assert!(
        out.starts_with("See (Lovelace and Babbage 1843, p. 670) and Knuth (1968b).\n\n## References\n\nKnuth, Donald E. 1968b."),
        "{out}"
    );
    assert_eq!(lib.search("knuth literate", 5)[0].key, "knuth2");
    assert_eq!(lib.search("ad", 5)[0].key, "ada");
    assert!(parse_bibtex("@article{broken, title = {x").is_err());
}

#[test]
fn reads_csl_json() {
    let json = r#"[{"id":"turing1936","type":"article-journal","title":"On Computable Numbers","author":[{"family":"Turing","given":"Alan"}],
        "container-title":"Proceedings of the London Mathematical Society","issued":{"date-parts":[[1936,11]]},"volume":"s2-42","issue":"1","page":"230-265","DOI":"10.1112/plms/s2-42.1.230"},
        {"id":"w3c","type":"webpage","title":"HTML","author":[{"literal":"W3C"}],"URL":"https://html.spec.whatwg.org"}]"#;
    let refs = parse_any(json).unwrap();
    assert_eq!(refs.len(), 2);
    assert_eq!((refs[0].kind.as_str(), refs[0].year.as_str(), refs[0].issue.as_str()), ("article", "1936", "1"));
    assert_eq!(refs[1].authors[0].family, "W3C");
    let lib = Library::new(refs, Vec::new(), Vec::new());
    assert!(lib.reference("turing1936").ends_with("<https://doi.org/10.1112/plms/s2-42.1.230>."), "{}", lib.reference("turing1936"));
    assert_eq!(lib.year("w3c"), "n.d.");
    assert!(parse_any("[{\"title\":\"no id\"}]").is_err());
}

#[test]
fn imports_merge_by_key_after_a_dry_run() {
    let incoming = parse_any(
        r#"[{"id":"ada","type":"article-journal","title":"Notes on the Analytical Engine, revised","author":[{"family":"Lovelace","given":"Ada"}],"issued":{"date-parts":[[1843]]}},
            {"id":"new1","type":"book","title":"New Book","author":[{"family":"Hopper","given":"Grace"}],"issued":{"date-parts":[[1952]]}}]"#,
    )
    .unwrap();
    let plan = plan_import(BIB, incoming).unwrap();
    assert_eq!(plan.summary(), "1 new, 1 updated, 0 already there");
    let out = apply_import(BIB, &plan);
    assert!(out.starts_with("% My library\n@string{sm = {Scientific Memoirs}}\n"), "everything else stays");
    let back = parse_bibtex(&out).unwrap();
    assert_eq!(back.len(), 4);
    let ada = back.iter().find(|r| r.key == "ada").unwrap();
    assert_eq!(ada.title, "Notes on the Analytical Engine, revised");
    assert_eq!(ada.pdf_name().as_deref(), Some("notes.pdf"), "the file link is kept");
    assert!(out.contains("@book{knuth1,\n  author = {Donald E. Knuth}"), "untouched entries keep their text");
    assert!(out.contains("  abstract = {On the {Engine}.},\n}"), "fields Quire doesn't read stay: {out}");
    assert_eq!(ada.volume, "3", "what the import leaves out stays");
    let bib = "@book{new2, author = {Liskov, Barbara}, title = {Abstraction}, year = {1986}, isbn = {0-262-12112-3}}";
    let mut plan = plan_import(&out, parse_any(bib).unwrap()).unwrap();
    plan.extras = other_fields(bib);
    let out2 = apply_import(&out, &plan);
    assert!(out2.contains("  isbn = {0-262-12112-3},\n}"), "{out2}");
    let again = plan_import(&out, parse_bibtex(&out).unwrap()).unwrap();
    assert!(again.is_empty(), "importing the same again changes nothing: {}", again.summary());
    assert_eq!(bib_spans(BIB).iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["ada", "knuth1", "knuth2"]);
}

#[test]
fn an_import_rewrites_only_the_fields_that_changed() {
    let lib = "@incollection{k1,
  author = {{World Health Organization}},
  title = {The {DNA} of things},
  booktitle = {Proceedings},
  series = {Lecture Notes},
  date = {2020-05-17},
  school = {MIT},
  note = {keep me},
}
";
    let csl = r#"[{"id":"k1","type":"chapter","title":"The DNA of things, 2nd","author":[{"literal":"World Health Organization"}],
        "container-title":"Proceedings","issued":{"date-parts":[[2020]]},"publisher":"MIT","page":"1-9"}]"#;
    let plan = plan_import(lib, parse_any(csl).unwrap()).unwrap();
    assert_eq!(plan.updated.len(), 1, "{}", plan.summary());
    let out = apply_import(lib, &plan);
    for kept in [
        "  series = {Lecture Notes},",
        "  date = {2020-05-17},",
        "  school = {MIT},",
        "  note = {keep me}",
        "author = {{World Health Organization}}",
    ] {
        assert!(out.contains(kept), "{kept} in {out}");
    }
    assert!(out.contains("  title = {The DNA of things, 2nd},"), "{out}");
    assert!(out.contains("  pages = {1-9}"), "{out}");
    let back = parse_bibtex(&out).unwrap();
    assert_eq!(back[0].authors, [Name { family: "World Health Organization".into(), given: String::new() }]);
    let mut newer = back[0].clone();
    newer.year = "2021".into();
    newer.authors = vec![Name { family: "United Nations".into(), given: String::new() }];
    let plan = plan_import(&out, vec![newer.clone()]).unwrap();
    let out2 = apply_import(&out, &plan);
    assert!(out2.contains("  date = {2021-05-17},") && out2.contains("author = {{United Nations}}"), "{out2}");
    assert_eq!(parse_bibtex(&out2).unwrap()[0].authors, newer.authors);
    newer.key = "k2".into();
    let added = to_bibtex(&newer);
    assert!(added.contains("author = {{United Nations}}"), "{added}");
}

#[test]
fn braces_stay_when_they_balance_and_all_go_when_they_dont() {
    assert_eq!(bib_value("The {DNA}"), "The {DNA}");
    assert_eq!(bib_value("odd } brace"), "odd  brace");
}

#[test]
fn prefs_name_files_and_styles() {
    let p: CitationPrefs =
        toml::from_str("library = [\"refs/a.bib\", \"b.bib\"]\nstyle = \"ieee\"\nwatch = \"~/Zotero/lib.bib\"\nkeep = 1").unwrap();
    assert_eq!(p.library.list(), ["refs/a.bib", "b.bib"]);
    assert_eq!(p.style(), "ieee");
    assert_eq!(p.import_target().as_str(), "refs/a.bib");
    assert!(p.other.contains_key("keep"));
    let d = CitationPrefs::default();
    assert_eq!((d.style(), d.import_target().as_str()), ("apa", "references.bib"));
    let v = Vault::in_memory(&[("references.bib", BIB)]);
    assert_eq!(d.library_files(&v).len(), 1);
    assert_eq!(read_library(&v, &d).refs.len(), 3);
    assert!(render_with_vault(&v, "[@ada]").contains("## References"));
}

#[cfg(feature = "typeset")]
#[test]
fn the_pdf_export_has_citations_and_a_reference_list() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("references.bib"), BIB).unwrap();
    std::fs::create_dir_all(dir.path().join(".quire/shared")).unwrap();
    std::fs::write(dir.path().join(".quire/shared/vault.toml"), "format = 1\n[citations]\nstyle = \"chicago-author-date\"\n").unwrap();
    let v = Vault::open_local(dir.path()).unwrap();
    let note = "# Engines\n\nAs [@ada, p. 670] showed, and @knuth2 later. Unknown [@nobody] stays. `[@ada]` in code too.\n";
    let (md, bib) = for_pdf(&v, note);
    let bib = bib.unwrap();
    assert_eq!(bib.cites.len(), 2);
    assert_eq!(bib.style, "chicago-author-date");
    assert!(bib.bibtex.starts_with("@article{ada,") && bib.bibtex.contains("@book{knuth2,"));
    assert!(md.contains("[@nobody]") && md.contains("`[@ada]`"));
    let out = NotePath::new("Exports/Engines.pdf");
    let path = crate::export_pdf::export_pdf(&v, "Engines", note, &out).unwrap();
    let pages = quire_pdf::text::extract(&std::fs::read(path).unwrap()).unwrap();
    let text: String = pages.iter().map(quire_pdf::PageText::text).collect::<Vec<_>>().join("\n");
    assert!(text.contains("References"), "{text}");
    assert!(text.contains("Lovelace") && text.contains("1843"), "{text}");
    assert!(text.contains("Literate Programming"), "{text}");
    std::fs::write(dir.path().join("references.bib"), "@article{ada, title = {Notes}, author = {Lovelace, Ada}, year = {18x3}}\n").unwrap();
    let path = crate::export_pdf::export_pdf(&v, "Engines", "Cited [@ada].", &out).unwrap();
    assert!(std::fs::read(path).unwrap().starts_with(b"%PDF-"), "a bibliography Typst can't read still gives a PDF");
}

#[test]
fn bibtex_nested_100000_deep_does_not_overflow_the_stack() {
    let n = 100_000;
    let texts = vec![
        format!("@article{{k, title = {}x{}}}", "{".repeat(n), "}".repeat(n)),
        format!("@article{{k, title = {}", "{".repeat(n)),
        format!("@article{{k, title = {}x{}}}", "{\\textbf{".repeat(n / 8), "}}".repeat(n / 8)),
        format!("@article{{k, title = {}x}}", "\"{".repeat(n / 2)),
    ];
    std::thread::Builder::new()
        .spawn(move || {
            for t in texts {
                assert!(parse_bibtex(&t).is_err());
                assert!(other_fields(&t).is_empty());
            }
            assert!(parse_bibtex("@article{k, title = {A {B {C}} d}, author = {Xx, Y}}").is_ok());
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn a_library_that_cant_be_read_gets_no_import() {
    let broken = "@article{ada,\n  title = {Notes\n}\n@book{knuth1, title = {TAOCP}}\n";
    let incoming = parse_any("@book{knuth1, title = {Another title}}").unwrap();
    assert!(plan_import(broken, incoming.clone()).is_err(), "not a plan for an empty library");
    let (_, vault) = crate::test_storage::Interfering::vault(&[("Library.bib", broken)]);
    let mut ws = Workspace::new(crate::Settings::default());
    ws.attach_vault(vault);
    let target = NotePath::new("Library.bib");
    let why = import_now(&mut ws, &target, &incoming, &HashMap::new()).unwrap_err();
    assert!(why.contains("Library.bib") && why.contains("Nothing was imported"), "{why}");
    assert_eq!(ws.vault().unwrap().read(&target).unwrap(), broken);
}

#[test]
fn a_reference_saved_during_an_import_stays() {
    for before in [Some("@book{one, title = {One}}\n"), None] {
        let files: Vec<(&str, &str)> = before.map(|t| ("Library.bib", t)).into_iter().collect();
        let (storage, vault) = crate::test_storage::Interfering::vault(&files);
        let mut ws = Workspace::new(crate::Settings::default());
        ws.attach_vault(vault);
        storage.another_program_saves_before_the_next_write("Library.bib", "@book{two, title = {Two}}\n");
        let target = NotePath::new("Library.bib");
        import_now(&mut ws, &target, &parse_any("@book{three, title = {Three}}").unwrap(), &HashMap::new()).unwrap();
        let after = ws.vault().unwrap().read(&target).unwrap();
        assert!(after.contains("{Two}") && after.contains("{Three}"), "{after}");
    }
}
