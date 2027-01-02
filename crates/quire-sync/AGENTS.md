# AGENTS.md: quire-sync

End-to-end encrypted sync: the engine (pull, three-way merge, push), the crypto, and the folder, S3, WebDAV and HTTP
transports. It never knows about vaults, settings or the UI: `quire-app` adapts a vault to `LocalStore`
(`crates/quire-app/src/vault_sync/store.rs`). It must never drop text.
Depends on: quire-base, quire-text. Used by: quire-app, quire-sync-server. Edition: both (P5).
Features: `http`, `remote` (S3 and WebDAV, implies `http`), `mock-server` (in-process S3 and WebDAV for tests).

## How a pass works (`Engine::sync`)
Pull the revisions after the cursor and merge each into the folder, then push every local change as a revision whose parent is
the last synced one; when another device got there first, pull and try again. The path lives inside the sealed content, so a
rename travels with the note. Transports number and store revisions; only the engine decides what happens to text.

## Invariants: notes
- Edits beat deletes; overlapping edits keep the local note and write the other version beside it as a conflict copy.
  [test] `an_edit_beats_a_delete_made_at_the_same_time`, `overlapping_edits_keep_both_versions`
- When this device's revision lost a tie, the winner keeps the place and only the loser writes its own text beside it, so no
  version is copied twice. [test] `three_devices_racing_on_the_same_lines_keep_each_version_exactly_once`
- When the common ancestor is unknown (folded away) or its text is not kept here, both versions stay. [test]
  `a_missing_base_keeps_both_versions`, `an_edit_built_on_a_folded_revision_is_kept_beside_the_note`
- A note this device does not hold arrives as its latest revision only: replaying history would claim old names and copy
  up-to-date files aside. [test] `widening_never_renames_an_unrelated_note`, `a_fresh_state_over_a_synced_folder_adopts_the_notes`
- The same path and text made on two devices is one note: the smaller id keeps it, the other is sent as deleted. Two notes
  that want one path: the smaller id gets it, the other a number. [test] `the_same_new_note_with_the_same_text_on_two_devices_is_one_note`
- A failed listing is an error, never a set of deletes. [test] `a_folder_that_cant_be_listed_stops_the_pass_and_deletes_nothing`,
  `a_sync_folder_that_vanished_or_emptied_deletes_nothing_here`
- A delete is sent only when `LocalStore::missing` says the file is gone. [test] `a_note_that_is_still_there_is_never_sent_as_deleted`
- More than `MANY_DELETES` notes, and more than half of those held, within an hour waits for the person: a missing folder looks
  like every note deleted. The hour slides, as a folder can empty over several passes. [test]
  `deleting_most_of_a_vault_at_once_waits_for_the_person`, `the_many_deletes_hour_slides_across_its_end`
- A time in the future (the clock was set back) counts as now, and folding old marks never lowers the count. [test]
  `a_clock_set_back_doesnt_reset_the_many_deletes_hour`, `the_many_deletes_record_stays_small`
- A pass sends at most `CHUNK` changes, so a crash redoes one chunk, but all its deletes, which the stop above saw as a whole.
  [test] `deletes_are_never_split_across_chunked_passes`, `an_approved_set_larger_than_a_chunk_is_sent_in_one_pass`
- More than one settings file gone asks first: the app deletes one at a time, a "reset" of `.quire/shared/` all. [review only]
- A note outside `LocalStore::in_scope` is tracked but never written, read or pushed, and its absence is never a delete.
  [test] `notes_outside_the_selection_are_never_sent_as_deletes`
- A note whose name this disk cannot store is skipped here, told once, and never sent: what this device has of it is older.
  [test] `a_rename_to_a_name_this_computer_cant_store_is_not_undone`
- The cursor passes this device's own pushes only where one server numbers every revision. [test]
  `a_sync_folder_never_moves_the_cursor_past_a_pull`
- A revision whose parent is gone for good is sent again as a first revision, so the note still syncs. [test]
  `a_note_whose_revisions_are_all_lost_is_sent_again`
- `stamp` is the stamp of exactly the bytes written or read, or none: an equal stamp means the file is not read. [test] `tests/stamps.rs`
- `moved_out` offers only a file that appeared since the last pass; an older one is another note. [test]
  `a_delete_inside_the_selection_is_never_a_rename_onto_another_note`
- `held_back` names files that are there but not listed (too big); `counts_as_delete` is false only for deletes the app can
  explain (pruned app data, a note locked or unlocked). [review only]

## Invariants: folders and storage (the full reasons: `docs/design/0.12-sync.md`, `0.13-sync.md`, `0.14-sync-speed.md`)
- Each device appends only to its own log and every device picks the same current revision (follow the child with the smallest
  id) in any file order, so sync tools never see two writers. [test] `random_edits_through_a_slow_folder_never_lose_text`
- A line counts once it ends in a newline, so half a download waits. [test] `torn_lines_wait_and_ties_resolve_the_same_everywhere`
- The log's length is noted before writing; a longer log means another computer writes as this one. [test]
  `a_line_whose_length_cant_be_noted_is_not_written`, `a_second_computer_writing_as_this_device_is_noticed`
