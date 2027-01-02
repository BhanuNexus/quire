# AGENTS.md: quire-canvas

JSON Canvas files, ink sketches and Excalidraw drawings: the models, their file forms, geometry and edits. No UI toolkit,
no disk. Edition: both (P5). Design: `docs/design/0.9.md` §G.1 and `docs/design/0.13-excalidraw.md`.

Formats: `docs/formats/canvas.md` (`model`, `ops`, `ink`) and `docs/formats/excalidraw.md` (`excalidraw` reads a drawing as
a picture, `drawing` edits it, `ojson` is the JSON underneath). A change to either form changes its page too.

## Every file (P1)
- Keep what Quire doesn't know: unknown keys, node types, element types and SVG elements are written back.
  [test] `research_canvas_reads_every_kind`, `an_edit_changes_only_that_element_and_keeps_unknown_fields_and_types`
- A file comes from another device or an agent: JSON nested too deep is an error, never a stack overflow.
  [test] `tests/deep_json.rs`
- Coordinates are canvas units and y grows downwards.

## `model`, `ops`
- The canonical form has one node or edge per line, so diff, merge, sync and proposals that work on lines work on nodes.
  [test] `obsidian_fixtures_round_trip`
- `new_id` advances the seed it is given: a test passes a fixed one, the app one from the clock. Pass the same seed for
  several ids.

## `geom`
- A group is hit on its label bar, or on its body where no child is, so nodes inside it stay clickable. The label sits
  above the group's top edge, as in Obsidian. [review only]

## `ink`
- The points are the stroke; the outline in the SVG is there for other apps. [review only]

## `ojson`
- Numbers keep their text and keys their order. `Doc::write_keeping` also keeps the text of each root member, and each
  item of a root array, that didn't change, whatever tool wrote it. [test] `unchanged_parts_keep_their_text`
- A Rust `String` can't hold a lone UTF-16 surrogate, so one is read as U+FFFD. It is lost only when its own element is
  edited. [test] `refuses_bad_json_and_deep_nesting`, `crlf_and_json_other_tools_wrote_are_kept`

## `excalidraw`
- A drawing is drawn each time a note that embeds it is shown, so `limits` applies before the work: unpacking stops at the
  limit. `MAX_TEXT` is in bytes and `MAX_UNPACKED` in UTF-16 units. [test] `a_compressed_drawing_bomb_is_too_large_to_show`
- LZ-string dictionary entries point to the entry they extend. Copying each one made memory grow quadratically.
- A code may name the entry that is pushed right after it: the previous word and its own first unit again.
  [test] `lz_unpacks_whatever_lz_string_packs`
- Shapes are drawn with straight lines and flat fills, without Excalidraw's hand-drawn wobble. A web page in a drawing is a
  box with its address; it is never loaded (P6). [review only]

## `drawing`
- `parse_note` looks from the end: the drawing is the last fenced block, under a `## Drawing` heading. Text above it, or in
  the drawing, can hold the same lines. [test] `texts_with_heading_lines_are_a_fixed_point`
- Only the plugin's three titles start a section, and links and files only after the last ` ^id` of a text in the drawing.
  [test] `texts_with_heading_lines_are_a_fixed_point`
- Every change to an element goes through `Drawing::edit` or `Cx::bump`, as in Excalidraw's `mutateElement`.
  [test] `edits_follow_excalidraws_rules`
- An id of 8 is a text in a note: the `^id` is a block reference, which Obsidian allows only letters and digits in.
  [test] `edits_follow_excalidraws_rules`
- A straight arrow bound at both ends aims at the other shape's centre, so it doesn't drift as the shapes move.
  [review only]
- `History::cancel` goes back without a redo step, for an edit that came to nothing (an empty new text).
