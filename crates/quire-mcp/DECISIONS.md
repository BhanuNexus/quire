# quire-mcp: decisions the code can't show

Read the section for the area you change. Each line is one decision, tagged by what holds it, as in `AGENTS.md`.

## HTTP (`http/mod.rs`)
- The server is off until the person turns it on, and its runtime is made only then. It listens on 127.0.0.1 by default and ends no TLS: remote use needs a proxy or a tunnel, and the public URL set. [review only]
- Every request to the MCP endpoint needs a bearer token, on loopback too. The body is read only after the token is checked, so a caller without one can't make the server hold `MAX_BODY`. [test] `requests_are_authenticated_and_validated` (the order: [review only])
- Against DNS rebinding, an `Origin` that is present must be the public URL's, and `Host` must be an address Quire listens on or the public URL's. [test] `origin_and_host_are_checked`
- `/oauth/token` and `/oauth/revoke` are open to anyone, so their bodies have a much smaller limit, `MAX_OAUTH_FORM`. [review only]
- Routes mounted on the same port (`HttpServer::start_with`) bring their own sign-in, and must not use `/mcp`, `/oauth/` or `/.well-known/`. Approving on a mounted consent page only decides the request: the code still goes to the browser that started it. [review only]
- A modern request's headers must repeat its body (version, method, name), or a proxy and the server could read two different requests. [test] `requests_are_authenticated_and_validated`

## Sign-in and consent (`http/oauth.rs`, `http/cimd.rs`, `consent.rs`)
- A consent request belongs to the browser that started it: a secret in an `HttpOnly` cookie, of which only the hash is kept. Knowing the request id gives no code. [test] `oauth_with_a_client_metadata_document_then_search`
- The browser's page and Quire show the same short code, so the person can check that what they approve is what they started. Its alphabet leaves out 0, O, 1, I and L. [test] `verification_codes_are_two_groups_of_capitals_and_digits` (the letters: [review only])
- One approval gives one code, across processes too: the first to create `<id>.used` wins. [test] `one_code_per_approval_under_a_race`
- At most `MAX_PENDING` requests wait, since a web page could file them in a loop. [test] `requests_are_decided_once`
- A request id is short enough to type in `quire-cli mcp approve` and too long to guess. [review only]
- Never redirect to an address the client's document doesn't list, not even with an error. Loopback addresses may differ in the port only (RFC 8252 §7.3). [test] `redirects_match_exactly_or_by_loopback_port`, `oauth_with_a_client_metadata_document_then_search`
- PKCE is S256 only, codes work once and for 60 seconds, and there is no dynamic client registration: a client without a metadata document uses a personal token. [test] `pkce_is_s256_only` (registration: [review only])
- A client's document is fetched over https from a public host, without redirects, within 5 seconds and 64 KB. `Policy::allow_http_loopback` is for tests. [test] `client_ids_must_be_https_documents_on_public_hosts`, `bad_client_metadata_is_refused`
- The name a client gives itself is shown beside its host and never trusted alone. The host is shown with a port that isn't the default, and must be ASCII, so no look-alike letters. Its `logo_uri` is never loaded: that would tell the client when the consent screen is open. [test] `client_ids_must_be_https_documents_on_public_hosts`, `oauth_with_a_client_metadata_document_then_search`
- Revoking an unknown token succeeds (RFC 7009). A revocation that couldn't be saved fails, or the client would drop a token that still works; the answer names no file, as the endpoint needs no sign-in. [test] `a_revocation_that_cant_be_saved_is_not_reported_done`

## Tokens (`tokens.rs`)
- A token is shown once and only its SHA-256 is stored. Format: `docs/formats/mcp.md`. [test] `personal_tokens_are_hashed_and_revocable`
- A refresh token used twice was copied, so its whole family ends. The refresh fails, but the revocation is saved: hence `refresh` returns a `Result` inside the locked update. [test] `oauth_tokens_are_bound_rotate_and_detect_replay`
- After a refresh the family's old access tokens work until they expire, at most an hour. [review only]
- A refresh can narrow the scopes, never widen them, and a token works only for the endpoint and the client it was issued to. [test] `oauth_tokens_are_bound_rotate_and_detect_replay`

