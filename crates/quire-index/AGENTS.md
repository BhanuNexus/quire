# AGENTS.md: quire-index

The in-memory index of one vault: notes, links, tags, full text, meaning. It holds no truth, only what the files say, and
reads the vault through `quire-vault`. Designs: `docs/design/0.14-index-startup.md`, `docs/design/0.14-agent-index.md`,
`docs/design/0.9.md` §9 (budgets). Formats: `docs/formats/index-cache.md`, `links.md`, `boards.md`. Edition: both (P5).

## Invariants

### What an agent may learn
- Agents search only through a view (`search_in`, `Scoped`), never `*_where`: those count every note, so a rank would tell
  of hidden words. [test] `a_word_only_in_hidden_notes_changes_nothing_a_view_ranks`, `a_scoped_view_never_dereferences_to_the_whole_index`
- A view ranks as an index of its notes alone, completions included. [test] `keyword_scope_ranks_like_an_index_of_its_notes`, `prefix_completions_count_only_members`
- `ScopeKey` must stand for everything its predicate depends on, or two readers share a view. [review only]
- Under its write lock the worker asks `Visible` with no vault access. `None` keeps the note hidden until a caller decides
  with its own predicate. [test] `the_worker_never_asks_for_a_storage_call`
- Membership is kept apart from length. [test] `an_empty_note_is_a_member`
- A derived edge has an `origin` note; a reader who cannot see the origin must not see the edge. [review only]
- Views stay in memory, at most 32. [test] `at_most_32_views_and_a_dropped_one_comes_back_the_same`
- A view uses the meaning model only if its reader may read every note the model was fitted on, removed ones too. Those are
  kept by path, as ids are reused. [test] `meaning_comes_back_only_after_a_refit`, `a_reused_document_id_does_not_hide_a_removed_note`, `a_removed_hidden_note_stays_fitted_until_a_refit`

### Locked folders
- Text of a locked folder is never indexed, whoever sends it, and neither is a path the manifest does not list, such as a
  symlink. An unlisted path costs one scan per batch. [test] `only_files_the_manifest_lists_are_indexed`
- Locking a folder, or moving a note into one, taints the model: until a refit it serves only the person's own search, never
  a view, and is never written. [test] `a_tainted_model_serves_no_view`
- `Joined` reads unlocked notes beside the index, in memory only; the vault index never holds them. [test] `links_across_the_two_sides_resolve`
- The cache checks for a locked folder before and after each write, then purges. [test] `locked_deleted_and_moved_away_text_leaves_the_cache`

### The cache (rules in `docs/formats/index-cache.md`)
- Subscribe to the manifest before reconciling, and take its changes before messages, or a save in between is lost.
  Every load scans. [test] `a_reload_scans_so_it_never_installs_an_older_record_or_drops_a_new_note`
- After a failed scan the cache is neither read nor written. [test] `a_failed_scan_at_load_leaves_the_cache_alone`
- An unusable index file purges the segments, since nothing says whose text they hold. Only the lock holder
  deletes, except when the index file names a path in a locked folder: then any load deletes every cache file. The lock
  file stays. [test] `an_unusable_index_file_purges_the_segments_at_load`, `a_reader_never_purges_the_writers_files_at_load`, `only_the_lock_holder_writes_and_another_takes_over`
- A dropped row's segment is rewritten, or its text stays on disk. [test] `a_dropped_row_gets_its_segment_rewritten`
- A reader that becomes the writer checks its rows again. [test] `a_reader_that_takes_over_rewrites_rows_whose_segment_is_gone`
- Newer formats are left alone, with no segment written beside them. [test] `a_newer_index_file_means_no_segment_is_written`
- A flush stopped anywhere costs parsing, never results; a failed one waits for the next flush.
  [test] `a_flush_stopped_anywhere_costs_parses_never_results`, `a_flush_out_of_time_keeps_what_it_wrote`
- Bump `DERIVE_VERSION` when a record changes for the same text. [test] `tests/derive_version.rs`
- `embeddings.bin` repeats `[u64 key][u32 dims][dims × f32]`, little endian; key is a hash of model and text. [review only]

