# quire-app: decisions the code can't show

Read the section for the area you change. Each line is one decision, tagged by what holds it, as in `AGENTS.md`.

## Git (`git.rs`, `git_trust.rs`)
- No list of dangerous git settings is complete, so no git at all runs in a repository until the person trusts it on this computer. `run_git` checks the trust and the repository's identity at the moment it runs, which also stops queued work. [test] `an_untrusted_repository_runs_no_git`
- The repository is found without git, and the search fails closed: a broken `.git`, a folder git would take for a bare repository and a dangling link all end it. [test] `find_repo_fails_closed`
- Git gets `--git-dir`, `--work-tree` and `safe.bareRepository=explicit`, and no `GIT_*` variable that names another repository. [review only]
- Trust is kept outside the vault, by real path and a random id in the git folder, and read again each time; an unreadable file trusts nothing. A copy, a linked worktree or a repository put in its place is not trusted. [test] `trust_is_per_repository_path_and_can_be_taken_back`, `another_repository_at_a_trusted_path_is_not_trusted`
- A submodule or a repository inside the vault is never looked into or committed: its own settings would run. `show` uses no external diff or textconv. [test] `a_repository_inside_the_vault_is_left_alone` (the `show` part [review only])
- Git on Windows takes no `\\?\` path. [test] `windows_paths_reach_git_without_the_verbatim_prefix`
- Pull and push are off while Quire Sync is on. [test] `push_is_off_while_quire_sync_is_on`

## HTML from notes (`sanitize.rs`)
- A content security policy doesn't stop navigation (meta refresh, `base`, forms, frames), so a note's HTML is allow-listed. `render::to_html` alone doesn't clean: never serve it. [test] `navigation_and_active_content_are_dropped`, `hostile_notes_are_inert_in_every_html_output`
- Browsers ignore tabs and control characters in a URL's scheme, so it is checked as they read it. SVG and MathML can change meaning when parsed twice (RUSTSEC-2026-0533, `ammonia` 4.2.5 or later). [test] `mutation_xss_in_svg_and_mathml_is_inert_in_every_html_output`

## Secrets (`secrets.rs`)
- Linux can offer a Secret Service that then refuses, so a write is tried first. macOS and Windows can block on a locked keychain, so there it isn't. [review only]
- A secrets file that can't be read is never replaced, and its parse error isn't shown: it can quote a key. Read and rewrite happen under one lock. [test] `a_secrets_file_that_cant_be_read_is_never_replaced` (the rest [review only])
- A locked folder's key is remembered only in the system keychain, never in the fallback file. Tests never touch the real keychain. [review only]

## Locked folders (`secure_state.rs`)
- Unlocked notes are only in the in-memory overlay index. Never hand `with_notes` to an agent, MCP, a job or anything that writes to disk. [test] `unlocked_notes_join_the_features_from_memory_only` (new callers [review only])
- The recovery key is shown before the first file is converted, and asking for it again needs the passphrase even while unlocked. [test] `the_new_recovery_key_comes_before_any_file_changes`, `the_recovery_key_is_never_lost`
- The app doesn't read back files its own conversion rewrites: on Windows an open file makes the replace fail. [test] `own_conversions_are_not_read_back_while_they_run`
- After another device changes the key, the old one never seals again. [test] `a_key_changed_twice_elsewhere_never_seals_with_the_old_key`
- Locking waits for a drawing's save, and clears caches and suggestions that hold note text but keeps `writer.lock`: without it a second index writer could start. [test] `locking_waits_for_a_drawing_with_unwritten_edits`, `clearing_the_caches_keeps_the_index_writer_lock`
- The vault's "AI off" is applied before any embedder is made. [test] `ai_off_applies_before_any_embedder`

## Sync (`vault_sync/`)
- One process syncs a vault on a device (an OS lock): two engine states would duplicate notes. [test] `one_sync_process_per_vault_and_device`
- A sync config this build can't read is an error the person sees, never "sync is off": a damaged one is replaced only by setting sync up again, one from a newer Quire never. An unusable `only` list syncs nothing, never everything. [test] `a_config_without_a_format_is_refused_and_sync_can_be_set_up_again_over_it`, `a_config_of_a_newer_quire_is_never_replaced`, `a_damaged_config_is_an_error_not_sync_turned_off`, `a_stored_selection_with_an_unusable_folder_keeps_the_rest_and_says_so`
- Vault settings from another device turn settings sync on unless the person turned it off here, and off means out of scope: never sent, written or taken for deleted. [test] `settings_turned_off_on_a_device_stay_off_and_are_never_sent_as_deleted`
- "Send these deletes" covers exactly the list the person saw, for 15 minutes. [test] `many_deletes_wait_until_the_person_allows_them`
- News of a key change is kept until it is taken and saved, and keys are refreshed before a compaction, or a removed device's late lines get in. [test] `a_key_refresh_that_fails_is_tried_again_next_pass` (the rest [review only])
- A server gives one token per device, once. The server's own token is never stored on the device. [review only]
- A move makes the new vault and stores its secrets before it touches the old setup, and changes not yet uploaded stop it unless forced. [test] `a_failed_move_keeps_the_old_setup_and_unsent_changes_stop_it`
- `.Note.md.icloud` means iCloud took the file off this disk, not that it was deleted. [test] `a_note_evicted_to_an_icloud_stub_is_not_sent_as_deleted`
- After a commit drops a locked note's text, no pack and no record kept aside holds it. The order of writes is in `docs/formats/sync-state.md`. [test] `a_purged_text_leaves_every_pack_in_the_same_commit`, `every_crash_or_error_during_a_commit_leaves_the_old_or_the_new_state`
- A new file's folder entry is flushed on Unix only: Windows has no such call. [review only]
- Each watcher asks for one pass right after its first fingerprint, so a change made just before it isn't missed. [review only]

## Checks and tidying
- The time of the last full read of the notes is kept in the device's state folder, never in a cache that can be cleared. [test] `the_last_run_is_kept_in_the_state_folder`
- Tidying leaves alone templates, notes in locked folders and files that aren't UTF-8, and writes nothing unless the version from before is in history. [test] `a_note_that_is_not_utf8_is_not_rewritten`, `nothing_is_tidied_without_the_version_from_before`, `tidy_leaves_notes_in_locked_folders_alone`
- Undoing an import saves open notes first. [test] `undo_keeps_a_note_with_unsaved_typing_and_its_tab`

## On-device AI (`ai.rs`, `ai/`)
- Nothing on this computer runs or downloads until the person turned the capability on and its model is installed. The engine starts on the first request. [test] `on_device_ai_is_off_until_the_experimental_switch`, `nothing_on_device_without_opt_in`
- The engine file is checked by hash each time it is found: a downloaded one against the catalog, a packaged one against the hash in the build. [review only]
- Whether the engine can run has one answer, `EngineReadiness`: a downloaded engine counts only when it is the one this build pins; a packaged one, `QUIRE_AI_ENGINE` and builds without a pin count as they are. Code with a `Workspace` asks `Workspace::engine_readiness`, which is cached, as Settings draws every frame. [test] `an_engine_downloaded_for_another_version_is_not_ready`
- A feature that is on with its model here but no engine is told in a banner, until it is hidden or the next start; nothing downloads without a press. [test] `a_missing_engine_is_told_once_per_start_and_downloads_nothing_by_itself`
- A vault's "AI off" wins over the settings: no chat model, no embedder, no ingest. Read the key store only when a provider is configured: the system may ask the person for a password. [review only]
- A model this build has no hash for is not offered. Folders no pinned model names are listed and deleted only on a click. [test] `unpinned_rows_are_not_offered`, `stray_model_folders_are_listed_not_deleted`
- `pack_turn_on` saves the settings before it queues a download, and downloads nothing if they can't be saved. Unknown free space passes: the download itself ends on a full disk. [review only]

## Locked folders and files
- A file pasted or dropped into a note of a locked folder is stored in that folder, encrypted, or refused while it is locked: never in the plain attachments folder. [review only]
- `attachment_path` gives nothing for a file of a locked folder. Its bytes come only from `read_locked_attachment`, in memory, while the folder is unlocked. [review only]
- The vault's files are listed on their own thread, never before the first frame; until the first list arrives, embeds don't resolve. [review only]
- A picture a drawing embeds passes the vault's path check and the caller's own rule, both for the path as named and for where a symlink leads. [test] `drawing_embeds_pass_the_path_guard`, `drawing_embeds_refuse_absolute_and_drive_paths`
- A drawing is saved only over the text its editor last read, into the vault the editor was opened from, whatever vault is open now. [test] `saving_a_drawing_is_checked_and_kept_in_history` (the vault: [review only])

## Imports, refactors and the wiki
- The import record exists before the first imported file, and holds hashes of the stored bytes, so never one of a locked note's text. [test] `a_record_is_written_before_the_first_file_and_kept_up_to_date`, `a_locked_note_leaves_no_hash_of_its_text_and_is_still_undone`
- Undoing an import trusts nothing in the record, which can be edited: only plain paths inside its folder, unchanged since, and only empty folders the import made. [test] `a_record_cannot_trash_outside_its_folder`, `undo_removes_the_folders_it_emptied`
- A batch change reads closed notes from disk, not from the index, which can lag, and writes only over the text it was worked out from. [test] `applying_reads_closed_notes_from_disk_not_the_index`
- A refactor refused in one place leaves the whole note alone, so no half of it lands. [test] `property_ops_through_text_kept_as_written_leave_the_note_alone`
- The wiki index replaces the last marked block: the person's text may mention either marker before it. [test] `markers_mentioned_in_the_persons_text_never_grow_the_index`

## Citations
- `biblatex` recurses once per brace level and a stack overflow can't be caught, so `too_deeply_braced` runs before every parse. It counts at least as deep as the reader does. [test] `bibtex_nested_100000_deep_does_not_overflow_the_stack`
- An import patches an entry field by field: Quire reads `series`, a full `date` or protected case more coarsely than the file has them. [test] `an_import_rewrites_only_the_fields_that_changed`

## Typed links, lint, MCP
- On web pages and published sites a note that `href` or `keep` refuses appears nowhere: no link, title, count or group, and no trail passes through it. [test] `published_sites_never_name_unpublished_notes`, `trails_stop_below_a_hidden_note_and_text_is_escaped`
- A link to a note of a locked folder isn't broken. The lint uses only its name, which isn't secret. [review only]
- quire-app can't depend on quire-mcp, which sits above it: the desktop registers a `HostFactory` at start. The name a connecting app gives itself is shown, never trusted alone. [review only]
- Saving your own edit of the agent instructions in Quire approves them on this device. [review only]

## Keys
- Ctrl+Alt is AltGr on Windows: the desktop drops a Ctrl+Alt shortcut in a frame where text was typed, so AltGr+C still types ć on a Polish layout. [test] in quire-desktop's `app.rs`
- `MOVED`: a `KeyCombo` has one modifier for Ctrl and ⌘, so the real Control key of macOS can't be written. Hence ⌘⌥→ and ⌘⌥← for tabs (as in Safari and Chrome; ⌘⇧[ folds), ⇧⌘C for code, ⌘R beside ⌘⇧R for replace. GNOME and KDE keep Ctrl+Alt+arrows. [test] `six_defaults_differ_on_the_platform_where_the_usual_key_cannot_fire`
- `MOVED` changes only the defaults: keys a person chose apply as stored. Settings stores the keys it shows, so a list it writes already holds the platform's own default. [test] `keys_a_person_chose_are_the_same_on_every_platform`

## Features and dates
- Every feature ticks every frame: `features::tick` must not stop at the first that wants a repaint. [review only]
- Dates stay ISO in the file; `date_format` only changes what is shown and typed. The computer's region settings play no part. [test] `typing_goes_back_to_iso`
- "Copy as HTML" writes absolute `file://` URLs, links to notes as text and inline callout styles: a relative path means nothing once pasted, and mail apps drop `<style>`. [test] `a_note_renders_for_pasting`

