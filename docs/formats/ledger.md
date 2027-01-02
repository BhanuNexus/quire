# Ledger: `.quire/agent/ledger/<device-id>/<yyyy-mm>.jsonl`

One line per agent event on this device, appended under a file lock (UTC
month of `at`). The ledger is device-local (design §8.3); with shared
review history on (0.10), a copy without `read` events is published for
the other devices at `.quire/shared/agent/ledger/<device>/<yyyy-mm>.jsonl`
([shared-review.md](shared-review.md)), and `AgentStore::log` reads this
device's ledger with those copies (Activity, revert, `last_actor`).
Owner: WS-A. Type: `quire_agent::LedgerEntry`.

```json
{"v":1,"at":1793000000000,"actor":{"kind":"agent","id":"mcp:claude-code","label":"Claude Code","via":"mcp-stdio","device":"d_…"},"op":"write","path":"wiki/Ropes.md","before":"sha256:…","after":"sha256:…","snap_before":1792999999999,"snap_after":1793000000000,"run":"r_…","bytes":412}
```

| Field | Meaning |
|---|---|
| `v` | 1 |
| `at` | Unix ms |
| `actor` | as in [provenance.md](provenance.md) |
| `op` | `write`, `create`, `rename`, `delete`, `propose`, `accept`, `reject`, `revert`, `read`, `batch`; since 0.15 also `observe`, `carry`, `check`, `retract`, `session` (below) |
| `path`, `to` | the note; `to` is a rename's new path |
| `before`, `after` | content hashes |
| `snap_before`, `snap_after` | history snapshot times (`<ms>` of `.md.gz`) holding those texts |
| `proposal`, `run` | ids |
| `bytes` | size written |
| `batch` | shared by every entry of one batch; undone together |
| `from` | on `accept`, `reject` (and a rename or delete accepted from a proposal): the agent whose suggestion it was |
| `sources`, `made`, `bulk`, `gone`, `trust` | where the text came from (below); since 0.15 |
| `during` | on `observe` and `session`: the ids of the sessions under way; on any other `op`: the sessions of the agent that did it |
| `by_command` | `true` on an `observe` made while a shell command of the sessions in `during` ran |

Optional fields are left out. Readers skip unparsable lines and lines with
`v` above 1.

* `read` events are in files of their own,
  `.quire/agent/reads/<device-id>/<yyyy-mm>.jsonl`, so that erasing them never
  rewrites the ledger. They record the path and, in `before`, the version read,
  are kept for 30 days and never leave the device. Settings → Agents turns them
  off (`read_log` in [agent-state.md](agent-state.md)) and erases them. Before
  0.15 they were in the ledger; those leave it once their month is over.
* A rename with `update_links` logs a `write` for every note whose links it
  rewrote, in the rename's batch.
* A revert (`job:revert`) logs `revert` for restored notes, `delete` for
  trashed ones, `rename` and `create` for the rest, all with one `batch`,
  then a `batch` line; selecting that batch undoes the revert.
* Undoing an accepted hunk in the editor logs `revert` with the proposal and
  no path.
* The person's own batches (rename, merge or delete tags and properties) log
  `write` entries by `human` with one `batch` and a `title`. They are undone
  only by selecting that batch (Activity → "Undo batch", `quire-cli agent
  revert <vault> --batch b_…`), also after a restart; selecting by actor or
  time never picks the person's own writes.
* Undoing (`revert_plan`) works through a note's selected entries newest
  first, three-way each (`base` = after it, `mine` = the text so far,
  `theirs` = before it), so edits made between two selected entries are
  kept. Applying the plan reads each note again and merges the undo into it
  when it changed since the plan.
* `quire_agent::AgentStore::last_actor` reads the last 90 days of write
  events (`write`, `create`, `delete`, `revert`, `accept`; renames move the
  entry) to say who last changed a note.
* Undoing a change made on another device: the `snap_*` times are that
  device's, so revert finds each text by hash in this device's history,
  then among the texts the other device carried
  (`.quire/shared/agent/texts/`).

## Where the text came from

