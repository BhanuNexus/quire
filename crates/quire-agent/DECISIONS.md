# quire-agent: decisions the code can't show

Read the section for the area you change. Each line is one decision, tagged by what holds it, as in `AGENTS.md`. File formats: `policy.md`, `proposals.md`, `ledger.md`, `provenance.md`, `statements.md`, `inbox.md`, `agent-state.md` and `shared-review.md` in `docs/formats/`.

## Actors (`actor.rs`)
- Quire assigns an actor's id. What a client says about itself (`ClientInfo`) is shown and never used for permissions. [review only]
- A client without a Quire-assigned key gets an id ending in `?`, so it can't be the id of a verified one. Its `[clients]` entry, found without the `?`, can narrow and never widen. [test] `client_entries_cap_and_add_zones`, `the_read_rules_are_what_effective_mode_does`
- Anyone with a shell, an agent too, can run `quire-cli`, so a command's actor is `human?`. [test] `a_suggestion_accepted_by_a_command_is_not_recorded_as_the_person`
- A change a person approved in the agent's own app is the person's, with the agent in `accepted_from`. What that agent was given still decides its sources. [review only]

## Paths and what an agent may see (`vault_path.rs`, `store.rs`, `visibility.rs`)
- Policy applies to the path as named and to the file it reaches through links; the stricter wins. A link that leads nowhere is refused. [test] `links_are_checked_where_they_lead`
- `.quire` passes `canonical_path` only so that policy can deny it with a clear error. `vault_file`, for paths other people wrote, refuses it. [test] `hard_rules_grants_and_bad_paths`, `forged_ledger_lines_never_write_hidden_absolute_or_other_devices_paths`
- The store opens the vault without its keys: agents never read a locked folder, even one the person has unlocked. [test] `locked_folders_are_invisible_to_agents` (`quire-mcp`)
- Locking a folder deletes this device's suggestions for its notes, the archived ones too: they hold its text. [review only]
- Zones match without regard to case and in NFC, the safe direction for a deny zone. The shortcuts for ASCII answer the same. [test] `zones_match_in_either_unicode_form`, `ascii_shortcuts_agree_with_the_unicode_path`
- No mode at all is a denial. [review only]
- A note shown by `Visibility` and hidden by `effective` is a leak, so a reference of the rules is checked against both. The generator leaves out links, which have a test of their own, and grants, which only limit writes. [test] `the_read_rules_are_what_effective_mode_does`, `a_note_below_a_symlinked_folder_is_hidden`
- `Visibility` hides what is below a linked folder but doesn't check whether the note file itself is a link: that would cost a call per note. The vault listing and `VaultEvent::regular` keep links out of the index; anything else that adds paths to the index must too. `search` and `ask` do the full check on what they quote. [review only]
- A client limited to tags is judged by the index record's tags, which lag the file by the watcher's delay. This is the one place `Visibility` is looser; `view` checks the file. [review only]
- A folder's lock is checked with two `exists` calls and its link with one, per folder and never per note. [test] `listings_make_no_storage_call_per_note_or_are_known_gaps` (`quire-mcp`)
- Two callers with one `Visibility::fingerprint` share index views, so a new read rule goes into the fingerprint, or one sees the other's notes. Raise `RULES_VERSION` when its meaning changes. Zones go in as ordered: at a tie the later one wins. [test] `equal_fingerprints_give_equal_answers`, `a_rule_that_changes_an_answer_changes_the_fingerprint`
- A `Predicate` called with `false` runs under the index's write lock: it answers `None` for an unchecked folder instead of calling storage. [review only]

## Policy and approval (`policy.rs`, `policy_edit.rs`, `approval.rs`, `instructions.rs`)
- Approving names the hash the person was shown and is refused if the file changed since. Writing the policy in Settings approves it at once: the person made it here. [test] `approvals_cover_exactly_what_was_shown`, `a_policy_widened_on_one_device_waits_for_approval_on_another`
- Losing the role `raw` or `private` is a widening, because roles decide trust. So are AI back on, a revoke taken back and a longer or missing allow list. [test] `relabelling_raw_or_private_is_a_widening`, `turning_ai_back_on_is_a_widening_and_turning_it_off_is_not`, `taking_back_a_revoke_is_a_widening_however_it_is_done`, `a_longer_or_missing_allow_list_is_a_widening`
- Changed instructions are not served until approved here: agents get `PENDING_MESSAGE`. [test] `found_case_insensitively_gated_and_started`
- Settings edits the policy with `toml_edit`, so the person's comments, order and unknown keys survive. [test] `edits_keep_comments_and_unknown_keys`
- A policy or state file from a newer Quire is read for what this version knows and never rewritten. [test] `state_round_trips_and_keeps_unknown_keys` (the policy file [review only])
- Revoking a client also logs its reads, so a comeback is visible. [review only]

