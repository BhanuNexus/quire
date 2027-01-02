# Provenance: `.quire/history/<fnv>/<ms>.prov.json`

Once a version is a day old, its provenance moves into the note's `older.pack`
with it, byte for byte: [history.md](history.md).

Who made a version of a note. It sits next to the history snapshot with the
same `<ms>` and is written before the snapshot, so a snapshot is never
visible without it. Absent means nobody recorded the writer: the person
typing in Quire, another program writing the file, or a version from before
0.9. These look the same, so agents are told `unknown`, never `human`. Owner: WS-A. Type: `quire_agent::Provenance`.

```json
{
  "format": 1,
  "hash": "sha256:1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d",
  "actor": { "kind": "agent", "id": "mcp:claude-code", "label": "Claude Code",
             "client": { "name": "claude-code", "version": "2.1", "self_reported": true },
             "via": "mcp-stdio", "device": "d_7K2M9Q4W8XHZ", "model": "…", "trace": "00-…" },
  "op": "write",
  "at_ms": 1793000000000,
  "run": "r_01JB9Q7H2K3M4X7Q2W9Z",
  "proposal": "p_01JB9Q7H2K3M4X7Q2W9Z",
  "accepted_from": { "kind": "agent", "id": "mcp:claude-code", "…": "…" },
  "sources": [ { "uri": "quire://note/raw/paper.md", "anchor": { "…": "an Anchor" } } ],
  "trust": "trusted"
}
```

* `hash` is the content hash of the snapshot's text.
* `actor.kind`: `human`, `agent`, `job`, `import`, and from 0.15 `unknown` (a
  change Quire noticed but didn't make). `actor.id` is assigned by
  Quire (`human`, `human?`, `mcp:<key>`, `oauth:<client>`, `panel:<provider>`,
  `acp:<name>`, `job:<name>`, `import:<source>`), never taken from what a
  client says about itself; that goes in `client` with `self_reported`.
  `actor.unverified: true` marks an id made from a client's own name
  because it connected without a Quire-assigned key (policy can narrow it,
  never widen it; see [policy.md](policy.md)). `human?` is a decision made
  with `quire-cli agent accept` or `reject`: the person, or a program running
  the command for them. It has `kind: human`, `via: cli` and `unverified: true`.
* `via`: `mcp-stdio`, `mcp-http`, `panel`, `acp`, `cli`, `app`,
  `client-approval`, `sync`, and from 0.10 `web` (an edit in the web app of
  `quire-cli serve`; `actor.device_name` then names the server). Quire 0.9
  can't read a record with `web` and shows that version as a plain save.
* `op`: `write`, `create`, `rename`, `delete`, `propose`, `accept`, `reject`,
  `revert`, `read`, `batch`.
* `accepted_from` is set when a person accepted an agent's suggestion; then
  `actor` is the person, `op` is `accept`, and `proposal`, `run` and
  `sources` come from the proposal. A revert by `job:revert` has `op:
  revert` and its `batch` id in `batch`.
* A source with `read: true` is a note Quire gave this agent in the 12 hours
  before the write (at most the 16 newest): every untrusted one, and the trusted
  ones since its last change. `version` is the text it was given. Quire adds it; an agent
  can't leave it out.
* `trust` is `untrusted` for imports and for content derived from untrusted
  sources, those with `read: true` too, and for a version that still holds
  untrusted statements. Since 0.15 the ledger says which statements those are
  ([ledger.md](ledger.md)), and this field decides only for a note it has no
  record of. Sync carries it to other devices. Optional fields are left out when empty.

**History rules that depend on it** (`quire_vault::history`): a typing save
replaces the newest snapshot only when that snapshot was also a typing save
(no provenance) made less than two minutes earlier, so a human save right
after an agent's change never removes the agent's version. Pruning removes a
provenance file with its snapshot, and removes provenance files whose
snapshot is gone (0.8 prunes without knowing about them). Thinning (the
newest version per hour, day and week) never removes, for 90 days, a
snapshot with provenance or the snapshot just before it: undoing that change
needs both.
* A newest snapshot dated in the future (a clock that was ahead) is never
  replaced by a typing save.
* A snapshot of a note in a locked folder has no provenance file: it would
  hold a hash of the text.
* `<fnv>` is the 64-bit FNV-1a hash of the note's lowercased path, 16 hex
  digits, because it must not change with the Rust version.
* Snapshots kept: all from the last hour, then the newest per hour for a day,
  per day for 30 days and per week after that, at most 200.
* The person's tag and property batches write their new versions with
  provenance too (`actor` the person, `op: write`), so they stay undoable.
