# AGENTS.md: quire-assistant

The in-app assistant: the agent panel's loop over Quire's tools (`runner.rs`), its saved conversations (`conversation.rs`),
external agents over the Agent Client Protocol (`acp/`), "Ingest into wiki…" (`wiki.rs`), and every instruction Quire gives a
model (`prompts.rs`). Depends on: quire-base, quire-agent, quire-app, quire-mcp, quire-ai. Edition: both (P5).

## Invariants

### What a model may read and write
- The panel uses the tool registry MCP serves, and writes go through `AgentStore::submit`, so in the person's own notes they are
  suggestions. [test] `a_three_step_tool_loop_ends_in_a_suggestion`
- Nothing reaches a model that its client may not read: revoked, AI off, allow lists, deny zones, locked folders. The open note,
  the selection and each mention pass `AgentStore::effective_mode` in `panel_context`; an ingest checks its source before the
  first model call. Notes that are not open are read through the store's vault, which holds no keys.
  [test] `the_agent_panel_sends_only_what_the_client_may_read`, `ingest_sends_nothing_the_client_may_not_read`
- `grant` caps the store too, so a chat-only model cannot write even if a tool slips through. Ask mode and "one change per
  message" are checked when the call runs, not only by leaving tools out of the list.
  [test] `small_models_chat_balanced_ones_make_one_change_and_ask_mode_makes_none`
- The vault's `AGENTS.md` joins the system prompt only when this device approved it. [review only]
- A source, and all that a model derived from it (concept names, reasons, pages from earlier ingests), goes into a prompt only
  inside a data block. [test] `ingest_prompts_keep_untrusted_text_in_its_block`

### The loop
- A tool call that cannot be read is never run, nor is any other call of that turn. The model gets one correction, then the run
  fails. A reply cut off at its length limit counts as unreadable even when it parses, because its last call may miss arguments.
  [test] `an_unreadable_call_is_never_run_and_gets_one_correction`, `a_call_cut_off_at_the_token_limit_is_never_run`
- After Stop, every call still gets an answer, so the conversation stays valid for the next turn. [review only]
- A tool result is cut at about the 4,000 tokens MCP allows (`MAX_RESULT_BYTES`). Models on this computer get `CORE_TOOLS`, the
  ones that matter most, because their context is small. [review only]

### The shared index
- The desktop has one index; the panel and the in-app MCP server read the workspace's through each caller's own view, never the
  whole. [test] `the_panel_and_the_mcp_host_share_the_workspace_index_and_answer_as_before` (in its own test binary, because it
  counts the index services of the process), `the_panel_with_meaning_on_answers_as_the_plain_vault_without_meaning`
- That index follows the workspace from vault to vault. A call checks that it holds this host's vault before (`bound_to`) and
  after (`still_bound`), and answers `vault_switching` otherwise. Updates carry the count of vault changes and are dropped when
  it moved on; watcher events are ignored while another vault is held.
  [test] `the_panel_never_answers_from_another_vaults_index`
- A changed note that became a link, or lies below a linked folder, is a removal: never read through it, also when it was
  swapped between the event and the read. [review only]
- `ToolHost::open` indexes the whole vault: call it off the UI thread.

### Ingest
- Nothing is written until every model call is done. Then two change sets go out under one run id, the wiki (written directly)
  and the person's notes (suggestions), so "Revert run" undoes both. `wiki/index.md` and `wiki/log.md` are generated, not
  written by the model. Design: `docs/design/0.9.md` §D.7. [test] `tests/ingest.rs`
- Each bullet cites the exact source words. A bullet whose quote is not in the source is dropped, and a quote under 12
  characters is too vague to cite. [test] `quotes_are_located_loosely_but_not_vaguely`

### Conversations
- They stay on this device (`docs/formats/conversations.md`) and are deleted 30 days after the last message, by
  `quire_app::housekeeping`; every write or delete takes `conversation_files::one_change_at_a_time`, so a message sent at
  that moment is kept. A file from a newer
  Quire is not overwritten. [test] `conversations_persist_expire_and_become_notes`

## Tests
- `tests/acp.rs` runs its scripted agent over pipes and as a real process: the test binary, started again with
  `QUIRE_ACP_TEST_AGENT` set. libtest's own lines are not JSON-RPC and the client skips them.
- `tests/panel_e2e.rs` talks to a loopback OpenAI-compatible server, which is why `quire-intel` is a dev-dependency.

## External agents (`acp/`)
- The agent is a program with the person's permissions: Quire controls only what it asks of Quire, so connecting one is opt-in, behind `WARNING`. [review only]
- Reads and writes pass the store's path guard and policy; a write is submitted as `acp:<name>`, the same actor as its MCP calls. [test] `a_scripted_agent_over_pipes`
- Untrusted notes reach it in a data block, and a block written back is unwrapped. [test] `untrusted_notes_are_fenced_and_links_are_resolved`
- `execute`, `fetch`, `delete` and unknown kinds start on Deny; "Allow always" exists only for `read`, `search` and `think`, and an option Quire didn't offer is no answer. [test] `risky_kinds_never_get_allow_always_and_start_on_deny`
- Terminals are not offered: Quire runs no command for an agent. [test] `a_scripted_agent_over_pipes`
- On Windows `/etc/x` has a root but no drive, so `is_absolute` is false: check `has_root` too before taking a path as vault-relative. [review only]