### Concurrency and vault switches
- Lock the index, then the views. One worker writes. Parse outside the lock; build the graph under the read lock and install
  it under a short write lock. The UI uses `try_read` and `note_count` each frame. [review only]
- Unbind before installing anything of a new vault and bind when its notes are in place. An update names its binding, so a
  late one is dropped. [test] `an_update_made_for_one_vault_never_reaches_the_next_ones_index`
- A fit begun before a switch is never published. [test] `a_vault_switch_drops_the_meaning_model_and_never_publishes_a_stale_fit`
- Between the load phases record texts come from disk on demand. [test] `between_the_phases_answers_are_complete_and_texts_come_on_demand`

### Ids and links
- Removed document ids are reused only after `end_batch`, which runs after the views are patched, in the same write lock.
  [test] `document_ids_are_stable_and_reused_only_after_the_batch`. Ids of another build mean nothing. [test] `every_load_is_a_new_build`
- A graph patch equals a rebuild. If a link could resolve differently, or two notes of a batch share a key, rebuild.
  [test] `patched_graph_equals_a_rebuild`, `batched_adds_and_removes_through_the_worker_equal_a_rebuild`
- Lists follow paths, not hash order. [test] `link_lists_do_not_follow_hash_order`

## Choices
- Saves fold into the model and never refit. [test] `the_refit_rule`. Sums run in a fixed order. [test] `lsa_is_deterministic`
- Meaning rows keep no passage text and may be older or newer than the index: skip a passage its note no longer has. [review only]
- The hashed lexical dimensions keep small topics apart when the latent ones merge them. If an embedder fails, LSA takes over.
  Rows are compacted as they are embedded and the sketch is drawn by column, both to save memory. [review only]
- `is_stopword` is a `match`: a binary search was a tenth of indexing. `FastHash` has no flood protection, as the keys are the
  person's own words. The hand-written codec decodes 4.5 times faster than `serde_json`. [review only]
- Words are never removed, so their names share one string. `collect` into a `Vec` of smaller items keeps the old, larger room, so
  a record gives spare room back. [test] `an_indexed_note_keeps_no_spare_room`
- The fit multiplies one passage's row at a time; holding every row costs about 400 bytes a passage, twice over. [review only]
- Each note's term ids are packed as gaps, since three lists of them were a quarter of the index. [test] `packed_terms_come_back_sorted_with_their_counts`
- Background threads run at the lowest priority; failing to set it is harmless. [test] `a_thread_can_lower_its_own_priority`
- Folding drops only marks of the diacritical blocks: Indic vowel signs, Hebrew and Arabic points and kana voicing change the
  word. [test] `folds_diacritics_and_special_letters`. nucleo leaves `Ł` and `ß`, so the folded path is matched and mapped back.
  [test] `accents_are_optional_everywhere`
- A view's `where` is one line: a line break could add `limit:` and leak counts. [test] `a_where_condition_is_one_line`
- Ranking constants are set with `quire-cli eval search` (feature `eval`) on its first half; the held-out half only checks
  them. The built-in meaning model counts a tenth of a trained one in a mixed ranking, for the same reason. [review only]
- Corrections of a word are tried only when no note the reader may see has it, so a view's ranking tells nothing of hidden
  words. [test] `keyword_scope_ranks_like_an_index_of_its_notes`
- A search that read a word as another says so (`corrections`), or an answer about the wrong thing looks like one about the right
  thing. An agent is told only of words in notes it may read, by the same test. [test] `a_word_no_note_has_is_told_with_what_was_searched_instead`
- Partial section hits never pass full ones, and a quoted phrase gets no meaning hits. [test] `a_partial_hit_found_by_meaning_too_stays_below_full_ones`
- Passages and section hits share `chunk::parts`, so their boundaries match. [review only]
- `quire-plan` is here for TaskNotes names and time entries in `from: tasks` views, `flate2` for the cache segments, and
  `toml::Table` to keep `[links]` keys this version doesn't know. [test] `settings_round_trip_keeps_every_other_byte`