## Who is calling (`server/caller.rs`)
- There is one `AgentStore` per actor and cap, and on this computer per session too, so one caller's grant, and what it read, never reaches another. [test] `a_reading_session_gains_nothing_from_a_writing_one_beside_it`, `what_a_session_read_still_counts_after_it_moves_to_another_server_and_only_for_it`
- A stdio client without `--client` names itself. That name is fixed at its first request, so it can't get a new rate limit or another client's ledger by renaming itself, and its actor id ends in `?`, so it is never a verified client's id. [test] `an_unverified_client_keeps_its_first_name`
- The handshake doesn't fix the name: a bare `server/discover` would make every later request `mcp:unknown?` and escape the `[clients]` entry of the name the client reports. [test] `a_bare_discover_does_not_fix_the_client_as_unknown`
- Over stdio `ask` may use the person's AI provider without `--allow-write`: that provider is their own setting. Over HTTP it needs `notes:ask`. [review only]
- A key with the prefix `acp:` or `mcp:` is used as it is: Quire starts an external agent's MCP server with `--client acp:<name>`, so its tool calls and file requests are one actor. [review only]
- The note count in the handshake is of the notes that connection may see: the full count would tell how many are hidden. [test] `connection_info_does_not_count_hidden_notes`, `a_tag_limited_clients_handshake_counts_its_notes`
- `CallExt::basic` and `instructions::approved` default to less access, never more: without a state folder nothing is approved. [test] `instructions_need_approval_on_this_device` (`CallExt`: [review only])

## One server for the sessions on a vault (`shared/`)
- A session's terms (may it write, its `--client` key) are its first line on the socket and never change. They are a claim, as the command's flags are: whoever can open the socket is the same user and could start `quire-cli mcp --allow-write` too. The folder that holds the socket is open to that user only. [test] `one_server_answers_at_a_meeting_point_and_leaves_once_it_is_empty`, `each_change_is_recorded_under_the_session_that_made_it`
- The server runs with the rights of the session that started it. A session that can't write to the vault itself may be confined, so it gets its own server: it would gain writing from another's, or start one that can't write for the others. So does one that may fetch private addresses. A session confined only in its network can still have `capture` fetch a public page. [review only]
- Sessions meet only with the same program file, vault, API keys, proxy and `QUIRE_` variables, as a server answers with its own environment. The name of the meeting point is a hash of these, and keys never cross the socket. [test] `one_server_answers_at_a_meeting_point_and_leaves_once_it_is_empty`
- The server tells the relay what the session's next server must know (the name it first gave, what it read), before each answer. Without it, stopping the server would let an agent change its name, or write from an untrusted page as if it had not read it. [test] `a_session_keeps_the_name_it_first_gave_when_it_moves_to_another_server`, `what_a_session_read_still_counts_after_it_moves_to_another_server_and_only_for_it`
- After a loss the relay repeats a read once, so one that stops every server can't go on for ever, and never a change: that is answered `outcome_unknown`. After three losses in a minute the session serves itself. [test] `a_question_that_stops_the_server_twice_is_given_up`, `a_read_is_answered_and_a_change_is_called_uncertain_when_the_server_stops_in_between`, `a_session_serves_itself_when_the_shared_server_keeps_stopping` (`apps/quire-cli/tests/shared_server.rs`)
- Windows has no shared server: limiting a named pipe to one user needs `unsafe` code. [review only]