## Saves, history and tabs
- An embed edits the note's own document: its open tab, or a hidden document (`EMBED_DOC_BIT`) that hands over to the tab when the note is opened. [test] `opening_the_note_hands_over_to_the_tab` (`nav/embed.rs`)
- When a save is refused because the file changed, the other version goes into history first, then is merged: a synced version may exist nowhere else. [test] `a_conflicting_change_is_kept_in_history_before_the_embed_saves_over_it` (`nav/embed.rs`)
- On quit, saving repeats: the first refused save merges the outside change, the next one writes the merge. [test] `quitting_writes_the_merged_text_a_refused_save_left_behind` (`nav/embed.rs`)
- A conflict copy is merged against the history snapshot nearest both sides, and goes to the trash only after the merge is written. iCloud's `Note 2` is never taken for a copy. [test] `merges_a_conflict_copy_using_history_as_the_base`, `recognises_sync_tool_copies` (`sync.rs`)
- Converting a task note back to a line trashes the note only when the line holds all of it, and only after the line is written. [test] `converting_a_task_or_its_note_drops_nothing_the_other_cant_hold` (`tasks_state/tests.rs`)

## Locked folders
- The system may keep notifications on disk, so one for a locked note names the note and never the task's text. [review only]
- A locked note's reminder never enters the fired list on disk, and what stays in memory after locking is its note and time only. [test] `a_shown_locked_reminder_is_not_announced_again` (`reminders.rs`), memory only
- The timer file names a locked task by its note and line. [test] `a_locked_task_is_timed_without_its_words` (`task_timer.rs`)
- A task made in a locked folder gets a file name from the date: file names stay readable there. [review only]
- The agenda board's device file is plain text: no card or column of a locked note goes in it. [test] `the_agenda_boards_plain_file_keeps_nothing_of_a_locked_note` (`tasks_state/tests.rs`)

