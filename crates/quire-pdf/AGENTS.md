# AGENTS.md: quire-pdf

PDF text with positions for search and highlights (`text`, both editions), page images (`render`, the full edition only,
through the desktop's `typeset` feature), and annotations kept in a Markdown note beside the PDF (`annot`).
Depends on: quire-base, quire-markdown, quire-vault. Design: `docs/design/0.9.md` §G.2.

## Invariants
- Everything that runs the PDF interpreter goes through `text::guard`, which turns a panic into an error: an odd PDF never
  crashes Quire. [test] `damaged_files_are_errors_not_crashes`, `renders_pages_and_survives_odd_files`
- A page's size comes from the file (`/MediaBox`), so it is never trusted: `page_scale` keeps an image within `MAX_SIDE` a
  side and `MAX_PIXELS` in all (160 MB of RGBA), and refuses a page with no usable size.
  [test] `page_size_limits_hold_for_any_media_box`, `rendering_a_hostile_media_box_stays_small_or_fails`
- Only http, https and mailto links leave a page. [review only]
- An edit of an annotation note changes only the entry it is about (P1). Format: `docs/formats/pdf-annotations.md`.
  [test] `highlights_are_added_edited_moved_and_removed_in_place`
- Pages are 0-based in the API (`Hit`, `LinkTarget::Page`, `page_text`) and 1-based in what is saved (`PdfAnchor::p`,
  `#page=`).

## Coordinates and text
- A `Quad` is in PDF user space: points, origin bottom-left. `PageInfo` has the size after rotation, and `to_view` maps to the
  displayed page: origin top-left, y down. [test] `page_info_maps_both_ways`
- `PageText::chars` has one box for each character of `PageText::text`; the `\n` between lines has an empty one.
  [test] `born_digital_pages_match_their_gold_text`
- Lines are rebuilt in content order. Spaces come from the gaps between glyphs, not from the file's space characters.
  [test] `rebuilds_lines_with_spaces_from_gaps`, `reading_order_and_spaces`
- `find::fold` keeps one character for each source character, so a match maps back to its boxes. It ignores case and treats
  any white space as one space. [test] `finds_across_line_breaks_ignoring_case`
- Named destinations matter because Typst makes one for every heading and paragraph it links to. They are in the
  `/Names /Dests` tree, or in older files in the catalog's `/Dests`.
- `kurbo` is a dependency because `hayro-interpret`'s `Device` trait uses its types and does not re-export them.
- Text extraction should take at most 50 ms a page in release (`docs/design/0.9.md` §9). [test] `extraction_speed`, with slack

## Fixtures
- `tests/fixtures/make_fixtures.py` writes all but `cid.pdf`, which is Quire's own export of `cid.md` (Typst, CID fonts).
