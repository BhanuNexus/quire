# AGENTS.md: quire-typeset

Math, Mermaid diagrams and PDF export in pure Rust: no JavaScript engine, no network and no external program.
Edition: full only. Lite builds without this crate.

- `math.rs`: LaTeX to Typst math with `mitex`, laid out by Typst, exported as SVG.
- `diagram.rs`: Mermaid to SVG with `mermaid-rs-renderer`.
- `markdown.rs`: a note to Typst markup to PDF. `pdf-preamble.typ` is the page style; the generated document defines
  `quire-paper` and `quire-title` before it and appends the note after it.

## Note text is never code (P7)
- Text from a note is escaped for Typst markup or passed as a Typst string literal. Nothing a person typed is read as
  Typst syntax. [test] `escaped_text_comes_out_literally_and_runs_nothing`, `every_punctuation_character_is_escaped`
- A converted formula is run by `eval` in math mode, where `#` starts code, so every `#` from the note is escaped. The only
  bare ones are calls `mitex` writes. This keeps a note from giving its own CSL file to `#bibliography(style: bytes(..))`
  and so to `quick-xml` (RUSTSEC-2026-0194, RUSTSEC-2026-0195). [test] `formula_text_never_becomes_typst_code`
- `\iftypst` passes raw Typst through, so it is refused. Commands and environments for running text are refused too: they
  mean nothing in a formula, and some crash `mitex`. [test] `sanitize_strips_labels_and_rejects_text_mode`
- A bibliography names one of `BIB_STYLES`; any other style becomes `apa`. [review only]
- `TypesetWorld` holds the embedded fonts and the files given to it. It reads no packages and no disk (only the two
  fallback fonts in `world.rs`, the same the desktop app uses). [review only]

## Failures
- Release builds unwind, so `catch_unwind` turns a panic in a dependency into one missing picture. It can't catch a stack overflow.
  [test] the `panics_so_far` tests in `tests/typeset.rs`
- Each formula, diagram and image is checked on its own first. A bad one is shown as its source and the rest of the PDF is
  made. If Typst can't read the bibliography, the citations are written as text. [test] `missing_and_broken_images_still_compile`
- The text of a `TypesetError` is shown to the person, for example under a broken formula. Keep it short. [review only]

## Markdown to PDF
- Callouts are found here, the Obsidian way (`> [!type] Title`), so pulldown-cmark's GitHub alerts stay off.
- A paragraph id (` ^id`) isn't for print: it becomes an invisible anchor. A link inside the note is a link in the PDF and a
  link to another note is text, never a link that goes nowhere.
  [test] `links_inside_the_note_work_in_the_pdf_and_links_to_other_notes_are_text`
- Typst refuses a label that occurs twice, so an anchor is written once. [review only]
- Heading slugs must equal `quire_markdown::outline::slugify`'s. [review only]
- `cite_placeholder` uses private-use characters because they survive escaping.
- A `title` in the front matter wins over `PdfOptions::title`. [test] `front_matter_titles`

## Typst files
- `mitex-defs.typ` defines the names `mitex` emits that Typst's math lacks. It does the job of the `@preview/mitex` package,
  written from scratch so nothing comes from the package registry.
- `mitex` 0.2 emits symbol names that Typst 0.14 and 0.15 renamed; `math.rs` lists them. A name also covers the longer names
  it starts (`sect` covers `sect.big`). [test] `renames_follow_typst_symbols`
- `set` is a Typst keyword, so `\set` is defined as `set-braces` and `mitex.typ` gives it its name.
- The math font has no bold or italic text faces, so `\textbf` and `\textit` use Inter.
- Math is scaled to 1.1em because the math font's x-height is smaller than Inter's.
- A task item hangs its checkbox into the list's indent, so text, wrapped lines and nested lists line up after it.

## Fonts
- The fonts are `static`, not `const`: a `const` byte string is copied into every crate that uses it, which put each font in
  the full edition twice (2.3 MB). The desktop app takes them from here. [review only]
- Inter, JetBrains Mono NL and STIX Two Math 2.13 are under the SIL OFL 1.1. `STIX_TWO_MATH_LICENSE` is shown to people.