## What a note or a shared file may make Quire do
- Only `http`, `https` and `mailto` links go to the system, in their parsed form: the opener takes text that is not a URL for a file path. [test] `only_web_and_mail_links_open` (`outside_links.rs`)
- A view's folder can come from a shared file, so new notes from it pass `safe_new_note_folder`. [test] `a_note_made_from_a_board_never_lands_in_a_hidden_folder_or_outside_the_vault` (`tasks_state/tests.rs`)
- A published or served page names no note the reader may not see: not in links, views, backlinks, trails or embedded drawings. Its raw HTML passes `sanitize::note_html`. [review only]
- No recording or text goes to a provider or an on-device model while the vault has AI off (`secure_state::ai_off`). [review only]

## Reminders and the timer, shared with `quire-cli`
- `remind_bg::lock` is held from reading the fired list to saving it, or both the app and `quire-cli remind` show a reminder. [test] `the_app_and_the_command_never_both_show_a_reminder` (`remind_bg.rs`)
- The first run of the scheduled job only notes what is already due, so turning it on shows no old reminders. [test] `each_reminder_fires_once` (`remind_bg.rs`)
- Job files are line-based: a path with a control character is refused, and one with `"` for Task Scheduler, which can't quote it. systemd needs `%` and `$` doubled, cron needs `%` escaped. [test] `a_folder_name_cant_add_a_line_to_a_job_file` (`remind_bg.rs`)
- A cron job has no desktop session bus or `TZ`, so its line sets both. [test] `job_files_and_commands` (`remind_bg.rs`)
- `remind_bg::vault_key` names files and installed jobs: its hash (FNV-1a, not the standard hasher) never changes. [review only]
- The timer file is the truth, and every change to it checks that it still holds the timer last read. The entry is written to the note before the timer is cleared; one that can't be written stays as an unlogged session. [test] `the_app_and_the_cli_share_the_timer`, `a_session_that_cant_be_logged_is_kept` (`task_timer.rs`)