## Approval in the client (`mrtr.rs`)
- It widens what a client may do, so a policy file turns it on only once the person approved that file on this device, and never for an unverified client. [review only]
- The sealed state binds the caller, the call and its arguments, the version and a 10-minute expiry. Every way it fails to open is `Unreadable`, so a client learns nothing more. [test] `states_bind_principal_request_and_time`
- A `Sealer` makes its key at the first state it seals, from random numbers only. Without them it seals nothing and keeps no `mrtr.key`, and tries again at the next state. [test] `no_state_is_sealed_without_random_numbers`, `a_key_is_made_and_kept_only_from_random_numbers`

## The index shared with the app (`Server::with_shared_index`)
- The workspace's index moves from vault to vault. It must hold this server's vault before a request, with the same count of vault changes after it; else the answer is `vault_switching` and nothing that was read leaves. Updates carry that count and are dropped once it is old. [test] `a_session_on_a_shared_index_never_sees_another_vaults_notes`
- A vault with no place on disk can't be checked against a shared index, so such a server never answers. [review only]
- The workspace reads the PDFs into a shared index, never the server. [test] `a_server_on_a_shared_index_writes_no_pdf_text`
- A changed link, or a note swapped for a link between the event and the read, is a removal: never read through it. [test] `tests/symlinks.rs`
- `Server::with_config` fits the meaning model before it answers, for tests. `open_with` answers by keyword until it is fitted in the background, and says so. [test] `search_says_when_meaning_is_still_loading`
- PDFs are read in the background at start, and a page counts as done once a search can find it. [test] `the_server_answers_while_it_reads_200_pdfs`

## Locks in tools (`tools/`)
- `ToolCx::visibility` takes the index's read lock the first time. Code that holds that lock calls `visibility_in` first, as `links` and `hierarchy` do before their walks. [review only]
- `Visibility` is for paths from the index or a listing. A path an agent named, the ledger's or a proposal's needs the full check, which follows links. `search` and `ask` run that check again on each source they quote. [test] `ask_drops_a_source_the_full_check_refuses`
- Under the index's read lock, `neighbors` keeps a path and a number for each note beyond `limit`, and no more. [review only]
- `add_link` resolves its target as the caller: a hidden note reads as missing. Walks never pass through a hidden note, and two notes that share only a hidden parent aren't siblings, as either would show that it exists. The types `links` lists come from visible notes only. [test] `typed_links_and_hierarchy_for_a_limited_client`, `siblings_under_a_hidden_parent_are_not_reported`
- A rename is hidden when either of its paths is. [test] `recent_activity_hides_a_rename_into_a_hidden_place`
- A version with no record of its maker is by `unknown`, never `human`: an agent's shell could have written it. [test] `a_note_no_record_covers_is_by_unknown`

## Subscriptions (`subs.rs`, `stdio.rs`)
- Visibility is asked again for every notification, so a policy change applies to open subscriptions. [test] `hidden_uris_are_neither_subscribed_nor_announced`
- Legacy clients are promised no list notifications, and over HTTP no streams. [review only]
- On stdio, requests that change the connection are handled on the reading thread, in order; the others may be answered out of order. At the end the workers finish, then the subscriptions, then the writer. [review only]

## Results and versions (`bounds.rs`, `served.rs`, `protocol.rs`)
- Tokens are estimated as bytes / 3, which counts too many for prose, so a result never exceeds its bound. [review only]
- `keyset` needs rows sorted by a key no two rows share. A cursor by key and one by place are never read as each other. [test] `keyset_pages_survive_inserts_and_deletes`, `a_cursor_by_key_round_trips_and_is_never_mixed_with_one_by_place`
- A saved view has its own order, which its rows don't carry, so its cursor holds a position. A grouped view has no cursor. [review only]
- A bare number shorter than 13 digits is refused as a time: `7` has no unit, and ten digits look like Unix seconds. In `until`, a date takes in that whole UTC day. [test] `times`, `until_a_date_means_the_end_of_that_day`
- The served cache never stores an empty entry: it would give a later merge a wrong base. [review only]
- An edit that finds its place by text can be made again on a newer version of the note; `insert`, by line number, can't. [test] `insert_by_line`
- Replacing a block keeps its `^id`, or links to it would break. [test] `sections_by_heading_and_block`
- `schema!` keeps a schema as text in the binary and parses it at start: what `json!` expands to took about 0.2 MB more. [test] `schema_matches_json`

