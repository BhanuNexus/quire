# AGENTS.md: quire-ai

The app's side of on-device AI: which models exist, downloading and checking them, and starting and talking to the
separate `quire-ai-engine` process. No inference code belongs here. Without the `client` feature only `protocol`,
`toolcall` and `wav` are built, which is all the engine links.
Design: `docs/design/0.9.md` §D, `docs/design/0.14-local-ai.md`. Formats: `docs/formats/model-catalog.md`,
`docs/formats/engine-protocol.md`.

## Network and privacy (P6)
- Nothing here starts on its own: the app calls `Downloader::fetch` when the person presses Download, and the engine
  starts at the first request. [review only]
- A file downloads only when its hash and size are pinned. `packaging/pin-models.py` fills them in before a release.
  [test] `mirrors_keep_path_and_hash_and_unpinned_models_never_download`
- Model downloads are https at every hop. The pinned hash protects the bytes; https also keeps private what is fetched.
  [test] `model_downloads_are_https_only_except_on_this_computer`
- The one exception is a server on this computer, which the tests start. ureq follows none of its redirects; `call` does,
  each through `get`, so a hop away from this computer must be https. [test] `a_local_servers_redirect_away_must_be_https`
- OCR, transcription and embeddings read files and text on this computer and send them only to the engine's stdin.

## What may run or load
- The engine is hashed before every start, not once: a file swapped with its modification time put back is caught.
  [test] `a_swapped_binary_is_refused_even_with_its_old_modification_time`
- The engine next to the app must have the hash it was packaged with. [test] `a_bundled_engine_that_fails_its_check_is_never_started`
- A release build packaged without an engine ignores one next to the app: it was left by an older version, and would hide the
  downloaded one. To add one by hand, use "Install from file…" or `QUIRE_AI_ENGINE`.
  [test] `an_engine_left_beside_a_build_packaged_without_one_is_ignored`
- `QUIRE_AI_ENGINE` is the person's own build and is not checked. Development builds have no pins and check nothing.
- `verify_for_load` is the only check of model files at load: the engine is sent `sha256` and does not use it. Losing a
  stamp is harmless, as it only costs a hash at the next load. [test] `a_swapped_model_file_is_refused_before_it_loads`
- `LocalSetup::verify_files` is on in the app. Turn it off only for test engines whose models are not files. [review only]

## Downloads
- The engine is pinned to one version of Quire, so after an update the one on disk is not ready (`EngineReadiness`) and
  downloading it again replaces it. [test] `downloading_the_engine_again_replaces_the_one_from_another_version`
- A download that fails for want of a network says so without the system's error text, which stays in `cause`.
  [test] `a_download_while_offline_says_so_in_plain_words`
- A 404 or 410 is not retried: the remedy is a release with a new pin. [test] `a_file_gone_at_its_source_stops_at_once_with_one_message`
- A 416 means the server thinks the part is complete; the hash check decides.
- The time limit grows with the file's size, so a server that trickles a byte now and then is given up on too. What
  arrived is kept. [test] `a_trickling_server_is_given_up_on_and_the_part_is_kept`
- `install_from_files_if` asks `accept` before it copies anything. The CLI refuses a voice model that way.
- Windows flushes only a handle opened for writing, so `place` reopens the part to sync it.

## The engine process
- A caller that cancels hears at once; the engine gets five seconds to end the request and is then killed. An engine
  that goes quiet in a request is killed too, so a stuck model never holds up the app.
- A request that crashed the engine is not retried, because it would likely crash it again. Half a reply that was shown
  is never started again.
- A clean exit is the engine's own idle exit, not a crash.
- The engine runs under `nice` because setting a child's priority needs `unsafe`.
- Call `prepare_spawner` once, from a thread at normal priority. On Linux a child inherits its parent thread's priority,
  background jobs run at nice 19, and a priority cannot be raised again without privileges.
  [test] `the_engine_starts_at_its_own_priority_from_a_lowered_thread`
- An engine that stops under a reply was most often ended by the system for memory, so chat says so.
- Free memory is read where that is cheap: Linux and Windows. macOS gives `None`, and the pack dialog says how much
  memory writing uses. Unknown never refuses a model. [test] `free_memory_is_read_and_checked`

## Tool calls (`toolcall`): safety
- A call is returned only when the repaired text is a whole JSON object with a tool name. Anything else is an error, and
  the caller must not run any part of it. [test] `refuses_what_it_cannot_be_sure_of`
- `closed_by_the_model` is true only for an end tag the model wrote: never for a reply that was cut off, a block ended by
  the next `<tool_call>`, or a reply that is only JSON. Only then are missing brackets added.
- Callers refuse every call of a reply that stopped at its token limit. [review only]
- In the XML form the tool's schema gives each value its type. A typed value that is not JSON is an error, since a tool
  would otherwise drop it and use its default. [test] `xml_calls_are_typed_by_the_offered_schema`

## Voice notes (`wav`)
- They are WAV because no pure-Rust Opus encoder is mature enough to ship: 16 kHz mono is 32 KB a second.
- A WAV header is untrusted: rate, channels and length are bounded, since a player resamples to the speaker's rate and a
  tiny claimed rate would ask for a huge buffer. [test] `an_untrusted_header_cannot_ask_for_a_huge_buffer`