## PDFs, flashcards, AI and themes
- `OcrRequest::page` counts from 0, as the engine does; `CachedText` and `Jump` count from 1. [review only]
- An annotation note takes the new PDF's hash only when every highlight was found in it. [test] `review_reanchoring_keeps_the_old_sha_while_highlights_are_detached` (`pdf_state.rs`)
- A rename of an edited flashcard is written to the review log before memory changes. [test] `review_history_that_cant_be_saved_is_told_and_tried_again` (`srs_state.rs`)
- What was ticked while on-device AI was off stays off when the person turns it on: only what they pick then runs. Turning it off keeps the ticks in the file, so turning it on clears them first. [test] `turning_the_pack_on_wakes_only_what_was_chosen` (`settings/ai_local.rs`), `turning_the_pack_on_again_wakes_only_what_the_dialog_ticked` (`ai/pack.rs`)
- Windows memory is read through PowerShell, then `wmic` (gone from the newest Windows): the system call would need `unsafe`. [review only]
- The update check sends no identifiers, only `User-Agent: Quire/<version>`, and never downloads or installs. [review only]

## Opening a vault (`workspace/vaults.rs`)
- Sync starts only after the watcher runs, and notes restored before it are read again: what sync writes is merged into open notes, never overwritten by them. [review only]
- Switching vaults detaches the index at once, so a save before the deferred start reaches neither the last vault's index nor its cache. [test] `a_vault_switch_writes_nothing_more_of_the_last_vault`
- The manifest belongs to one vault: it is dropped on a switch, and the index and sync share the new one. [review only]
- `prepare_spawner` runs at normal priority, from the UI thread: an engine started by a job thread would inherit its nice 19. [review only]
- Background jobs get the vault without its keys, so they never read a locked folder. [review only]
- A file opened on its own is not a vault: its folder is not scanned or watched, Quire writes nothing beside it, and the last vault's session stays. [test] `single_file_mode_leaves_the_folder_alone`

