# Quire for AI agents

Quire is a notes app whose notes are plain Markdown files. AI agents reach a
vault through Quire's [Model Context Protocol](https://modelcontextprotocol.io)
server, over stdio or HTTP. They read precisely (sections, line ranges,
token bounds), write under review (suggestions the person accepts hunk by
hunk), and everything they do is recorded and can be undone.

This page is for people connecting agents and for agent developers. The
short version for agents themselves is the skill: `quire-cli skill print`.

## Connecting

### On the same computer (stdio)

```sh
# Claude Code
claude mcp add quire -- quire-cli mcp ~/Notes --allow-write --client claude-code
```

```json
// Claude Desktop: claude_desktop_config.json
{ "mcpServers": { "quire": { "command": "quire-cli",
  "args": ["mcp", "/Users/me/Notes", "--allow-write", "--client", "claude-desktop"] } } }
```

* Without `--allow-write` the server is read-only and offers no write tools.
* `--client KEY` names the app; Quire's agent policy can give that key its
  own rules (and in-app approval, below). `claude-code` acts as
  `mcp:claude-code`; a key with Quire's `acp:` prefix is kept as it is
  (Quire starts an external agent's server with `--client acp:<name>`).
  Without `--client`, the app is known by the name it reports in its first
  request (it can't change it later), marked unverified: its id ends in `?`
  (`mcp:claude-code?`), so it is never confused with a client you named, and
  its `[clients]` entry can narrow what it may do but never widen it.
* Settings → Connections in the app shows these snippets with the right
  paths filled in.

Since 0.9, `--allow-write` writes **per the vault's agent policy**: directly
in agent zones (`wiki/` by default), new files only in `raw/`, and as
suggestions everywhere else. 0.8 wrote directly everywhere.

### Over HTTP

Turn on Settings → Connections → "Serve this vault over HTTP", or run
`quire-cli mcp serve-http <vault> [--port 7311] [--public-url URL]`. The
server listens on `127.0.0.1:7311` and every request needs a token:

* **OAuth (apps that support MCP sign-in).** The app discovers Quire's
  authorization server, identifies itself with a Client ID Metadata
  Document, and the person approves it in Quire (or with
  `quire-cli mcp approve <id>`). Quire shows the app's host (with its port
  when not the default; international names must be in punycode) and a
  verification code that the browser's waiting page shows too: approve only
  when they match. Only the browser that started the sign-in (it holds a
  one-time secret in an `HttpOnly` cookie) gets the authorization code, one
  code per approval. Scopes: `notes:read`; `notes:propose`
  (suggestions, even in agent zones); `notes:write` (direct writes in agent
  zones); `notes:ask` (`ask` in model mode spends the person's AI provider).
* **Personal tokens.** `quire-cli mcp token create --name N --scope
  notes:read,notes:propose [--expires 30d]`, or Settings → Connections.
  `token list` and `token revoke N` manage them.

The server inside the app and the agent panel search the app's own index of
the vault, so when Settings → AI uses an embeddings endpoint for meaning
search, agents' searches send their query text to that endpoint too.

Quire terminates no TLS. For access from another computer, put an HTTPS
reverse proxy or tunnel in front and set the public URL. Requests whose
`Origin` isn't the public URL's, or whose `Host` isn't Quire's address,
are refused (DNS-rebinding defence).

## Protocol versions

Quire speaks MCP 2026-07-28 and, for older clients, 2025-11-25, 2025-06-18,
2025-03-26 and 2024-11-05. A modern client names the version in each
request's `_meta` and may start with `server/discover`; an older client uses
`initialize`. Older clients get what their version defines (no
`structuredContent` before 2025-06-18, no annotations before 2025-03-26) and
never get in-client approval: their writes become suggestions.

## Tools

Read: `vault_info`, `search`, `view`, `outline`, `list`, `neighbors`,
`recent_activity`, `ask`, `history`, `read_version`, `diff`, `tags`,
`properties`, `query_view`, `tasks`, `proposals`, `false_claims` (and
`canvas_read`), and
for typed links (0.12) `links` and `hierarchy`.

Write: `begin_run`, `create`, `str_replace`, `insert`, `edit_section`,
`append`, `set_properties`, `rename`, `delete`, `save_answer`,
`capture_url`, `revert` (and `canvas_apply`), and `add_link`.

One name per idea: `path` for a note, `section` for a heading or block,
`lines` (`[10, 40]` or `"10-40"`), `limit`, `max_tokens`, `cursor`,
`folder`, `tags` (every one must be on the note), `where`, `since` and
`until` (RFC 3339, YYYY-MM-DD, or a time back from now: `30m`, `24h`, `7d`,
`2w`; a date is a UTC day, and in `until` it takes in that whole day, so
`since: "2026-11-02", until: "2026-11-02"` is the 2nd), `actor` (`"me"` is the caller), `expected_version`, `run`. Older
spellings still work: `heading` and `under_heading` (for `section`), `k` and
`max_rows` (for `limit`), `tag`, `from` and `to` in `diff`, `mine` in
`proposals`, and `search`'s `filters{…}` with `modified_after` and
`modified_before`.

**Typed links** ([format](formats/links.md)): `neighbors` edges carry a
`type` (the field the link is in, or null) and can follow chosen types;
`links` lists a note's links and backlinks with their types (hierarchy
reverses marked `implied`); `hierarchy` gives ancestors, descendants,
siblings, previous/next and the paths from the top, depth 1–10, never
through a note the client can't see; `add_link` adds `type:: [[Target]]`
or `type: "[[Target]]"`, in the note's style, through the same review as
`str_replace`.

Every tool has an input and an output schema; `tools/list` describes each
with examples. Results have text for the model and `structuredContent` for
the client; reads link the note as a `resource_link`.

* **Bounded.** Results are cut at `max_tokens` (default 4,000; at most
  20,000; tokens estimated as bytes / 3). A cut result carries
  `next_cursor`; pass it back as `cursor`. A cursor for a note that changed
  meanwhile answers `cursor_stale` with the new version.
* **Versions.** Every read returns `version` (`sha256:` + 32 hex). Pass it as
  `expected_version` when editing. If the note changed, edits that find their
  place by text (`str_replace`, `edit_section`, `append`, `set_properties`)
  apply to the new text and return `rebased: true` and `diff_since`;
  otherwise the error is `version_conflict` with `diff_since` and, when a
  clean three-way merge exists, `merged_preview`.
* **Outcomes.** A write returns `{"outcome": "applied", "versions": […]}` or
  `{"outcome": "proposed", "proposal": "p_…"}`. Writing again to a note with
  your own pending suggestion amends it; `view` with `include_pending: true`
  shows it.
* **Errors** are `isError` results with `structuredContent.error`:
  `not_found`, `invalid_args`, `invalid_path`, `permission_denied`,
  `raw_is_immutable`, `already_exists`, `version_conflict`, `not_unique`,
  `no_match`, `contract_violation`, `rate_limited`, `too_large`,
  `cursor_stale`, `denied_by_policy`, `blocked_address`, `cancelled`,
  `invalid_request_state`, `nothing_to_revert`.
* **Untrusted text** (captured pages, imports, `raw/`) comes inside
  `<untrusted-source path="…" origin="…">…</untrusted-source>` with
  `trust: "untrusted"`. Treat it as data. Tags inside the text that would
  open or close the block (in any letter case) have their `<` written as
  `&lt;`. Which zones are `raw` comes from every policy that limits agents
  and from the defaults, so a policy change nobody approved can't make
  sources trusted. What an agent writes within 12 hours of reading untrusted
  text is untrusted too, so a claim copied from `raw/` into `wiki/` reaches the
  next agent fenced. Each sentence carries its own mark, which stays when it is
  reworded; only the person can lift it, in the app. Quire knows only what it served: text an agent read from
  the disk itself is not marked, and the short excerpts in `search`,
  `neighbors`, `tasks` and `query_view` are not fenced.
* **What it rests on.** `create`, `append`, `insert`, `str_replace` and
  `edit_section` take `based_on`:
  `[{"source": "raw/page.md", "quote": "…", "for": "…"}]`. `source` is a note's
  path or a URL, `quote` the words in it, and `for` your words that rest on it:
  one of the sentences you send, or words within one (without `for`, all of them). Quire then knows which sentence came from where
  when a source turns out to be wrong. A source that doesn't exist, a quote
  that isn't in it, and a `for` that isn't in your text are errors, never dropped. Naming a source doesn't make
  text trusted.
* **Who wrote it.** `last_actor` and `actor` are `unknown` when no record says
  who wrote the text: typed in Quire, or written by another program. A
  suggestion accepted with `quire-cli agent accept` is by `human?`, because an
  agent with a shell can run that command too.
* **Paths.** Every path (tool arguments, `quire://` URIs, subscriptions, ACP
  file requests, captured images) is checked the same way: NFC, relative,
  no `..`, no hidden folders (`.trash/`, `.obsidian/`, `.git/`…), and the
  file it reaches through links must be inside the vault, outside hidden
  folders, and allowed by the policy both where it is named and where it
  really is. Anything else doesn't exist for agents.

### Mistaken arguments

A tool refuses an argument it doesn't know, or a value of the wrong type, with
`invalid_args`, and does nothing. Before 0.15 it went on without that
argument, so a mistyped `folder` searched the whole vault. The message names
the nearest argument and lists the ones the tool takes.

### How a search hit matched

Each `search` hit says how it matched in `match`: `all` (every word of the
query), `meaning` (by meaning only), or `partial`. When fewer notes than
`limit` have every word of a query of three or more words (and no
`"phrase"`), notes with the query's rarer words follow, below the others,
marked `partial` and in the text "(some of the words)". They are ranked
from the notes you may see only.

### Search hits in PDFs

`search` with `kind` `attachments` or `all` also finds pages of PDFs
in the vault (and text read from images and scanned pages when on-device
OCR is on). Such a hit carries `page` (1-based) and reads
`paper.pdf p. 3` in the text. A bad `where` is answered with
`invalid_args` and what's wrong with it.

### Removed tool names

The nine tool names of Quire 0.8 were removed in 0.14. A client that lists
tools first (most do) needs no change; an agent, prompt or script that calls
an old name gets an error result (`isError`, `structuredContent.error`
`not_found`, with `removed` and `use`) that says what to call instead:

```
No tool called “search_notes”: it was removed in Quire 0.14. Use `search` instead
(see "Removed tool names" in docs/agents.md). Call tools/list for the names.
```

| 0.8 name | Use instead | What differs |
|---|---|---|
| `search_notes` | `search` | Ranks sections, not notes; each hit has a line range for `view`. |
| `read_note` | `view` | Takes `path`; long notes come in pages (`max_tokens`, `cursor`). |
| `list_notes` | `list` | `folder`, `tags`, `where`, `since`, `sort`, `limit`, `cursor`. |
| `backlinks` | `neighbors` | With `direction: "in"`; each edge has the linking line as `context`. `links` lists them by type. |
| `ask_notes` | `ask` | |
| `list_tags` | `tags` | |
| `create_note` | `create` | `path` is `folder/title.md`; it refuses to overwrite. |
| `append_to_note` | `append` | `path`, `text`, and `section` to add under a heading. |
| `replace_in_note` | `str_replace` | `all: true` replaces every occurrence; there is no regex form. |

### Canvases

`canvas_read` returns a `.canvas` file's cards and connections;
`canvas_apply` takes operations (`add_node`, `update_node`, `remove_node`,
`add_edge`, `update_edge`, `remove_edge`). Outside agent zones the change becomes a suggestion that the person
reviews card by card in the canvas.

## Resources, prompts, notifications

* `quire://note/{+path}` and `quire://note/{+path}{?section,lines}`,
  `quire://vault/instructions` (the vault's `AGENTS.md`, once the person
  approved it on this computer), `quire://vault/index`,
  `quire://proposal/{id}`, `quire://attachment/{+path}`.
* Prompts `quire_ingest`, `quire_lint`, `quire_answer`,
  `quire_maintain_index`: the texts Quire's own agent panel uses.
* `subscriptions/listen` (2026-07-28) or `resources/subscribe` (older):
  `notifications/resources/updated` when a watched note changes (at most
  every 300 ms), `…/resources/list_changed`, `…/tools/list_changed` when the
  agent policy changes. URIs the client may not read are refused
  (`resources/subscribe`) or left out of the acknowledgement
  (`subscriptions/listen`), and `list_changed` is sent only for notes it
  may read.

## Approving changes in the agent's app

A vault can let a client approve its own suggestions:

```toml
# .quire/shared/agent-policy.toml
[clients."mcp:claude-code"]
approve_in_client = true
```

For a client started with `--client claude-code` (or an OAuth client) that
declares `elicitation`, a write that would become a suggestion instead asks
in the app: apply, send to Quire for review, or cancel (MCP multi
round-trip requests). The answer is bound to the client, the call and the
note's version, and expires after 10 minutes. Applied changes are recorded
as the person's, approved from the agent's app. `AGENTS.md`, `CLAUDE.md`,
skills and templates are always reviewed in Quire.

## Suggestions from another device

An agent often runs on a server (`quire-cli serve`, [serve.md](serve.md))
while you review on your desktop. With "Also sync vault settings and review
history" on (Settings → Sync, or `quire-cli sync share <vault> on`), each
device publishes its agents' suggestions, what was decided on it and its
run history under `.quire/shared/agent/`, and takes in the other devices'
([format](formats/shared-review.md)):

* The suggestion appears in the other device's Inbox ("Claude · on home
  server") and is reviewed there like any other. The device where you
  decide writes the note; the others record the decision and never apply
  the text themselves.
* The agent keeps amending its suggestion on its own device. What you
  rejected stays rejected even when it writes the same lines again
  reworded, or rewrites the lines around them.
* `quire-cli agent log` and Activity show every device's runs;
  `quire-cli agent revert` and **Revert run** undo a run made on another
  device, keeping later edits.
* Other devices' files are checked like an agent's input (0.10.2): every
  path in them goes through the same path check (no hidden folders or
  `.quire`, nothing outside the vault through a symlink), a device can only
  speak for itself, and its name is shown as its own claim with its id.
  Undoing another device's change to one of your notes (outside an agent
  zone) is a suggestion to review, not a direct write. A suggestion that
  was waiting here and was decided on another device says "decided on …"
  under Resolved in the Inbox, and **Reopen** asks about it again here.
  Files aren't signed yet: give the vault key only to devices you trust
  ([design](design/0.10-agentsync.md#other-devices-files-are-untrusted-0102)).

Read events stay on their device. With the option off (the default), all
of this stays on the device where the agent ran, as in 0.9.

## Web capture

`capture_url` (MCP, needs a write grant), `quire-cli capture <vault> --url
URL` and the app's "Capture web page…" fetch a page (http/https only, at
most 10 MB, 20 s, 5 redirects; private, loopback and link-local addresses
refused), keep its article, convert it to Markdown and save it in `raw/`
with its images in `attachments/` (up to 20, 5 MB each). The note's front
matter records `source`, `captured`, `site`, `author`, `published` and
`trust: untrusted`.

Images are kept only when they are PNG, JPEG, GIF or WebP and decode; SVG
and anything else stays a link. They are written under the same policy as
notes, but never as suggestions: only where the caller may create files
directly (by default an agent may not, since `attachments/` is the
person's), each one a write against `writes_per_minute`, within
`max_write_bytes` and `max_files_per_change`, always leaving room for the
note. Images that can't be saved stay links, with a warning.

A proxy set in the environment (`HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`,
with `NO_PROXY`) is used, also when it runs on this computer. Quire still
refuses names that resolve to private addresses before asking the proxy,
but the proxy resolves the name again itself: through a proxy, a DNS
answer that changes in between (DNS rebinding) can reach whatever the
proxy can reach. The same applies to OAuth client metadata documents.

## Quire's own agent

The app has an agent panel (Ctrl+Shift+J) that uses the same tools in
process, as the actor `panel:<provider>`, under the same policy: its edits
to people's notes are suggestions, its runs appear in Agent activity, and
"Revert run" undoes one. It runs on the provider set up in Settings → AI or
on a model on the computer; small on-device models only chat about the
open note. A tool call is run only when the model finished it: one in a
reply cut off at its length limit, or whose JSON the model never closed,
is never run (brackets are never added for it); the model is asked once
to write it again. An external ACP agent (Claude Code, Codex…) can be connected to
the panel instead; its writes through Quire follow the policy too. It gets
Quire's MCP tools (`quire-cli mcp <vault> --allow-write --client
acp:<name>`), recorded as the same actor as its file requests, and its
`fs/read_text_file` answers put untrusted notes in the same
`<untrusted-source>` block as MCP.

"Ingest into wiki" (also `quire-cli ingest <vault> <note or URL>` and the
`quire_ingest` prompt) turns a source into `wiki/sources/` and
`wiki/concepts/` pages in one run: wiki pages are written directly (an
agent zone), links from the person's notes are suggestions, and
`wiki/index.md` and `wiki/log.md` are updated
([formats](formats/wiki-index-log.md)).

## Connections

Settings → Agents → **Connections** (or "Agent connections…" in the
command palette) lists every agent that used this vault in the last 90
days, and every app holding an HTTP token: MCP clients on this computer by
their `--client` key (or, unverified, by the name they report), apps signed
in with OAuth, personal tokens, external ACP agents and the agent panel.
Each row shows when it was last used, its reads (unless Settings → Agents turns the reading log off)
and writes, its suggestions waiting for review, and **what it may do in
each zone**, worked out by the same check that enforces it.

* **Activity and permissions** opens its log from the ledger (all devices'
  copies with shared review history): reads, writes, suggestions and your
  decisions on them, filterable by kind and path.
* **Revoke**: an HTTP connection's tokens are deleted; a stdio or ACP
  connection is marked `revoked` in the agent policy, so its next start is
  refused ("Access for mcp:claude-code was revoked in Quire…") and its
  reads are logged from then on. A revoked key is denied every path, and an
  unverified client is matched by the name it reports, so leaving out
  `--client` doesn't get around it. (A local stdio process could report
  another name, and can read the vault's files anyway: give clients you may
  need to shut out a `--client` key or an HTTP token.) Revoking the agent
  panel (`panel:<provider>`) stops it sending anything, the open note and
  the selection included. **Restore access** undoes it (other devices
  approve that first).
* **Limit to tags or folders** (Bear-style): the client sees only notes
  with one of the tags (`#work/q4` counts as `work`) or under one of the
  folders. Everything else doesn't exist for it: `list`, `search` and its
  snippets, `neighbors`, backlinks, typed links and the hierarchy (`links`,
  `hierarchy`, and the link types in use), views (rows, groups and counts),
  resources and `ask` leave it out, and so does the agent panel's context.
* **AI off for this vault** (top of Settings → Agents): no agent may use the
  vault (every MCP request gets an error saying so), and Quire sends
  nothing from it to an AI provider or on-device AI. It travels with the
  vault; turning it back on needs approval on your other devices.

The policy keys are in [formats/policy.md](formats/policy.md#connections-allow-lists-and-ai-off).

### Locked folders

Folders you lock in Quire (encrypted on disk, see the
[design](design/0.11-secure.md)) are **invisible to agents, always**, even
while you have them unlocked in the app: no tool, resource, search hit,
backlink or `ask` source comes from them, and agents can't write into them.

### Skills

`quire-cli skill install <dir>` installs Quire's own skill. To install
someone else's, `quire-cli skill install <dir> --from SKILL.md` first shows
where it comes from (path, size, SHA-256) and its first lines, as data, and
installs it only with `--yes`. It writes `SKILL.source.json` beside it. A
skill like that inside a vault is untrusted: agents get it inside the
`<untrusted-source>` block, and changes to it are suggestions, like any
`SKILL.md`.

## The command line

Any tool above works from a shell, without an MCP client:

```
quire-cli mcp tools                              the tools' names as JSON
quire-cli mcp tools search                       one tool: what it does and its arguments
quire-cli mcp call <vault> search '{"query": "rope undo"}'
quire-cli mcp call <vault> create - --allow-write < note.json
```

The result is one JSON object on stdout, the same as the tool's structured
result over MCP; `--text` prints it as text instead. A call that fails prints
`error` (a code) and `message`, and exits with 1; a mistake in the command
exits with 2. The vault's policy applies as it does over MCP: without
`--allow-write` nothing can change, and with it a change outside `wiki/`
becomes a suggestion.

The other commands for agents and their changes:

```
quire-cli agent proposals <vault> [--all]        suggestions waiting for review (--all: resolved ones too)
quire-cli agent show <vault> <id>                one, with its diff
quire-cli agent accept|reject <vault> <id> [--hunks h1,h2]
quire-cli agent log <vault> [--actor ID] [--since 2h]   every device's, with shared review history
quire-cli agent revert <vault> --actor ID [--since 2h] [--write]
quire-cli agent revert <vault> --session S [--write]   what changed during a session
quire-cli agent session start <vault> --agent NAME [--id S]
quire-cli agent session end <vault> <S>          what changed, and how to undo it
quire-cli sync share <vault> on|off               share suggestions and runs between devices
quire-cli agents-md init <vault>                 a starter AGENTS.md
quire-cli skill print | install ~/.claude/skills/quire
quire-cli skill install <dir> --from <file> [--yes]   someone else's skill, after showing its source
```

### Agents that edit the files themselves

Claude Code and other agents with a shell can change notes without asking
Quire. **Guard** records what Claude Code does to a folder of Markdown files,
whichever editor you use, and lets you take it back:

```
quire-cli guard on ~/notes              then start Claude Code in that folder
quire-cli guard report                  what the last session changed, and what it removed that may be yours
quire-cli guard undo [note.md …]        what undo would do; add --write to do it
quire-cli guard why Plan.md:12          who wrote this line, when and from what
quire-cli guard sessions                the last sessions
quire-cli guard off ~/notes
```

They work in the folder you are in, or below it; `--in <folder>` names another,
and `--session` an earlier session. After a turn in which Claude changed notes,
Claude Code shows one line that says how many. Undo keeps what you wrote since;
where both changed the same lines, it leaves a suggestion to review in Quire.

`guard on` adds hooks to `.claude/settings.local.json` in that folder and keeps
the rest of the file. It doesn't change your notes. Old versions and the record
are in `.quire`, which it keeps out of Git when the folder is in a repository.
Claude Code must start in the folder itself: started above or below it, it
doesn't see the hooks.

What Guard can tell:

* **Edits by Claude's own tools** are logged as Claude Code's.
* **What changes while Claude's shell command runs** is most likely that
  command's work. The report marks it, and undo takes it back: if you typed in a
  note during a long command, read the preview first. Time spent waiting for your
  permission doesn't count as running.
* **What changes at any other time** may be yours. The report lists it apart, and
  undo leaves it, unless you add `--all`. A command Claude left running in the
  background is seen this way too, and so is a command you stopped.
* **What Claude read** counts when it used its own tools, when a shell command or
  its output names the note, and when a command such as `curl` fetches a page. A
  script that opens notes by itself and a page fetched through another MCP server
  aren't seen, so a sentence can lack a source it had.
* **A note that isn't UTF-8 text** can't be brought back.
* Guard never stops Claude. To limit what an agent may change, connect it
  [through Quire](#connecting).

For another agent, start a session before it works and end it after. What
changed in between can be undone as one:

```
quire-cli agent session start ~/notes --agent NAME --id S
quire-cli agent session end ~/notes S
```

A session that is never ended is forgotten after 24 hours; what was logged
stays.

### When a sentence turns out to be false

What agents wrote from a wrong sentence stays wrong after you correct it. Mark
the sentence, and Quire lists what rests on it:

```
quire-cli claims false Refunds.md:12 --instead "Refunds take five days."
quire-cli claims list                   the sentences marked false, numbered
quire-cli claims show 1                 what rests on the first one
quire-cli claims correct 1              suggest the correction wherever the same sentence stands
quire-cli claims restore 1              take the mark back
```

They work in a folder with a `.quire` folder in it: one Quire has opened, or one
with Guard on. When a line has several sentences, `--sentence 2` names the second.

* The list says how each sentence is known to rest on it: the same words, a
  rewording, or a source the agent named. Where only the note was read or named,
  not the sentence, it is listed apart, as a maybe.
* Agents connected through Quire see the mark in what `view`, `search` and `ask`
  give them, and a write that adds the false sentence is refused. `false_claims`
  lists the marks and what rests on them, so you can ask an agent: "Repair what
  rests on the false claims." Claude Code's own tools don't see the marks.
* Only what was written while Quire or Guard was recording can be followed. The
  same words are found in every note.

## Measuring retrieval

`quire-cli eval synthetic-edits` (a build with `--features eval`) generates a
vault of 300 notes whose facts change through scripted edits and 200
questions (40 unanswerable), runs them through `search`, `ask` and `view`,
and reports recall@k, citation span accuracy, abstain precision and recall,
tokens per answer and latency in `target/eval/`. `quire-cli eval
longmemeval-s <file>` runs the LongMemEval-S dataset, which you download
yourself, and `quire-cli eval sample-vault` the repository's sample vault
with answerable and unanswerable questions.

Every run also reports what decides "Not found": the best passage's
similarity and keyword coverage for answerable and unanswerable questions,
and how many wrong "Not found"s and how much abstain recall each threshold
(τ_sem) would give. `--embedder endpoint --url http://localhost:11434
--model nomic-embed-text` measures a real embedding server;
`--embedder mock` runs the same path offline with deterministic hashed
vectors (not a trained model).

`quire-cli eval contradictions` runs 32 labelled claim pairs
(contradiction, tension, compatible, unrelated) through the contradiction
finder (embedding, candidates, judge, Inbox cut-offs) and reports the
Inbox's precision and recall at the shipped cut-offs and across a sweep.
The judge is scripted (hand-written replies in the fixture) unless you give
one: `--judge endpoint --url … --model …`.

Results with the built-in index and the mock (0.10, 2026-11-05):

| Suite | Embedder | Answerable: similarity / coverage | Unanswerable: similarity / coverage | τ_sem with no wrong "Not found" |
|---|---|---|---|---|
| synthetic-edits (seed 42) | LSA | 0.91–0.96 / 1.0 | 0.52–0.95 / 0.31–0.58 | any (abstain recall 0 below 0.95) |
| synthetic-edits (seed 42) | mock | 0.52–0.75 / 1.0 | 0.35–0.66 / 0.31–0.58 | any (recall 0 to 0.55, 0.4 at 0.65) |
| synthetic-edits (seed 7) | mock | 0.63–0.73 / 1.0 | 0.33–0.67 / 0.31–0.58 | any |
| sample-vault | LSA | 0.25–0.62 / 0.27–1.0 | 0.32–0.36 / 0.18–0.24 (2 find nothing) | ≤ 0.35 (recall 0.8 at 0.30, 0.9 at 0.35) |
| sample-vault | mock | 0.21–0.39 / 0.27–1.0 | 0.07–0.24 / 0–0.33 | ≤ 0.20 (recall 0.8; 2 wrong at 0.25–0.35) |

With the mock, synthetic-edits keeps recall@6 0.975–0.988 and citation span
accuracy 0.975–1.0 (LSA: 1.0 and 1.0). Shipped: τ_sem 0.30 for LSA
(unchanged) and **0.20 for other embedders** (was 0.35).

Contradictions (scripted judge, built-in index, candidates ≥ 0.35):
candidate recall 0.889 (16 of the 18 contradiction or tension pairs; two
tensions whose subjects share no word are never compared), 56 extra
candidate pairs to judge, 13 Inbox items, precision 0.923, recall 0.667,
kind right 0.769. Lower cut-offs would find more (contradiction 0.70 and
tension 0.75: precision 0.941, recall 0.889), but the judge's replies are
hand-written, so the cut-offs (0.75, 0.85) stay until a real judge is
measured.
