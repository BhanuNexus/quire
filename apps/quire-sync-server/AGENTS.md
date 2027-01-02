# AGENTS.md: quire-sync-server

The optional self-hosted sync server: an HTTP API (`src/lib.rs`) over an encrypted revision log in SQLite (`src/store.rs`).
It orders revisions, refuses pushes made against a stale head and wakes waiting devices. It never sees note text or names.
Depends on: quire-sync. Edition: both (P5). Routes and wire format: `docs/formats/sync-protocol.md`; environment variables and
how to run it: `docs/self-hosting.md`.

## Invariants

### Who may do what
- Everything stored is an opaque id, a number, ciphertext, or what a device publishes about itself (its name is sealed).
  [test] `data_survives_a_server_restart` looks for readable names and text in the database file
- Every `/v1` route except `info` needs a token. A new route goes inside the `require_token` and `require_protocol` layers of
  `app_with`; only `/health` and `/v1/info` stay outside. [review only]
- Tokens are compared in constant time, as SHA-256 hashes, so timing says nothing about the token. [review only]
- A device token is 256 random bits, stored only as its SHA-256: a stolen database gives no working token. `Debug` never prints
  a token. [test] `debug_output_never_holds_a_token`
- A device gets a token once. Otherwise whoever holds the server's token could enroll a device again and take over its identity.
  A removed device never gets another. [test] `the_servers_token_cannot_take_over_a_device_that_has_its_own`,
  `removing_a_device_refuses_its_token_and_its_old_key`
- Only the server's token makes device tokens. In a space at protocol 3 that is all it can do; every other request needs a
  device token. [test] `upgrading_binds_headers_takes_device_tokens_only_and_tells_old_clients_to_update`
- A device token is good for its own space, and pushes revisions and publishes a record as its own device only.
  [test] `a_bad_batch_is_refused_whole_and_stores_nothing` (batch push); the record and the single push are [review only]
- A row made by a removal or a device record, for a device that never had a token, holds the hash of a random token nobody was
  given (`hash_no_token_has`), and `enrolled` says whether the token is the device's own. [review only]
- A client older than its space's minimum hears "update Quire" (`426`) before anything about its token, so the person learns
  what to do. The minimum is never lowered. [test] `a_0_8_client_syncs_until_the_space_needs_0_9`
- Once the vault's key changed, only revisions sealed under the newest key are stored; a lagging device takes the key and sends
  again. Key records are compare-and-swap, one per epoch. [test] `two_key_changes_at_once_one_wins`,
  `a_key_change_during_a_chunked_first_sync_seals_the_rest_anew`

### Answers
- A refusal is answered before the body is read, and `answer_then_drain_unread_body` then reads the rest, up to a whole batch
  or 10 seconds. Closing a socket with bytes unread makes the system reset it (macOS at once, Linux when the client writes
  again), and `ureq` sends its whole body before it reads: a removed device saw "connection cut", not "this device was removed".
  The `http-body` dependency is for this relay. [test] `a_large_body_refused_unread_still_gets_its_answer`
- A batch body may be twice what a client sends, so a client never meets the limit; a proxy in front may refuse less (`413`), and
  the client then halves its batches. [test] `a_proxy_refusing_large_bodies_halves_the_batches_for_the_session`
- A page of changes stops after about 8 MiB of sealed data, because attachments make big revisions; the client asks again until
  it reaches `latest`. A file's history is its newest 500 revisions, fewer past about 64 MiB. [review only]

### Storage
- A batch is one transaction, refused whole or answered per revision. The same revision sent again, after its reply was lost, is
  accepted at the position it has; the same ids with other bytes or from another device are a conflict.
  [test] `a_batch_is_one_transaction_with_an_outcome_per_revision`
- Compaction keeps at least two revisions of each file: a deleted note's head is its tombstone, and the one before holds its
  last text. A device whose cursor is older gets each file's newest revision and merges from what it last synced, as after any
  long pull. Design: `docs/design/0.13-sync.md` §1. [test] `a_deleted_note_keeps_its_last_text_even_when_one_version_is_kept`,
  `compaction_on_the_server_and_a_device_that_was_offline`
- Old databases keep opening. `tests/fixtures/sync-0.13.sqlite` was written by the store code of 0.13.3 (rusqlite 0.41.1, bundled
  SQLite 3.54.1): one space, three revisions of two files from two devices, an enrolled device, a device record, a removed
  device, a key change to epoch 1 and a raised minimum. Never regenerate it. The tests copy it, because opening writes a WAL
  beside it. [test] `a_0_13_database_opens_unchanged_and_serves`

### Running it
- The server speaks plain HTTP: it listens on 127.0.0.1 by default and an HTTPS proxy goes in front. The container listens on
  every interface inside, so publish it as `-p 127.0.0.1:8787:8787`, never `-p 8787:8787`. [review only]
- The image has no curl, so `healthcheck.sh` asks `GET /health` through bash's `/dev/tcp`, on 127.0.0.1 when the server listens
  on a wildcard address. [review only]

## Tests of mixed fleets
- `app_0_8` and `app_0_13` serve the API as those versions did, for tests only. Keep them as they are.
