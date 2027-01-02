# Shared review history: `.quire/shared/agent/`

Review history that travels between devices (0.10). Written only while
"Also sync vault settings and review history" is on (`shared_state` in
[sync-protocol.md](sync-protocol.md)), before each sync pass; read after
it. Design: [../design/0.10-agentsync.md](../design/0.10-agentsync.md).
Owner: WS-A. Code: `quire_agent::shared`.

```text
.quire/shared/agent/.gitignore                         "*" (not for git)
.quire/shared/agent/devices/<device>.json             a device's id and name
.quire/shared/agent/proposals/<device>/<id>.json      proposals its agents made
.quire/shared/agent/decisions/<device>/<id>.json      what was decided on it, per proposal
.quire/shared/agent/ledger/<device>/<yyyy-mm>.jsonl   its ledger, without reads
.quire/shared/agent/texts/<device>/<yyyy-mm>.jsonl    texts its changes need to be undone
```

A month of `ledger` or `texts` goes on in numbered parts (see
[Parts of a month](#parts-of-a-month)).

Every file has **one writer**: the device named in its path. `<device>` is
a device id (`[A-Za-z0-9_-]{1,64}`); anything else is ignored. A reader
skips a file whose `format` (or a line whose `v`) is higher than it knows.
No file grows past 4 MB (sync skips files over 10 MB, and would take one
that grew past that for deleted).

**Readers treat other devices' files as untrusted** (0.10.2). Files are
not signed yet, and any device with the vault key could write any of them,
so a reader:

* takes a device to be the folder its files are in: `devices/<id>.json`
  must contain `"id": "<id>"`, a proposal's `origin.id` and `actor.device`
  must be the folder's device and its actor not a person (`kind` `human`),
  a ledger line's `actor.device` must be the folder's device, and
  decisions are recorded with the folder's device;
* checks every path (proposal changes' `path`, `from`, `to`; ledger lines'
  `path`, `to`) like a path an agent names, with no hidden segment at all
  (`.quire` included), and inside the vault through symlinks: a proposal
  with a bad path is skipped, a ledger line dropped;
* may lower a mirrored proposal's `trust`, never raise it;
* shows `name` as the device's own claim, with its id;
* writes its own files from its local state, never from the shared copy of
  its folder.

## `devices/<device>.json`

```json
{ "format": 1, "id": "d_7K2M9Q4W8XHZ", "name": "home server" }
```

The name shown in the Inbox and Activity, as the device's own claim:
"Claude · on “home server” (self-reported name, device d_7K2M9Q…)". The
file name must be `<id>.json` with the same `id`, or the file is ignored.

## `proposals/<device>/<id>.json`

A proposal as on its device ([proposals.md](proposals.md)), without the
`review` caches, with `origin`:

```json
{ "format": 1, "id": "p_…", "status": "pending", "…": "…",
  "origin": { "id": "d_7K2M9Q4W8XHZ", "name": "home server" } }
```

Above 256 KiB it is stored packed (the whole JSON gzipped, then base64):

```json
{ "format": 1, "id": "p_…", "updated": 1793000000000, "status": "pending",
  "origin": { "id": "d_…" }, "packed": "H4sIAAAA…" }
```

A proposal that would still be over 4 MB isn't shared (it is reviewed on
its own device). Published while waiting and for 30 days after it is
resolved. Only the device in `origin.id` (the folder name) publishes a
proposal.

Another device copies a waiting proposal into its own store
(`.quire/agent/proposals/<id>.json`) as a **mirror**: the same file, with
`origin` and `origin_body` (the hash of the fields taken from the origin:
status, title, rationale, sources, trust and each change's op, paths and
texts). When the origin's copy changes, the mirror takes it and keeps
what was decided locally.

## `decisions/<device>/<id>.json`

Everything decided on `<device>` about proposal `<id>`:

```json
{ "format": 1, "proposal": "p_…", "device": "d_desk", "updated": 1793000100000,
  "hunks": [ { "path": "Launch.md", "hunk": "h_9a1c3e0b2f11", "action": "accepted", "at": 1793000100000 } ],
  "decided": [ { "path": "Launch.md", "action": "rejected", "old": ["bring snacks."],
                 "new": ["bring snacks and water."], "before": "we ship on monday.",
                 "at": 1793000100000, "device": "d_desk" } ],
  "changes": [ { "path": "Launch.md", "op": "edit", "state": "partially_applied", "at": 1793000100000 } ] }
```

* `hunks`: hunk decisions, as `decisions` in [proposals.md](proposals.md)
  (`action` `accepted`, `rejected` or `edited` with `text`).
* `decided`: what each decided hunk held (see `decided` in
  [proposals.md](proposals.md)).
* `changes`: a change's final state set on this device (`path` is its
  subject: the old path of a rename).