## Web pages (`capture.rs`)
- Images are saved as the caller, one write each, within its policy and limits, leaving one file and one write for the note. The rest stay links. SVG is never saved. [test] `capture_images_ignore_policy`
- An image already in the vault is reused only if the caller may read it. [review only]
- `require_folder` suggests `mkdir` only when the folder above is there: on a drive that isn't connected it would make an empty vault on the wrong disk. [test] `mkdir_is_suggested_only_when_the_parent_folder_is_there`

## The evaluation (`eval/`)
- The `synthetic-edits` suite comes from a seed, and old values stay in the notes as distractors. LongMemEval-S is not in the repository: the person supplies the file. [test] `the_synthetic_suite_is_deterministic` (the rest [review only])

## Write tools (`tools/write/`)
- An edit made against an older version goes on the current text when it finds its place by text and still fits; the result says `rebased`, with a diff of what changed in between. Otherwise it is `version_conflict`, with that diff and, if a three-way merge is clean, the merged text. [test] `edits_use_optimistic_concurrency`
- An agent with its own suggestion waiting for a note edits that suggestion, and names the suggestion's version as `expected`: the store then replaces its text instead of merging the edit in a second time. [review only]
- A change approved in the client is written as the person, with the agent recorded as its source. If the note changed while they decided, they are asked again about the new change. [test] `approval_in_the_client` (the second part: [review only])
- After a write, the index takes the note with `read_regular`: a path that is a link is removed from it, never read through. [test] `a_write_to_a_link_never_indexes_through_it`
- `revert` names only notes the caller may see, and is a suggestion in agent zones too. [review only]
- An argument has one name; another spelling is `invalid_args`, never ignored. A lone text is taken for a list of one. [test] `tests/arguments.rs`

## Tests that compare (`tests/`)
- `KNOWN_GAPS` and `OVER_BUDGET` fail in both directions: a new gap, and a listed one that is gone. `QUIRE_SHOW_GAPS=1` prints today's. [test] `every_list_tool_is_bounded_or_a_known_gap`, `listings_make_no_storage_call_per_note_or_are_known_gaps`
- `tests/visibility.rs` ignores order, as notes of equal rank come in any order, but compares scores. With a limit under 10, which equal note makes the cut varies, so only the number of items and lines is compared: a hidden note that took a place still shows. Meaning search is off in both vaults, as a view that hides notes has none. [test] `read_tools_never_tell_a_vault_with_hidden_notes_apart`
- The meaning model is fitted on every note, so a caller whose view hides one gets nothing from it: no hits, no choice of sentences in `ask`, no abstaining. [test] `meaning_on_with_hidden_notes_answers_as_the_plain_vault_without_meaning`
- A line break in `where` would add view keys: `sort` and `limit: 1` could pick a hidden note before it is hidden, which tells that it exists. [test] `read_tools_never_tell_a_vault_with_hidden_notes_apart`
- macOS reports files written just before the server started, after the load read them. Such an event for an unchanged note keeps the note's time. [test] `a_late_watcher_event_for_an_unchanged_note_keeps_its_time`
- While the app rewrites the startup cache, a server only reads it, and a missing or half-written file costs reading notes, never a wrong answer. [test] `a_server_starting_while_the_app_rewrites_the_cache_answers_as_a_cold_one`
- The budget of `tests/bench.rs` is for release builds on 10,000 notes (`docs/design/0.9.md` §9); `QUIRE_BENCH_ENFORCE=1` makes it fail when over. [review only]
- `tests/capture.rs` compares with a golden file: `QUIRE_BLESS=1` records it again, after reading the diff. [test] `a_fixture_page_becomes_an_untrusted_note_with_its_images`
