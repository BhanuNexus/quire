# AGENTS.md: quire-vault

The vault: a folder of Markdown files behind the `Storage` port, with notes, templates, refactors, version history and
locked (encrypted) folders. It never draws, never uses the network and never indexes (P6, P9).
Depends on: quire-base, quire-markdown. Used by: quire-agent, quire-app, quire-import, quire-index, quire-intel,
quire-pdf, quire-spell. Edition: both (P5).

## Notes and storage (`vault.rs`, `storage.rs`)
- A write changes only the bytes it means to (P1). [review only; round-trip tests sit beside each editor in quire-markdown]
- Every vault file is written through `Storage`: `write_bytes_atomic` for new content, `write_bytes_if` (compare-and-swap)
  when the new bytes depend on what you read (`Vault::write_if` wraps it). Other programs can't be held off. [lint] `clippy.toml`
- The bytes are written and flushed before the process-wide write lock is taken, and a busy file is waited for without it,
  so a slow disk holds up nobody. [test] `a_blocked_write_waits_without_the_write_lock_and_within_one_bound`
- A file being written is `.<name>.<16 hex>.tmp` beside its target (older versions: `.tmpXXXXXX`; `is_write_in_flight` knows
  both). `LeftoverSweep` deletes only the first form, after a day: a person could have named a file `.tmpbackup`.
  [test] `old_halves_of_writes_are_swept_from_every_folder_quire_writes_in`
- The check for locked folders runs again under that lock: a key file may have arrived since. [review only]
- A listing that fails is an error, never an empty vault: sync turns notes it cannot see into deletes. A folder that vanished
  is listed again. One that can never be opened (on Windows a name ending in a dot or a space) is left out, with a notice.
  [test] `a_listing_that_lost_a_folder_is_retried_then_refused`
- Code that deletes by what a listing lacks also asks `Storage::has_folders_no_listing_can_open`: those folders are left
  out of a listing that succeeds. [test] `a_listing_that_lost_a_folder_is_retried_then_refused`
- Links are never followed: a symlinked note or folder could point outside the vault. Read a note named by an event or an
  agent with `Vault::read_regular`, which checks before and after the read. [test] `changes_to_links_become_removals`
- A rename or move reads every note before it changes anything, so a failed read leaves the vault as it was. [review only]
- `trash` never replaces a file trashed in the same second: the name is claimed with an empty file first.
  [test] `the_trash_never_replaces_a_file_trashed_in_the_same_second`. `remove` is for app data and plain originals.
- A saved note keeps its file mode; a new one gets 0644, not the temporary file's 0600. [test] `local_fs_round_trip`
- `append_line` opens the log for reading too: Windows can't lock an append-only handle. [review only]
- A path leaving the root is refused by `LocalFs::abs`. The hidden-folder test is `storage::is_hidden`, the one copy.
  [test] `local_fs_refuses_drive_and_rooted_paths`
- `SingleFile` scans no folder, makes no `.quire/` and writes only its file; app data stays in memory. [review only]

## Locked folders (`lock/`, `locked.rs`)
The rules, the format and the order of each conversion: `docs/formats/locked-folders.md`. In short:
- Notes in a locked folder are never in `Vault::notes`, never written as plain text, and their keys live in memory only.
  [test] `deleting_the_key_file_never_turns_a_locked_folder_plain`, `a_key_changed_elsewhere_is_not_used_to_write`
- A list of locked folders that can't be read is an error, never an empty list, and is never written over.
  [test] `a_list_of_locked_folders_that_cannot_be_read_is_an_error_and_is_left_as_it_was`
- `X.qenc` is the note; a plain `X` beside it is a conflict, never read or written over.
  [test] `a_plain_file_planted_next_to_an_encrypted_note_never_replaces_it`
- A key change always leaves a way in, and a new one first finishes files left under the previous key. [test]
  `a_key_change_that_stops_anywhere_always_leaves_a_way_in`, `a_new_key_change_first_finishes_files_left_under_the_previous_key`
- Saves racing a conversion are kept, by compare-and-swap over the copy that was read. [test] `a_save_during_locking_is_kept`
- Keys in `KeyRing` are boxed, so a growing list leaves no copy in freed memory. Wipe every derived key. [review only]
- The `weak-kdf` feature accepts the tests' fast Argon2id settings. Only dev-dependencies turn it on. [review only]
- Hand agents `Vault::without_keys()`, so they can't read even an unlocked folder. [review only]

## History (`history.rs`)
- A typing save replaces the newest snapshot only within one typing burst, and never one with provenance; provenance is
  written before its snapshot. Rules: `docs/formats/provenance.md`. [test] `an_agent_version_survives_a_human_save_right_after_it`
- Old versions that can't be thinned out or moved don't fail the save or rename: the person is told once.
  [test] `old_versions_that_cant_be_removed_dont_fail_a_snapshot`, `a_rename_whose_history_cant_follow_is_told`

- Versions over a day old go into one `older.pack` per note, never those of a locked note. A version's own files are removed
  only after the pack was read back and holds the same bytes. Format and order: `docs/formats/history.md`.
  [test] `packing_keeps_every_version_and_who_made_it`, `locking_encrypts_packed_versions_and_leaves_no_plain_pack`
- `paths.jsonl` gets a note's line before the first file of its history, provenance included: locking finds the history of
  notes that are gone only there. [test] `a_note_whose_first_version_has_provenance_is_known_to_have_history`

## Manifest and watcher (`changes.rs`, `watch.rs`)
- Rules: `docs/formats/manifest.md`. Call `note_written` after the write landed and before telling the index; use `observed`
  for bytes Quire read but did not write. [test] `changes/tests.rs`
- `FileHash` covers the bytes as stored. `ContentHash` drops a BOM and is 128 bits. They are never interchangeable.
- A storage that wraps another forwards `hash_file`, `list_stat` and `has_folders_no_listing_can_open`, or loses
  streaming, sizes and left-out folders. [review only]
- Whether a file is there now decides an event, not its kind: systems merge and delay events. Lost events cause a rescan.
  [test] `notes_and_attachments_are_told_apart`, `a_rescan_reports_what_the_lost_events_would_have`

## Do not
- Call `std::fs::write`, `File::create` or `fs::rename` on a vault or `.quire/` file: use `Storage`, or
  `quire_base::fs::replace_file` for a temporary file you made. [lint] `clippy.toml`; `storage.rs` has the one `#![expect]`
- Call `Vault::open_local` outside `quire_app::secure_state::open_vault`: a locked folder whose key file is missing would be
  treated as plain. [lint] `clippy.toml`
- Drop a `Result` with `let _ =` or hide an error with `map_err(|_| ..)`: a dropped save or history error is lost work nobody
  hears about. Pass it up, or `#[expect(.., reason)]`. [lint] in `lib.rs`
- Write to storage inside the `still` closure of `write_bytes_if` or `trash_if` (it runs under the write lock).
- Add a `Storage` method whose default silently ignores locked folders (`set_locked_folders` is a no-op by default on purpose).

## Before you finish
- A new storage operation: a `Storage` method with a default, then `LocalFs`, `MemFs` and `SingleFile`, then the test doubles in
  `lock/tests.rs`, `changes/tests.rs` and `crates/quire-app/src/secure_state/tests.rs`.
- The Windows retry code (`retry_unlocked`, `replacing_a_file_that_is_open_for_reading`) runs only in CI on Windows.
- Anything under `.quire/`, or a key file: update `docs/formats/`, and raise the format number; no migration (root `AGENTS.md`).
- Background: `docs/design/0.11-secure.md` (current), `docs/design/0.13.2-store.md` (record: the code wins).
