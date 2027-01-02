# AGENTS.md: quire-spell

Spell checking that knows Markdown. `scan.rs` finds the words worth checking, `speller.rs` decides which are wrong,
`system.rs` finds installed dictionaries, `user_dict.rs` is the personal word list. Edition: both (P5).

- `scan` knows nothing about dictionaries, and `speller` nothing about Markdown. `Speller::check` takes the word as given;
  the rules for Markdown and word shapes apply in `misspellings` and `check_document`. [review only]
- `misspellings` runs for every visible line on every frame (P9), so results are cached by line and context. `LineContext`
  is small and `Copy` so an editor can keep one per line and start from any of them. [test] `context_is_reusable_per_line`
- The cache keeps two generations of lines: a full one becomes the old one, and a hit brings a line back. A result worked
  out before the word lists changed is not stored. [test] `bounded_and_invalidated`
- A `Speller` is loaded on a background thread and shared in an `Arc`, so word lists change through `&self`.
  [test] `speller_is_send_and_sync`

## What is prose
- Not checked: front matter, code, math, URLs, domains, file names, e-mail addresses, link destinations, `[[targets]]`
  (an alias is checked), HTML tags and comments, `#tags`, `@mentions`, `^block-ids`, footnote references, callout types, and
  words with digits, underscores or capitals inside. [test] the `skips_*` tests in `tests/spell.rs`
- Front matter is where `quire_markdown::frontmatter::fences` finds it. An editor starts with `LineContext::for_document`:
  `new` can't know that a `---` first line never closes. [test] `front_matter_ends_where_the_reader_says`
- The byte-order mark comes off after the front matter check: `\u{feff}---` opens nothing.
  [test] `front_matter_only_at_top`
- A failed search for a closing `$`, `]]` or `>` also fails from every later place in the line. `NoCloserFrom` remembers it,
  which keeps a line full of unclosed ones linear. [review only]
- `$5 and $10` is prose: a closing `$` follows no space and has no digit after it. [test] `skips_inline_math`

## Dictionaries
- SCOWL's English lists have no accented words, so with an ASCII word list `café` is checked as `cafe`.
  [test] `accented_words_are_checked_without_their_accents`
- A word in a script the dictionary doesn't use is left alone. [test] `other_scripts_are_not_flagged`
- Suggestions by edits take a few milliseconds and the n-gram pass 20 to 30, so the second runs only when the first finds
  nothing. Swapped letters are the most common typo, so they rank high. [test] `suggestions_are_fast`
- Files that say Latin-1 are often UTF-8, so valid UTF-8 wins over the `SET` line; without one, Hunspell means ISO-8859-1.
  [test] `encodings`
- Linux distributions link the same dictionary under several names, so a file counts once. LibreOffice on Windows keeps
  each language in its own extension folder. [review only]
- The bundled lists' notices must be shown to people (`DICTIONARY_NOTICES`); where they come from is in
  `dictionaries/README.md`.

## The personal word list
- One word per line, sorted; lines that start with `#` are skipped when reading.
  [test] `user_dictionary_round_trip`, `speller_consults_personal_lists`
- A lowercase entry accepts any capitalisation and one with capitals only itself; both accept `'s`. [test] `case_rules`
- It is saved with `quire_vault::replace_file`, which works on Windows while another program has the file open. [review only]