## Saving and naming (`workspace/saving.rs`, `workspace/outside_changes.rs`, `history_ops.rs`)
- A save replaces only the text the note last read or wrote; a file that is gone is written again. [review only]
- A save tells the manifest first, then the index with the same hash. Locked notes skip this, as their stored bytes are not their text. [test] `a_save_tells_the_manifest_then_the_index`
- A failing save waits longer each time, up to 30 seconds, and is told once: each try blocks the window. [test] `autosave_backs_off_after_a_failed_save`
- A new note takes its first line as its name, but not in a locked folder: file names are not encrypted. [review only]
- A note that became a link, or lies below a linked folder, counts as removed and is never read through the link. [review only]
- A link to a note of a locked folder opens its lock screen: it is not in the index, and no new note is made in its place. [review only]
- History is written on its own thread. A failure or a panic there is told once, until a version is kept again. [test] `a_history_failure_is_told_once` (the panic: [review only])
- Insights of a note over 64 KB are worked out on a thread while the last ones stay shown; Home reads recent notes with `try_read`, as it runs every frame. [review only]
- `paragraph_link` never puts an id on a fence or `$$` line: it would break that block. [test] `paragraph_links_put_ids_where_they_belong`

## The vault as sync sees it (`vault_sync/store.rs`)
- A write or delete replaces only the bytes first read in this pass, else those the scan found, as one step with the write. A refused one corrects the manifest, or the next pass would fail the same way. [test] `a_write_refused_by_a_hidden_edit_corrects_the_manifest`
- A file that can't be read is skipped and named: never sent, sent as deleted or written over, while the rest syncs. [test] `an_unreadable_note_is_skipped_and_named_while_the_rest_syncs`
- "Not found" counts as deleted only while the vault's own folder can be listed: on an unplugged drive every file is "not found". [review only]
- Sync never decrypts: a locked folder's files travel as their `.qenc` bytes. [review only]
- A settings file arriving turns settings sync on here in the same pass, or this device would pass on deletes for files it doesn't list. [review only]
- Where the disk ignores capitals, or folds Unicode forms as macOS does, a name that opens another file is not written. [test] `names_that_differ_only_in_capitals_are_one_file_on_some_disks` (Unicode forms: [review only])
- A note deleted elsewhere goes to the vault's trash. Shared review history is removed for good: it is a copy of another device's data. [review only]
- An incoming agent's text merged with local edits gets no provenance, but is still marked untrusted when the sender said so. [test] `an_untrusted_note_stays_untrusted_on_the_next_device_whoever_wrote_it_last`
