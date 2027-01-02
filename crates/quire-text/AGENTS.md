# AGENTS.md: quire-text

The text model: buffer, edits, undo, selections, merge and Vim keys. No files, no UI, no Markdown; no other workspace crate.
Every position is a char index (a Unicode scalar value), as `ropey` and UI toolkits count, not a byte. Lines and columns
are zero based, and a column counts chars.

## Invariants
- All text changes go through a `Transaction`. It can be inverted, so undo needs no snapshots, and it would map onto CRDT
  operations. [test] `apply_and_invert_round_trip`
- The changes of a transaction are in the coordinates of the document before it, and must not overlap. `invert` and
  `line_deltas` also take the buffer as it was before.
- `line_deltas` come back to front, so a per-line table can be spliced in that order without shifting indexes.
  [test] `line_deltas_describe_structure_changes`

### `history`
- Undo then typing keeps the abandoned branch, and `switch_branch` picks the one `redo` follows.
  [test] `branches_survive_undo_then_edit`
- Edits of one kind in quick succession are one step. `EditKind::Other` (paste, smart edits) never merges, and `seal`
  ends a step. [test] `coalesces_fast_typing_and_undoes_as_one`, `pause_starts_new_step`

### `multi`
- An edit at many cursors is one `Transaction`, so one undo step. Selections that overlap or share a caret merge, and
  keep the direction of the first.
- `replace_each` gives each selection its own text, or all of them the first when the numbers differ.

### `merge` (rules for notes, not source code)
- Changes to different lines combine, and the same change on both sides applies once. Lines both sides add at one place are
  both kept, mine first: notes are appended to on two devices. Anything else on the same lines is a conflict, written
  with markers so nothing is lost. [test] `both_appending_keeps_both_mine_first`, `conflicts_never_lose_either_side`
- `merge3_regions` has the same rules. Two additions at one place are a `Mine` then a `Theirs`, both with an empty `base`.
  The lines of a side joined rebuild that side exactly. [test] `regions_rebuild_both_sides`
- With no ancestor, `merge2` keeps a line only one side has: it may be a deletion, but keeping it loses no text.
  [test] `ancestor_helpers`
- `line_changes` is cut down to the chars that differ, so caret, selection, folds and undo survive a background write, such
  as a timer's. [test] `line_changes_keep_selections_in_changed_lines`

### `diff`
- The only user of `similar`: its functions are generic, so each crate that calls them compiles a copy of every algorithm.
  Items become numbers and only Myers is compiled. The result is that of `TextDiff::from_lines`.
  [test] `a_line_diff_is_the_one_similar_makes_on_random_texts_of_every_size_it_treats_differently`

## `vim` (design: `docs/design/0.9.md` §F.1)
- `VimState` is a pure state machine: the same keys on the same buffer give the same `Outcome`, and it never edits the
  document. A command gives at most one `Transaction`, so it is one undo step.
- Typing in Insert mode is the editor's: such keys come back not `consumed`, and it reports the text to `typed` for a
  macro being recorded. `Group::Begin` and `Group::End` bound the session the editor makes one undo step.
  [test] `insert_sessions_are_one_undo_step`
- Set `Outcome::before` before the edit: it is where undo puts the cursor. `extra` is `Some(vec![])` to clear the other
  selections and `None` to leave them.
- After `paste_clipboard` the editor reads the clipboard and calls `put_clipboard`. `Ex` is what the editor must do itself.
- `Host` has what the text alone can't tell: display rows, search, page size, and `:s` inside a macro. Its defaults are literal.
- After undo the cursor goes to the first changed line, in the column it had if that is the line it was on, else to the
  first non-blank (`undo_cursor`). `diff_span` is `(start, end in a, end in b)` and compares whole chunks for speed.
  [test] `diff_span_matches_a_char_by_char_diff`
- Not supported: a vimrc. `:noh` does nothing, as matches are not highlighted.

### The table
- `testdata/vim/cases.tsv` is what Vim 9.1 did, and `record.py` writes it. Never edit it by hand: add to `cases.in` and run
  `python3 crates/quire-text/testdata/vim/record.py`. Where Quire differs on purpose, a third column in `cases.in` is the
  result, with the reason in a `#` line above it. There are none now. [test] `the_vim_table`

### Motions and the parser
- The parser runs again on all pending keys after each key, so nothing is hidden between keys. Counts are capped so
  `99999999x` can't stall the editor. [test] `counts_are_capped_and_nonsense_is_dropped`
- A line's end is the index of its break, or the buffer's length, and plays Vim's NUL: word motions see a blank, operators
  reach it, and the Normal-mode cursor never rests on it. [test] `a_mouse_selection_is_visual_mode`
- An exclusive motion that ends in column 0 of a later line stops at the end of the line before, and takes whole lines if
  it starts in the indent. These oddities are Vim's, and the table has most: `cw` stops at the word's end, `;` and `,` make
  `t` skip the match beside the cursor, `2dd` on the last line does nothing, and `i(` outside a pair takes the next one.

### Blocks, macros, marks
- Block columns are display columns: a tab reaches the next stop and CJK takes two. A char the edge cuts becomes spaces.
  [test] `columns_count_tabs_and_wide_chars`
- A macro is text in its register, as in Vim: Escape is `^[`, Enter `^M`, and keys with no character are private-use ones.
  So `"ap` shows it and an edited one runs. [test] `keys_round_trip_through_register_text`
- A run works on a copy, stops at the first command that fails, and becomes one edit. Nesting and keys are limited.
  [test] `a_macro_run_is_one_undo_step`, `a_runaway_macro_stops`
- A mark is a line and a column. It moves with its line and goes when the line is deleted; edits in the line leave the
  column. `` `. `` stays near the edit. The editor swaps marks when the note changes (`swap_marks`), and `Marks::list`
  holds the ones kept between sessions. [test] `marks_follow_their_lines`, `marks_travel_with_their_note`