## Untrusted text (`fence.rs`, `store.rs`)
- Everything that hands untrusted text to a model uses `fence`: MCP `view` and `resources/read`, ACP file reads, the ingest prompts. Spaces after `<` and any letter case count as the tag. [test] `closing_tags_in_any_case_are_escaped`
- A skill installed from someone else has its source recorded beside it and stays untrusted data. [review only]
- For a note the log doesn't know, a version without a record, the person's batches and a version from another device don't clear an untrusted mark. [test] `what_an_agent_writes_after_reading_untrusted_text_is_untrusted_for_the_next`

## Writing (`submit.rs`, `store.rs`)
- A change set is applied whole or proposed whole. A rename that would rewrite links in a note the agent may only suggest changes to is a suggestion. [test] `edits_to_human_notes_become_proposals_and_leave_the_file_alone`, `a_rename_that_rewrites_links_in_the_persons_notes_is_a_suggestion`
- When another program saves a note in the middle of a batch, the rest stops. What was written stays, with its history and ledger entries, so it can be undone. [review only]
- A binary file can't be a suggestion: it is written only where the agent may create files directly. [test] `attachments_follow_policy_and_limits`
- The write limit counts across processes in a small file. A race can lose a count: the limit is a brake, not a guard. [review only]
- The ledger is a record, not the write: failing to log never undoes a change, and the person is told once. [test] `a_change_the_ledger_cant_record_is_told_once`
- A note that can't be read (held open on Windows, no permission) is never reported as missing. [test] `a_note_that_cant_be_read_is_not_reported_as_missing`
- Without randomness from the system, `ids.rs` uses the time and a counter: an id must be unique, not secret. Never use it for a key. [review only]

## Proposals and review (`proposal.rs`, `ops.rs`, `review.rs`)
- Every save of a decision or an amend checks `updated`, because the app, an MCP server and the command line are separate processes. [test] `an_amend_keeps_decisions_made_meanwhile`, `hunks_are_accepted_one_by_one_and_the_proposal_settles`
- The proposal is saved before the note: a decision that lost a race writes nothing. If the note can't be written, the proposal is put back. [test] `a_proposal_is_recorded_before_its_note_is_written_and_restored_when_the_write_fails`
- Accepting checks the paths and the agent's deny zones again: a proposal can come from another device, and the person accepting doesn't open a private zone. [test] `mirrored_proposals_with_bad_paths_or_actors_are_not_taken_in` (paths; the zone [review only])
- "Accept all" never applies a conflict. [test] `rebase_marks_conflicts_and_accept_all_leaves_them`
- A hunk's id is made from its content, so a decision survives a rebase. The hunks still waiting are stored too: a line diff can align repeated lines differently once some are applied. [test] `property_any_order_or_subset_matches_applying_it_at_once`
- A rejected line hides only the same words: letter case, spacing and closing punctuation may differ, a digit or a word may not, or a corrected date would be hidden. Similarity only finds the place. [test] `property_a_changed_digit_date_number_or_word_is_never_hidden`, `property_trivial_rewordings_stay_hidden`
- Hunks over 200 lines are compared by exact lines: the similarity is quadratic. [review only]
- An agent's title, reason and sources are untrusted: show them as plain text. [review only]
- Archive folders are tried month by month, since storage lists files and not folders, and one month ahead for clocks that disagree. [review only]

