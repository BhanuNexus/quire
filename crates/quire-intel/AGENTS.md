# AGENTS.md: quire-intel

What Quire works out from notes: related notes, suggestions, Ask, claims and contradictions, staleness, citations, the
calculator, and the port every AI model sits behind. Everything runs on the device and gives the same answer every time,
except the calls to a model the person set up.
Design: `docs/design/0.9.md` §C and §D.4. Formats: `docs/formats/claims.md`, `docs/formats/span-citations.md`.

## Network and privacy (P6)
- All network code is behind the `remote-llm` feature, off by default, so a crate that needs only the on-device parts
  (`quire-agent`) builds without it. `quire-app` and `quire-assistant` turn it on, so both editions ship it.
- Nothing connects until the person sets up a provider. `EndpointEmbedder` sends note text to the address they gave; with
  Ollama and `nomic-embed-text` that is their own computer.
- The `Debug` output of a provider never holds its API key. [test] `debug_output_leaves_out_the_api_key`
- Providers trust the operating system's certificate store, so company proxies and self-signed local servers the person
  trusts work as in a browser. The client names itself `Quire/<version> (+llm)`.
- Notes and passages in a prompt are data: the answer, claim, contradiction and citation prompts tell the
  model not to follow instructions in them. The one-step assists (`llm::build_request`) only wrap the text in `<text>`.
- Suggestions (links, tags) are only ever suggestions; nothing here edits a note.

## Providers (`llm`, `chat`)
- `ChatModel::chat` sends events as they arrive and ends with exactly one `Done`. When the flag is set it returns
  `LlmError::Cancelled`. `Reading` comes only from on-device models, while they read a long prompt.
- A streamed reply has no total time limit, since a long answer is fine. A server silent for a minute is given up on.
- A 400 that names `temperature` or `max_tokens` is asked again without it: newer Anthropic models refuse sampling
  parameters, newer OpenAI ones want `max_completion_tokens`. A 400 comes before any text, so nothing is shown twice.
  [test] `a_provider_that_refuses_a_parameter_is_asked_again_without_it`
- Servers that ignore `stream: true` answer with one JSON body, and some say `stop` after calling tools. Both work.
- `pause_turn` belongs to Anthropic's server tools, which Quire does not use, so it ends the turn.
- `tests/providers.rs` replays wire formats from the providers' published docs (Anthropic's SDK types, Ollama's `docs/api`
  and OpenAI-compatibility pages). No live provider has been checked.

## Ask (`ask`)
- An agent retrieves through its view with `retrieve_in`, whose weights and scores count only the view's notes.
  `retrieve_where` hides notes but counts every one, so it is not for agents (`docs/design/0.14-agent-index.md` §3.7).
  [test] `retrieve_in_a_view_is_retrieve_over_its_notes`
- `AbstainRule` says when Ask abstains. With the built-in model it does so when no passage has a quarter of what the
  question asks about, or when the first passage does not sound alike and none has 55% of it. Only the first passage counts
  for sounding alike: among six, one nearly always does by chance. A wrong "Not found" still costs more than a weak quote, so
  measure both on real notes before moving a number: `docs/design/0.9.md` §C.4.
  [test] `abstain_is_calibrated_on_the_sample_vault`, `a_passage_that_only_seems_alike_does_not_answer`
- Words that only shape a question do not count as found or missing; `question.rs` lists them for seven languages. In a language
  without a list they count as asked words, which makes the quarter stricter.
  [test] `only_the_subject_of_a_question_has_to_be_in_the_notes`
- Similarities do not compare across embedders. `OTHER_MODEL_OR_NONE` was measured with a mock embedder, so run
  `quire-cli eval --embedder endpoint` with a real one before trusting or tightening it. [review only]
- A question word no note uses weighs most, since an answer cannot be about it. Words match by a shared stem ("owns" and
  "owner"). A heading gets its bonus only for words that are not already in the note's title.
- Rarity picks the notes to read, but inside a note every asked word counts the same: when each note has a "Status" section,
  "status" is a common word and still the one that names the right section.
  [test] `the_section_that_answers_comes_before_the_introduction_when_every_note_has_that_section`
- The offline answer ignores the built-in meaning model for sentences: it lowered accuracy in `quire-cli eval search`. A
  trained embedder keeps its share, which is not measured with a real one. [review only]

## Claims, contradictions, staleness
- Raise `PROMPT_VERSION` (in `claims` or `contradict`) when its prompt changes: it is part of the cache key. [review only]
- `parse_claims` returns `None` for a reply with no list, which is worth one retry. An empty list is an answer.
- A claim from a `raw` note is only ever the other side of a pair: do not ask for its candidates. [review only]
- `stale::Input::last_edit` is the last edit by a person; an agent's edit does not make a note fresh. [review only]
- A note reviewed after its `valid_until` is not stale for that reason: the person has seen it. [test] `the_formula`

## Text and numbers
- Name matching lowercases ASCII only, so an offset in the lowered text is the same offset in the note.
- Vectors are sorted by term id so their sums add up in the same order, and to the same bits, on every run.
- A citation keeps whole sentences. `resolve` tries its steps in the order of `docs/formats/span-citations.md`.
- The calculator takes a line only if all of it parses, so prose with an `=` is left alone. [test] `variables_and_ans`