- A vault of another format (`VAULT_FORMAT` in `vault.json`) is refused before anything is written, in every call, as another
  device may change it at any time. [test] `a_vault_of_another_format_is_refused_and_left_as_it_is`,
  `a_stored_vault_of_another_format_is_refused_and_left_as_it_is`, `a_vault_of_another_format_gets_no_record_and_no_new_key`
- Old logs go only once a snapshot has settled, as another one may still win. [test]
  `a_snapshot_settles_after_a_week_and_enough_passes_not_a_clock_jump`
- Storage objects are written once by their own device, so nothing needs locks or conditional writes. [test] `storage_without_conditional_writes_loses_nothing`
- Nothing read from storage is trusted: names must be ids, replies and XML nodes are limited, DTDs and redirects refused. [test]
  `hostile_servers_are_refused_without_harm`, `dtds_and_entity_bombs_are_refused`

## Invariants: keys (the full reasons: `docs/design/0.13-sync.md` section 2)
- A sealed record names its key epoch in the clear, so the epoch is also in the bound data, like the whole header. [test]
  `no_part_of_a_revisions_header_can_be_changed`
- Key derivation (HKDF with a public label as salt) and X25519 results never change, or vaults are stranded. [test]
  `derived_keys_never_change`, `tests/device_keys.rs` (vectors from x25519-dalek 2.0.1)
- Device keys are pinned at first sight, and two devices removing each other wait for the person. [test]
  `a_made_up_device_cant_win_a_key_change`, `two_devices_removing_each_other_wait_for_the_person`
- Nobody seals with the old key after a removal, even if the storage says so. [test] `a_changed_vault_file_never_makes_anyone_seal_with_the_old_key`
- A device that took a new key vouches for its lane; later lines under the old key are refused. [test]
  `lines_written_into_another_devices_lane_with_the_old_key_are_refused`
- Random bytes come from `quire_base::rand`, and a failure is an error, never zeros. [lint] `clippy.toml`

## Do not
- Write sync state or log files with `fs::write` or your own tmp-and-rename. Use `quire_base::fs::write_atomic`; a shared sync
  folder takes `Options::EXISTING_FOLDER` (a missing folder was removed on purpose, so it is not made again).
- Drop a `Result` with `let _ =` or replace an error with `map_err(|_| ..)`: return it, or put
  `#[expect(clippy::let_underscore_must_use, reason = "...")]` on the statement saying why losing it is safe (a cache, a
  crash's leftover, a counter the next pull makes up for). A failed read must never pass for "nothing there".
  [lint] `#![warn(clippy::let_underscore_must_use, clippy::map_err_ignore)]` in `lib.rs`
- Build an HTTP client by hand: `quire_base::net::agent` or `config`. The S3 and WebDAV client refuses redirects
  (`remote/net.rs`); the server transport follows 10, as `ureq` drops the login on the way (`http.rs`). [lint] `clippy.toml`
- Add a `quire-vault` or `quire-app` dependency: the edge was removed on purpose (`docs/design/0.14-health-base.md`) so a sync
  change rebuilds fewer crates. [test] `packaging/check-layering.py`
- Read two forms of anything. To change the sealed, stored or wire format, raise its number (`REVISION_VERSION`, `VAULT_FORMAT`,
  `PROTOCOL`), so that other versions refuse it and say what to update; a second accepted form is a way to downgrade.

## Where things go
- A transport: implement `Transport` (`transport.rs`); the folder transport's rules (own log only) are the model.
- Wire format: `docs/formats/sync-protocol.md`; what is kept on disk: `docs/formats/sync-state.md`; same change.
- The vault side (what to sync, held deletes, key trust): `crates/quire-app/src/vault_sync/` (`store.rs`, `deletes.rs`, `harden.rs`).

## Before you finish
- `cargo test -p quire-sync --locked`. The randomised folder tests run 150 seeds by default; `SYNC_SEEDS=<n>` changes it (CI uses 30
  on macOS and Windows). Do not weaken them to go faster, and do not loop them on a small machine.
- Also `cargo test -p quire-app vault_sync` when the engine's `LocalStore` or error types change. Tests must pass on Windows (CI).

## Read first (only when changing that area)
- `docs/design/0.12-sync.md` (S3, WebDAV), `docs/design/0.13-sync.md` (compaction, removing a device): both current.
- `docs/design/0.14-sync-speed.md`: stamps, batches, chunks and the cursor.
- `docs/design/0.13.2-sync.md`: why listings and unstorable names are handled as above (record: the code wins).
- `docs/design/sync.md` is superseded; do not follow it.

## Sealed records (`protocol.rs`)
- One sealed form: it names its key epoch in the clear and binds the whole header. The first key, which a removed device has,
  opens nothing sealed after a key change. [test] `a_sealed_box_and_a_sealed_revision_never_open_as_each_other`, `no_part_of_a_revisions_header_can_be_changed`
- `chain` names the next `CHAIN` ancestors, so every device picks the same current revision even when one of them is lost for good. [review only]
- Content is padded to 256 bytes, then powers of two up to 64 KB, then steps of 64 KB, so its length says little. [test] `padding_grows_by_powers_of_two_and_then_by_64_kib`
- A `LanePos` covers only lines counted its own way: by number, or by place in a log. [test] `a_position_covers_only_lines_counted_its_own_way`