## Undo (`revert.rs`)
- Changes are undone newest first, each by a three-way merge, so lines typed between two agent writes stay. An overlap becomes a proposal; conflict markers are never written. [test] `a_revert_keeps_a_human_edit_between_agent_writes`, `reverting_an_agent_run_keeps_the_persons_later_lines`
- Applying a plan reads each note and checks each path again. [test] `review_revert_apply_rechecks_current_text` (the paths [review only])
- The person's own writes are undone only as a batch they ran, never by actor or time. [test] `review_human_batch_can_be_reverted`
- A change from another device's ledger is undone directly only where that agent could have made it here; else the undo is a suggestion. Agents never revert directly. [test] `another_devices_agent_change_to_a_persons_note_is_undone_only_by_review` (the last part [review only])

## Review shared between devices (`shared.rs`)
- Any device with the vault key could write any shared file, and nothing is signed. What a reader checks is in `shared-review.md`. A device's name is its own claim and is shown as one. [test] `forged_ledger_lines_never_write_hidden_absolute_or_other_devices_paths`
- A device exports from its own record, never from the shared copy of its folder, which another device could have edited. [test] `this_devices_decisions_file_is_rebuilt_from_its_own_record`
- Decisions are only added and merge the same way in any order, so every device ends with the same outcome. Importing one never writes a note, so its text is applied once. [test] `both_devices_deciding_at_once_converge_and_apply_text_once`
- `MAX_FILE` stays well under sync's 10 MB: a file that grew past that would look deleted to every device. [test] `big_proposals_are_packed_and_old_history_leaves`
- `LOG_PART` is small because sync uploads a changed file whole and keeps every version of it. A ledger month already shared in 4 MB parts keeps them: splitting it again would upload all of it once more. [test] `a_growing_ledger_month_changes_only_its_last_small_part_and_is_read_in_order`, `a_month_shared_in_large_parts_goes_on_in_large_parts`
- A proposal settled by another device says so and can be reopened. [test] `a_suggestion_settled_by_another_device_says_so_and_can_be_reopened`

## Watching (`watch.rs`)
- The vault watcher ignores `.quire/`, so proposals, findings and the shared policy have a watcher of their own. Its events only say "look again". On macOS `FSEvents` can report old changes late. [test] `notices_a_new_proposal_file`

## An agent's own tools (`tool_watch.rs`, `session_report.rs`)
- A change is the agent's only when its tool names the note. One made while its command ran is `ItsCommand`; any other is `Anyone`, and undo by session leaves it unless asked. [test] `what_you_typed_while_the_agent_was_idle_is_told_apart_and_left_alone`
- A change belongs to the sessions whose commands were running, not to one left open. [test] `a_change_belongs_to_the_session_whose_command_ran`
- A tool call is marked before it starts, and a write's mark goes before the end of a turn looks for changes: a refused edit must hide nothing. [test] `the_app_leaves_a_file_to_the_tool_that_is_writing_it`, `an_edit_that_was_refused_hides_no_later_change`
- What was typed while a tool waited for permission, or before an edit that failed, is `Anyone`: `ToolEnd` says when the tool really ran and what it found. [test] `what_you_typed_while_claude_waited_for_permission_is_yours`, `what_you_typed_before_an_edit_failed_is_yours` (`quire-cli`)
- A hook knows its session, so what another session read doesn't mark what this one writes. An MCP connection doesn't, and counts for every open session of its agent. [test] `a_store_for_one_session_uses_what_that_session_read`

## Sentences found false (`false_claims.rs`, `origin_index/resting.rs`)
- Only recorded links are followed. What an agent wrote after reading the claim is a maybe, listed apart and never marked in the note. [test] `what_was_only_read_counts_when_it_speaks_of_the_same_things`
- A source named without the sentence counts only when the words match, and so does what follows from it. [test] `what_was_built_on_a_claim_is_found_step_by_step`
- The sentence that is true instead, and one the person said still holds, end the trail. [test] `the_true_sentence_never_rests_on_the_false_one`, `what_rests_on_a_sentence_that_still_holds_is_left_alone`
- A short sentence named in another note is another sentence. [test] `short_words_named_in_another_note_are_another_sentence`
- A rewording after the mark is the repair, so it doesn't rest on the claim. [test] `a_rewording_from_before_still_counts_and_a_correction_does_not`
- A command can't replace or end the person's mark, [test] `a_command_can_raise_doubt_and_cannot_end_the_persons`. Its correction reaches agents fenced. [review only]
- A refusal leaves out what is true instead when it comes from a note the agent may not read. [review only]
