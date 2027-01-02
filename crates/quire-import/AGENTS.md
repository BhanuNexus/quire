# AGENTS.md: quire-import

Turns another app's export into Quire notes, captures web pages (`web`) and reads what Obsidian plugins keep in a vault
(`obsidian`). `plan` reads an export into memory and never touches the vault, so a person can review it; `apply` writes it.
Depends on: quire-base, quire-markdown, quire-vault. Edition: both (P5). Design: `docs/design/0.9.md` §B.3 and §E.5,
`docs/design/0.12-switch.md`.

## Exports are untrusted (`tree.rs`, `lib.rs`)
- Paths that leave the export, links, hidden folders, device names and files past `Limits` are skipped; too many files or
  too much data stops the load. [test] `paths_that_leave_the_export_are_skipped`, `limits_stop_big_and_many_files`,
  `deep_folders_and_links_in_a_directory_are_skipped`, `tar_files_load_and_hostile_names_are_skipped`
- A link is never followed: it could point anywhere on this computer. In a tar only plain files are read.
- An archive is judged by the sizes it claims, then by the bytes really read. A file past `ratio_floor` that expands more
  than `max_ratio` times is taken for an archive bomb. [test] `an_archive_that_expands_far_beyond_its_size_is_skipped`
- `apply` checks every planned path again, and a locked folder that is closed is refused before the first write.
  [test] `a_locked_folder_is_refused_while_locked_and_sealed_while_open`
- Nothing is overwritten, not even a file that appears while importing: every write is create-only. In a locked folder the
  check and the write of an attachment are two steps. [test] `notes_are_created_never_overwritten`
- `apply_observed` calls `written` after every file, so its caller can keep a record that survives a crash
  (`docs/formats/import-record.md`). [test] `a_failure_keeps_what_was_written_in_the_report`
- A file named by many entries is copied once, and text copied for block references has a budget, so the output stays in
  proportion to the export. In Roam a reference never expands another one.
  [test] `an_attachment_listed_many_times_is_copied_once`, `roam_references_are_bounded_in_size_and_depth`,
  `every_importer_survives_mutated_exports`
- Zip times have no zone and are read as UTC. A file's time is set as well as it can be: a vault not on disk keeps now.

## Formats
- Real third-party exports could not be downloaded, so `tests/documented_variants.rs` holds samples written by hand from
  each format's public documentation (Evernote: `evernote-export4.dtd`). `docs/design/0.13.1-qa.md` §3 says what is unverified.
- Evernote's ENML is restricted XHTML, so `html.rs` is a small tag walk, not an HTML parser. Its `recognition` blob (OCR
  XML) never reaches the note. [test] `evernote_dtd_variants`
- Notion's view uses `from: "./DB/"`, relative, so it still works when the import goes into a folder.
- Google Takeout writes Keep's microseconds as a number or as a string.

## Web capture (`web.rs`)
- MCP clients can trigger a capture, so this is the defence against SSRF: http and https only, and private, loopback and
  link-local addresses are refused at every redirect and again when connecting, so a name cannot switch to a private address
  after the check. `allow_private` turns it off. [test] `private_addresses_are_forbidden`; the connect-time check: [review only]
- `fetch` follows redirects itself (`Redirects::Refuse`), because each address is checked first. [review only]
- A proxy comes from `FetchOptions::proxy`, else from the environment (`NO_PROXY` counts), and is the one address the
  resolver lets through, often on loopback. Local addresses never use it. The proxy looks the name up again itself, so DNS
  rebinding could still reach what the proxy can reach; the check here cannot prevent that. [review only]
- Plain `http://` is tunnelled through the proxy too: since 3.6.1 `ureq` would forward it, and the proxy's own 403 or 407 would
  look like the page's reply. [test] `a_proxy_keeps_its_address_and_sign_in_and_tunnels`
- An image is kept only when it is PNG, JPEG, GIF or WebP and decodes. SVG can carry scripts and stays a link.
  [test] `images_are_recognised_and_embedded`
- `WebError::code` is stable: tools read it. This module has no vault: callers write through the agent store as `import:url`.

### No target a renderer would run (`web/safe_links.rs`)
- Links are judged by the destination a Markdown parser decodes, never by a text scan: entities, escapes, long or multi-line
  text and reference definitions hide a scheme from a scan. [test] `targets_are_judged_as_the_parser_decodes_them`
- White space and control characters in a scheme are ignored, as browsers ignore them.
  [test] `script_and_data_targets_are_dropped_keeping_the_text`
- Every renderer's options are tried, because text can be a link to one and not to another: `quire_markdown`, the desktop
  preview (`egui_commonmark`) with and without math, PDF export (`quire-typeset`), plain CommonMark and all extensions. When a
  renderer's options change, change `readings`. [test] `the_readings_are_the_renderers_options`, `links_only_one_renderer_sees_are_dropped`
- Dropping brackets can make a new link of the text around them, so the result is parsed again; after the last pass every
  link mark is escaped. [test] `escaping_leaves_no_link`
- `tests/web_extract.rs` compares with golden files: `QUIRE_BLESS=1` records them again, after reading each diff.

### No page that hangs or aborts the process (`web.rs`, `web/markup.rs`)
- The converter recurses once per element level, so a page nested past `MAX_NESTING` is kept as plain text, and the work has
  its own stack: 256 nested `<code>` need about 1.25 MiB in a debug build, more than a Windows main thread has.
  [test] `deep_markup_becomes_plain_text_without_overflowing`, `the_deepest_markup_converted_needs_no_large_caller_stack`
- html5ever copies formatting elements left open into every later block: 250 of them and 20,000 paragraphs made five million
  elements and gigabytes. `markup::measure` first runs the same tree builder, with the options htmd and `dom_smoothie` use
  (scripting off), into a sink that only counts (a
  `template`'s contents one level too deep, which is the safe side). [test] `the_counted_parse_matches_the_real_tree`, `the_cost_limits_hold_exactly`
- Thousands of attributes or millions of ignored end tags are slow with few elements, so the check has a time limit too: 1 s
  plus 1 s per MiB, up to 4 s. 2 MiB took 0.3 to 0.5 s in a debug build on two CPUs. [test] `the_time_limits_grow_with_the_page`
- Readability's time grows faster than the page, and with the square of the characters written back as entities (3.2 MB of `a&b `
  took 36 s), so it is skipped past `MAX_READABILITY_BYTES` or `MAX_READABILITY_ENTITIES`.
  [test] `the_article_step_is_used_only_when_it_helps`
- A worker past its time cannot be stopped. It is counted, and at `MAX_ABANDONED_WORKERS` no other starts, so slow pages
  cannot pile up threads. [test] `workers_given_up_on_are_capped`

## Obsidian (`obsidian/`)
- Nothing is run: `DataviewJS` never, and Bases expressions are a small evaluator. Dataview and Tasks blocks are translated in
  `quire_index::views`.
- A `.base` can come from another device and is evaluated for every row on the UI thread, so `expr::limits` bounds it and
  the cell shows the error. [test] `runaway_expressions_are_cell_errors`, `date_and_duration_overflow_is_an_error`
- `set_view_key` changes only its key's lines, and writes nothing if the result would not read back with the same views
  (`docs/formats/boards.md`). [test] `setting_a_view_key_keeps_every_other_byte`, `flow_style_views_are_never_broken`
- In `BaseView`, the `bool` of `sort` and `group` is "descending"; in `expr::Val::Date` it is "has a time of day".
- `quire_index_column_key` repeats `quire_index::views::column_key`, because this crate cannot depend on the index.
