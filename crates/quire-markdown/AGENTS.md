# AGENTS.md: quire-markdown

What Markdown text means, and the edits that change it: no files, no UI, no clock. Callers pass a note's text and write what comes back.
Ranges are bytes of the source. `editing`, `format` and `table` edit a `quire_text::Buffer` and count chars.
Syntax people write is in `docs/formats/` (`links`, `tasks`, `srs`, `comments`, `citations`, `lint-format`): change both together.

## Invariants
- An edit changes the bytes it is for and no others (P1). [test] `random_path_edits_keep_every_byte_outside_the_edit`,
  `set_field_changes_only_its_field`, `toggles_only_add_or_remove_markup`
- Every module parses with the same `options()`, and with `parse_source`, which blanks merge-conflict marker lines to
  the same length, so they are no setext heading or quote and offsets stay valid. The linter reads the raw text.
- `extract` parses a note once; `Outliner` and `Verbatim` listen to that parse. A second and third parse were 16% of indexing.
- Any text, however hostile, returns in time proportional to its size. `Cursor`, `Overlap` and `Reader` only move forward for
  this (`docs/design/0.14-index-startup.md` §3.7). [test] `perf_tests.rs` counts work, not time, so it can't flake
- `Overlap::hits` needs a non-empty `from..to`: a blank line has no bytes, so callers skip it or ask about one byte.

### `frontmatter`
- `fences` alone says where front matter is; every crate asks it. The first line is exactly `---`: a byte-order mark, a
  space or a blank line before it, or anything after it, means none. The first later line that is `---` or `...`, trailing
  white space aside, closes it; an indented or longer line does not. Never closed: it is all body. [test] `tests/fences.rs`.
  Its cases are shared: add one to `tests/fences/cases.rs`, not in one crate. Its `at_3f33a14` is the record of v0.13.2.
- The reader is lenient and small on purpose. What it can't take apart (a list of maps, maps over 64 deep) stays text.
- Writing inside such a value is `Refused`, since writing it back from what was read would lose text. Replacing, renaming
  or removing it whole is allowed. [test] `every_writer_keeps_capped_entries_byte_identical`
- Of a key written twice the last one counts, for reading and writing. Code that must fail safe (any `trust: untrusted`
  wins) uses `fields_in_order`.
- A value with a control character or a line break, Unicode's included, is written double-quoted on one line, so it can't
  end the block or start a field. Edge spaces are quoted, or YAML drops them. [test] `review_multiline_value_round_trips`
- `yaml-rust2` limits flow nesting but not block nesting, and its stack overflow aborts the app. `yaml_depth_ok` runs
  first, without recursion, and may refuse an odd block scalar: refusing is the safe side.
  [test] `deep_yaml_reaches_no_recursive_parser`

### `fields` (typed links)
- A quote opens only where a scalar starts, so the apostrophe in `Bob's` opens nothing. `''` is a quote inside single quotes.
- `try_add_link` refuses what it can't extend without rewriting, and any result that stops being valid YAML.

### `format` (toolbar toggles) and `editing`
- The parser decides which markers pair; pairing by hand unwrapped stars in code, math and `2*3`.
  [test] `emphasis_skips_code_math_and_literal_stars`
- Italic is `_`, except beside a letter, digit or `_`, where only `*` is emphasis. Emphasis can't cross paragraphs, so
  several lines are wrapped one by one.
- A fence line holds only the fence and an info string. `$$a$$ is the sum` is text.
  [test] `a_line_that_starts_with_a_fence_is_text`
- Two carets in one word make one change: `Plan` takes the first of changes that overlap.
- `editing` returns `None` when it does not apply, and the editor then does its default.

### `linter`
- After each rule `signature` compares what the parser reads before and after. A rule that changed more than white space
  and markup is undone and named in `Outcome::reverted`, which is a bug to report. Running twice is running once.
  [test] `no_rule_needs_the_safety_net`, `tidy_is_idempotent` in `tests/props.rs`. Known: `trailing-spaces` is reverted for a
  code span that crosses a line (`docs/design/0.14-health-fm.md`).
- `---  ` opens no front matter, and trimming it would make some. [test] `a_fence_with_trailing_spaces_is_not_trimmed_into_front_matter`
- A metadata block in the middle of a note can make code look like text, so such a note is left alone.
- Front matter is worked on as text and then compared by a real YAML parser. Anchors must come before their aliases, so keys
  are not sorted when there are any.
- `Options::date_format` is the caller's to apply, since there is no clock here.

### Other modules
- `render::to_html` passes a note's own HTML through: clean it (`quire_app::sanitize::note_html`) before a browser opens it.
- `comment::find_all` also finds comments in code. Callers that care check `verbatim_ranges`.
- `callout`: `fold` is `Some(true)` for `+` (open) and `Some(false)` for `-` (shut). Kinds are Obsidian's, and `ai`, Quire's
  own, marks text an AI wrote. An unknown kind looks like a note.
- `Task::priority` is 0 (highest) to 4 (lowest) as in Obsidian Tasks; `None` is normal and sorts between 2 and 3.
- `cite` follows Pandoc's keys; a citation with an unknown key stays as written.
- `blocks::highlight_window` exists because a 10 MB note takes about 400 ms to highlight whole. It widens the window to a
  blank line or a whole fenced block, so the styles match a full run. [test] `window_matches_full_highlight`

## Tests
- `mod old` and `callout::oracle` hold the slower code the forward-only readers replaced. They are the oracle: don't
  tidy, share or fix them together with the code they check.
- In the `fields` reader tables, the first word of a row is the code mutant that row catches.
- cargo-mutants: `<` to `<=` in `Cursor::wikilink_at` is equivalent, as `\n` and `]` are never the same byte.
- `PROPTEST_CASES` only raises the number of cases. `tests/props.proptest-regressions` is committed, so found cases replay.
