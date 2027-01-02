# AGENTS.md: quire-ai-engine

The separate process that runs on-device models: JSON lines on stdin, answers on stdout. All inference code (candle,
ocrs, hayro, tokenizers) lives here and nowhere else, so a model that fails or runs out of memory takes this process
down and never the app. The app's side is `crates/quire-ai`.
Protocol and behaviour: `docs/formats/engine-protocol.md`. Models, memory, speed: `docs/formats/model-catalog.md`. Qwen 3.5's
formulas, sources and deviations: `docs/design/0.14-local-ai.md` §3 and "As built".

## The request loop (`lib.rs`)
- Model work runs on one worker thread, so `cancel` and `status` are answered while a model runs. A panic in model code
  ends that request, not the engine.
- One language model at a time: two never share memory. [test] `one_language_model_at_a_time`
- `mem_bytes` of a language model is the weights as they are in the file. The KV cache comes on top.
- Bump `ENGINE_COMPUTE_VERSION` only when the numbers a model gives change: a formula or its order, how weights are read
  or dequantized, the tokenizer or a chat template. The reference checks must then run again before a release. Do not bump
  it for a release, a refactor that keeps the numbers, or another kind of model. [review only]
- Packaging reads that line as text. [test] `the_compute_version_is_written_as_packaging_reads_it`

## Prompts and replies (`template.rs`)
- The templates are written out, not interpreted from the model's Jinja, and must give its exact bytes, key order
  included. [test] `renders_qwen35_like_the_published_template`, fixtures by `packaging/qwen35-template-fixtures.py`
- Text from a note, a tool, a person or the model goes in through `Prompt::content` and can never become a control token
  or open a block. [test] `control_tokens_in_content_stay_text`
- `push_unescaped_document` is only for the reference check, which reads a plain document.
- Escaping adds one zero-width space to the run after a tag's `<`, even an empty run, and unescaping takes one away from
  every run that has one. So both find the same places and any text comes back byte for byte. [test] `escaping_round_trips_any_text`
- The last six `STRUCTURE_TAGS` are Qwen's other added tokens that are not special. The tokenizer matches them in content too.
- A call in a reply that stopped at a limit is never run, and no bracket is added to one the model didn't close.
  [test] `cut_off_calls_are_never_run`
- Bare JSON is a call only when it names an offered tool. After a `<tool_response>` that the model writes itself, the
  rest is dropped: it is imagining the result. [test] `small_model_replies_parse_as_expected`
- Qwen 3.5 keeps the empty think block on turns after the last user message, so the history only grows in an agent run.
  The prompt-reuse snapshot needs that.

## Running models (`models.rs`, `whisper.rs`)
- A prompt that is too long loses its oldest turns first. It is read in chunks so that the attention matrix stays small.
- Texts are padded 16 at a time but run 4 at a time. The padding decides a vector's last bits, so changing the 16 changes
  numbers; changing the 4 doesn't. [test] `texts_padded_together_embed_the_same_a_few_at_a_time`
- ocrs reads up to 20 text lines at once on every core, which took 1.3 GB for a full page. It is given 4 lines a thread
  instead: the same text and about the same speed for under half the memory.
- The prompt-reuse snapshot is in memory only, and unloading the model drops it.
- Qwen 3.5's presence penalty is for plain chat: in JSON and tool calls, repeating a key is right.
- Images and PDF pages are untrusted: a page's size comes from the file. One with a 20,000 pt box asked for 17 GB.
  [test] `a_huge_media_box_renders_small_and_odd_ones_fail_cleanly`
- The `metal` feature (Apple GPU) is for the macOS release build only.
- Tokenizers use fancy-regex, not the onig C library, because Qwen's pre-tokenizers need look-ahead. Qwen 3.5's pattern is
  from llama.cpp's `src/llama-vocab.cpp`, and the expected splits are Python `regex`'s.
  [test] `the_pure_rust_regex_backend_splits_like_qwen35_expects`
- `mel.rs` is candle's spectrogram (to within rounding on ARM) without its copy of the whole result for each thread. Keep its
  copyright and licence lines. [test] `the_spectrogram_is_candles_within_rounding`
- Safetensors files are read one tensor at a time, because candle's reader holds the file and the tensors together.
  [test] `tensors_read_one_at_a_time_are_candles_bit_for_bit`
- The Whisper mel filters are computed here, not downloaded. [test] `mel_filters_match_librosa_0_10_2`

## Weights (`qwen3.rs`, `qwen35.rs`, `deltanet.rs`)
- `qwen3.rs` is adapted from candle-transformers 0.11.1, `models/quantized_qwen3.rs` (MIT or Apache-2.0). Keep its
  copyright and licence lines.
- The token table stays quantized, and on x86 only `Q8_0` is repacked by default. Why, with numbers: `model-catalog.md`.
- Sizes in a model file are untrusted: bound them before allocating. `qwen35::limits` is well above the released models
  and small enough that no product overflows. [test] `hostile_sizes_are_refused_before_allocating`
- A layout that no source proves is refused, not guessed. [test] `unproven_layouts_are_refused_by_name`
- Value head `h` reads key head `h mod k_heads`, the order llama.cpp's converter writes. The other order runs and talks
  nonsense. [test] `value_heads_read_key_heads_in_tiled_order`
- Slices in `deltanet.rs` are row-major with the token outermost: `L × heads × dim`. `state` is `v_heads × dim × dim`
  with the value index outside the key index. `q` and `k` come L2-normalised, and the `1/sqrt(dim)` scale is on the output.
- The DeltaNet state can't skip or go back, so tokens are read in order. [test] `a_restored_snapshot_continues_like_a_fresh_read`

## What the tiny-model tests prove (`qwen35/tests.rs`)
- They compare the engine with a port of transformers' forward pass in f64, through a port of llama.cpp's converter.
- They don't prove that port of the converter, nor anything about the released weights. The reference check does
  (`packaging/check-model-reference.py`, which runs `spike`).

## Test tools
- `quire-ai-engine-fake` is never shipped. `QUIRE_FAKE_SCRIPT` is a JSON array of turns, each an array of events;
  `QUIRE_FAKE_IDLE_EXIT_MS` shortens the idle exit. `__crash__`, `__hang__`, `__slow__` and `__reading__` in the input do as
  they say. `<file>.txt` beside an image or WAV file is what it "reads" there.
- `examples/spike.rs` measures speed and memory with random weights in the real shapes, one model a run so that the peak
  is that model's: `cargo run --release -p quire-ai-engine --example spike -- <dir> bert|qwen3|qwen3-small|qwen35|whisper`,
  then `candle|repack|compact|auto`, `4b|9b` or `tiny|base|small`.