An entry that changes a note's text names the statements it made and removed.
A statement's name is made from its words: [statements.md](statements.md).

```json
"sources": [{"uri":"quire://note/raw/page.md","version":"sha256:…","trust":"untrusted","read":true}],
"made": ["s1_9f8e…", {"s":"s1_1a2b…","was":["s1_0011…"],"from":[{"i":0,"how":"copied","s":"s1_1a2b…"}]}],
"gone": ["s1_0011…"]
```

| Field | Meaning |
|---|---|
| `sources` | what the change may rest on. `version` is the text the writer was given. `trust` is left out when trusted. `read: true`: Quire saw the writer read it, and it may stand behind everything in `made` |
| `made` | the statements in the text after that weren't in the text before: a name, or an object when there is more to say |
| `made[].was` | the statements before it that it continues (at least 60% of its words in common), or the untrusted ones in whose place it came (at most 8 of those) |
| `made[].from` | the sources it rests on: `i` is a position in `sources`, `s` the source's own statement when known. `how` is `copied` (the same statement was in that source) or `declared` (the agent named the source). A reader keeps a link whose `how` it doesn't know |
| `bulk` | more statements made, with neither `was` nor `from`: base64 (no padding) of the first 9 bytes of each name. Used above 16 of them |
| `gone` | the statements before that aren't in the text after |
| `trust` | `untrusted`: everything the entry made is, whatever its sources (an import) |

| `op` | Meaning |
|---|---|
| `observe` | a change Quire saw but didn't make. `actor.kind` is `unknown`. Logged during a session, and outside one only for what it did to untrusted statements |
| `carry` | nothing to undo: untrusted statements kept their mark through something else that isn't logged, such as the person's typing, or text whose folder or front matter marked it |
| `check` | the person checked statements: `checked` is `[{"s": name, "cleared": [entry, …]}]`, an entry being `<device>:<at>`. `undoes` names a check that is taken back |
| `retract` | a sentence was marked false (`claim`: `{"s": name, "words": …, "instead": what is true, if known}`, `words` and `instead` cut at 500 characters), a mark was taken back (`undoes`: its `<device>:<at>`), or the person said a sentence holds without the claim (`still_true`: `{"claim": "<device>:<at>", "s": name}`). Only this device's count, and an `unverified` actor can't replace or end a mark made by one that isn't |
| `session` | an agent's session began or ended (`phase`: `start`, `end`) |

A session under way is `.quire/agent/sessions/<id>.json` (`id`, `agent`,
`started`) and `<id>.notes` (each note's path and content hash at the start, or
`null` for a note that couldn't be read; its first readable text replaces that).
A damaged or missing `<id>.notes` is made again from the notes as they are.
Beside them, when the agent's tools are watched:

| File | Holds |
|---|---|
| `<id>.tool.<call>` | a tool call under way, and the note it writes. Ignored after 15 minutes |
| `<id>.unlisted.<hash of its path>` | the content hash of a note the vault doesn't list (a linked one, a template) before a tool first wrote it |
| `<id>.reads` | JSON lines: what the agent read and no write has used yet |
| `<id>.told` | the time of the newest change the person was told about |

All are removed when the session ends, or after 24 hours.

**Trust of a statement.** It is untrusted when an entry that made it, or that
made one it continues (`was`, followed back), has `trust: untrusted`, an
untrusted source with `read` (unless the statement was `copied` from a trusted
one), or an untrusted source linked to it. A `check`
lifts that only when the person in the app on this device made it and its
`cleared` names every such entry, so a new reason brings the mark back. A
statement no entry made is `unknown` and trusted, unless an untrusted one left
the note without an entry that says so. A statement with an `s1n_` name
is looked up in its own note only. A copy made from this
note says nothing about this note. An entry by `job:revert` makes nothing: it brings
statements back, and whoever made them first still did.

Other devices' entries can make a statement untrusted, and say that one left
the note, as on this device; they can't check one.
Statement names are hashes of sentences, so nothing is logged for a locked
note.

Quire before 0.15 skips the new `op` values and ignores the new fields.