* Events are only added. The file goes 30 days after its last event once
  the proposal is no longer shared.

**Merging** (the same on every device): per hunk, a decision that wrote
text (`accepted`, `edited`) wins over `rejected`, then the earliest
(`at`, device); per change, the highest state (`applied` >
`partially_applied` > `rejected` > `superseded`), then the earliest. A
device that takes in a decision never writes the note: the note arrives by
sync from the device where the person decided.

A proposal that was waiting on the reader and is settled by another
device's decisions gets `"settled_by": {"device": "d_desk", "at": …}` in
the reader's local copy (shown as "decided on …" in the Inbox) and a
ledger entry. If the person reopens it there, the copy gets
`"reopened_at": <ms>`: the other devices' states and hunk decisions are
dropped from it, and their events with `at` up to then are ignored.

The writer keeps what it exported in `.quire/agent/sent-decisions/<id>.json`
(local, never synced) and adds new events to that, so events that appear
in its shared copy from elsewhere are not passed on as its own.

## `ledger/<device>/<yyyy-mm>.jsonl`

The lines of `.quire/agent/ledger/<device>/<yyyy-mm>.jsonl`
([ledger.md](ledger.md)), every month, except `read` events and the trusted
sources that only say what an agent read, in
[parts](#parts-of-a-month). Other devices read it read-only (Activity,
revert, who last changed a note).

## `texts/<device>/<yyyy-mm>.jsonl`

Texts another device may need to undo this device's recent changes (its
history may lack them: two agent writes between syncs, a pruned history):

```json
{"v":1,"hash":"sha256:…","gz":"H4sIAAAA…"}
```

The before and after texts of ledger entries (`write`, `create`, `delete`,
`revert`, `accept`) of the last 35 days, gzipped and base64-encoded, by
the month of the entry; each text at most 256 KiB, each month at most 4 MB
over all its [parts](#parts-of-a-month). This month's and the last month's
files are kept. Revert looks here when
the note's history on this device has no version with that hash.

## Parts of a month

Sync uploads a changed file whole, and the sync target keeps each version
of it (90 days by default). So a month of `ledger` or `texts` is split
into parts of at most 256 KiB: `<yyyy-mm>.jsonl`, then
`<yyyy-mm>.2.jsonl`, `<yyyy-mm>.3.jsonl` and so on, and new lines change
only the last one.

* Lines are never split, and a part that is full never changes. A line
  longer than 256 KiB gets a part of its own; a ledger line of 4 MB or more
  isn't shared.
* A ledger month whose shared first part is above 256 KiB and holds more
  than one line was split at 4 MB by an earlier version. It goes on with
  4 MB parts, so nothing already shared is uploaded again.
* A `texts` file above 256 KiB stays as it is, and the month goes on in the
  next part.
* A reader takes every `.jsonl` file in the folder, ordered by month, then
  by part number (`.10` after `.9`), then sorts ledger entries by `at`.
  Versions that order parts by file name read the same lines; only entries
  of the same millisecond in different parts can change places.
* A month that can't be read keeps the parts already shared, and the person
  is told.
