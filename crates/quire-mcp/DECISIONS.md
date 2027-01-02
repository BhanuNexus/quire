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
- There is one `AgentStore` per actor and cap, so one caller's grant never reaches another. [review only]
- A stdio client without `--client` names itself. That name is fixed at its first request, so it can't get a new rate limit or another client's ledger by renaming itself, and its actor id ends in `?`, so it is never a verified client's id. [test] `an_unverified_client_keeps_its_first_name`
- The handshake doesn't fix the name: a bare `server/discover` would make every later request `mcp:unknown?` and escape the `[clients]` entry of the name the client reports. [test] `a_bare_discover_does_not_fix_the_client_as_unknown`
- Over stdio `ask` may use the person's AI provider without `--allow-write`: that provider is their own setting. Over HTTP it needs `notes:ask`. [review only]
- A key with the prefix `acp:` or `mcp:` is used as it is: Quire starts an external agent's MCP server with `--client acp:<name>`, so its tool calls and file requests are one actor. [review only]
- The note count in the handshake is of the notes that connection may see: the full count would tell how many are hidden. [test] `connection_info_does_not_count_hidden_notes`, `a_tag_limited_clients_handshake_counts_its_notes`
- `CallExt::basic` and `instructions::approved` default to less access, never more: without a state folder nothing is approved. [test] `instructions_need_approval_on_this_device` (`CallExt`: [review only])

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
- `keyset` needs rows sorted by a key no two rows share. A cursor made before keys is read as an offset. [test] `keyset_pages_survive_inserts_and_deletes`, `keyed_cursors_round_trip_and_old_ones_still_read`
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
