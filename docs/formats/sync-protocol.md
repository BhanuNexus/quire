# Quire Sync: protocol versions and format fields

What changed in Quire Sync for 0.9 (design 0.9 §B.5). Owner: WS-B. The
rest of the sync design is in `docs/design/sync.md`.

## Protocol versions

| Version | Quire | What it adds |
|---|---|---|
| 1 | 0.5–0.8 | revisions, spaces, long polls |
| 2 | 0.9 | `GET /v1/info`, the `Quire-Sync-Protocol` header, per-space minimums, `actor` in revisions |
| 3 | 0.13 | a token per device, key epochs, and a header bound whole to its sealed text |

* `GET /v1/info` (no token) answers `{"protocol": {"min": 1, "max": 3}, "server": "0.13.0"}`.
  A `404` means a 0.8 server: protocol 1.
* Clients send `Quire-Sync-Protocol: 3` on every request; a request without
  it is protocol 1.
* `PUT /v1/spaces/{id}/min_protocol` with `{"min": 2}` (token needed) raises
  the space's minimum; it is never lowered. A client below the minimum gets
  `426` with `{"error": "…", "min": 2}`. Servers keep it in the
  `space_settings` table.

## The server's routes

| Method and path | What it does |
|---|---|
| `GET /health` | `ok` (no token needed) |
| `GET /v1/info` | The protocols it speaks, its version and its `features` (no token needed) |
| `GET /v1/spaces` | List spaces (`space`, `created` in Unix seconds, `revisions`), so a new device can pick one |
| `POST /v1/spaces` | Create a space with its wrapped key |
| `GET /v1/spaces/{space}/key` | The wrapped key, so a new device can join |
| `PUT /v1/spaces/{space}/key` | Replace it (passphrase change) |
| `GET /v1/spaces/{space}/changes?after=N&limit=M` | Revisions after `N`, at most 1,000; `latest` may be past the last one returned |
| `GET /v1/spaces/{space}/files/{file}` | One file's revisions, oldest first, for history and restore |
| `POST /v1/spaces/{space}/revisions` | Push one revision: `200` accepted, `409` with the current head |
| `POST /v1/spaces/{space}/revisions/batch` | Push up to 1,000 revisions in one transaction (0.14, below) |
| `GET /v1/spaces/{space}/wait?after=N&timeout=S` | Long-poll until the log passes `N`, at most 55 seconds |
| `PUT /v1/spaces/{space}/min_protocol` | `{"min": 2}`: refuse older clients for this space |
| `GET /v1/spaces/{space}/min_protocol` | `{"min": N}` (0.13) |
| `POST /v1/spaces/{space}/devices` | `{"device": id}` gives `{"token": "…"}`, a token for one device (server token only; 0.13) |
| `GET /v1/spaces/{space}/devices` | Devices: enrolled, removed, newest revision (`last_seq`), their own record (0.13) |
| `PUT /v1/spaces/{space}/devices/{device}/record` | A device's record about itself (sealed name, public key, version), by that device (0.13) |
| `DELETE /v1/spaces/{space}/devices/{device}` | Remove a device: its token stops working (0.13) |
| `GET /v1/spaces/{space}/keys` | The vault's key records, oldest first (0.13) |
| `PUT /v1/spaces/{space}/keys/{epoch}` | Add the next key record; `409` if another came first (0.13) |

Every `/v1` request except `info` needs `Authorization: Bearer <token>`: the
server's token, or (0.13) a device token for that space. A space at protocol 3
takes device tokens only, except to make one; a removed device's token gets
`403`.

## Batch push (0.14)

A server that takes many revisions in one request says so in `GET /v1/info`;
the protocol stays 3 and no space minimum is raised
(`docs/design/0.14-sync-speed.md` §3.4).

* `GET /v1/info` gains `"features": ["batch-push"]`. A 0.13 server sends no
  `features` (read as empty); a 0.13 client ignores the field.
* `POST /v1/spaces/{space}/revisions/batch`, behind the same token and
  protocol checks as `POST …/revisions` (`401`, `403` for a device token
  writing as another device or a removed device, `426` below the space's
  minimum). Body, at most 1,000 revisions and 8 MiB:

  ```json
  {"revisions": [{"file": "…", "rev": "…", "parents": ["…"], "seq": 0, "device": "…", "sealed": "…", "chain": []}]}
  ```

  Each revision has the shape of a single push. They are taken in order in
  one transaction: a later revision of the same file can build on an earlier
  one. The reply (`200`) has one outcome per revision, in order, and the
  log's latest position:

  ```json
  {"outcomes": [{"accepted": {"seq": 41}}, {"conflict": {}}, {"lost_parent": {}}], "latest": 42}
  ```

  `accepted` is stored as its file's head; `conflict`: its first parent is no
  longer the head (no head is sent back, unlike a single push's `409`);
  `lost_parent`: its first parent is not stored. A revision already stored
  for its file, from the same device with the same sealed bytes (the batch
  sent again after its reply was lost), is `accepted` at the position it
  has, and nothing is stored twice; the same ids with anything else are a
  `conflict`.
* Refused whole, nothing stored: `400` (a malformed id, more than two
  parents, a chain longer than 3, more than 1,000 revisions), `403`, `426`,
  `422` (any revision sealed under an older key epoch than the space's
  newest; the client takes the new key and seals again).
* Clients (0.14): read `features` once a session; send at most 1,000
  revisions and 4 MiB of body a request. On `413` (a proxy's smaller
  limit) they halve the byte cap and send the same revisions again, down to
  one a request, then use `POST …/revisions` for the rest of the session. A
  connection cut while sending more than one revision halves the cap too,
  down to one revision, until a pass goes without a cut; a cut on one
  revision is an ordinary offline error. Without the feature, or
  on a `404`/`405` from the route, they push one revision a request as 0.13
  does.

## `actor` in a revision's content

Inside the encrypted content of a revision (so the server never sees it),
next to `path`, `text`, `from` and `at`:

```json
{ "path": "wiki/Ropes.md", "deleted": false, "text": "…", "from": "Asha's laptop", "at": 1793577600000,
  "actor": { "id": "mcp:claude-code", "label": "Claude Code", "kind": "agent" } }
```

Present only when the version being sent is exactly what an agent, job or
importer wrote (its history snapshot's provenance); absent for the person's
own edits. A receiving 0.9 device records it as the provenance of the
incoming version (`via: "sync"`); 0.8 devices ignore the field. Since 0.15
`actor` may hold `"trust": "untrusted"`, when that version is untrusted; the
receiving device then marks it so. Absent says nothing about trust. An untrusted
version the person wrote or accepted is sent with `kind: "unknown"`.

## `space.json` in a sync folder

```json
{ "format": 1, "space": "…", "created": 1793577600, "wrapped_key": { … } }
```

0.9 adds an optional `min_reader`. 0.8 refuses any `format` above 1. From
0.9 on, a reader refuses a space only when `min_reader` is above the format
it reads (2), and otherwise ignores a higher `format`. 0.9 writes `format: 1`
without `min_reader`, including when the vault shares settings (below).
Unknown fields are kept.

## The settings lane in a sync folder

```text
<space>/devices/<device>/000001.jsonl          notes and attachments (0.8 and 0.9)
<space>/shared/devices/<device>/000001.jsonl   .quire/shared/** (0.9 only)
```

With "Also sync vault settings and review history" on, `.quire/shared/**`
(files up to 10 MB; from 0.10 that includes the review history under
`.quire/shared/agent/`, [shared-review.md](shared-review.md)) travels in a
lane of its own: the same log layout and
rules, under `<space>/shared/`, with its own revisions and engine state
(`.quire/sync/state-shared.json`, `.quire/sync/lane-shared/folder-seq`).
Quire 0.8 reads only `<space>/devices/`, so it never sees those files, even
on a device that joined before. (A 0.8 device that received them would write
them, miss them on its next pass because it doesn't list hidden files, and
send their deletion to every device.) The notes lane never lists, writes or
deletes anything under `.quire/shared/`. 0.8 devices keep syncing notes.

## `.quire/sync/config.json` (vault, device-local)

Adds `"shared_state": true` when "Also sync vault settings and review
history" is on. Absent means off; 0.8 ignores the field.

* Through a server, `.quire/shared/**` travels with the notes, and turning
  it on first raises the space's minimum protocol to 2, so 0.8 clients get
  `426`. A 0.9 device that receives a `.quire/shared/` file from another
  device turns it on too, so it never mistakes those files for deleted ones.
* In a sync folder, turning it on starts the lane (`<space>/shared/devices/`).
  A 0.9 device that never ran the lane joins it when it finds it.
* `quire-cli sync share <vault> on|off` (0.10) does the same from a server.
* Review history (0.10) under `.quire/shared/agent/` is written and read by
  0.10 devices only; a 0.9 device carries those files like any other
  settings file and reads none of them. A file there that another device
  removed is deleted, not moved to `.trash/`.

### Selective sync (0.10)

`only` and `exclude` (folder prefixes ending in `/`) are written only when a
selection is set. Then the device id is stored as `partial_device` instead
of `device`: Quire 0.9 requires `device`, so it doesn't load the file and
shows sync as off for that vault, rather than sync it from an empty engine
state over the notes already there. 0.10 reads either key; clearing the
selection (`sync scope --all`) writes `device` again. The engine state
moves to `state-partial.json` while a selection is set (0.9 never reads it);
from 0.14 the folder `state-partial.d` ([sync-state.md](sync-state.md)).

## `.quire/sync/lock` (vault, device-local, 0.10)

An empty file. The process that syncs the vault on this device holds an
exclusive OS file lock on it (`flock` on Unix, `LockFileEx` on Windows) for
as long as it runs: the app's worker, `quire-cli sync watch`, `serve --sync`,
or one `sync once`. `sync scope` takes it too, so a selection never changes
under a running pass. The OS releases it when the process ends, however it
ends; the file itself stays. A second app or `watch`/`serve` waits for the
lock and says so ("Quire is already syncing this vault (the app or
`quire-cli serve`)"); `once` and `scope` refuse. Quire 0.9 doesn't take the
lock, so don't run a 0.9 app on a vault that a 0.10 process syncs on the
same machine.

## Engine state additions (0.10, `state*.json`)

Device-local and ignored by 0.9 (serde defaults):

* `Tracked.absorbed`: the note was created at the same path with the same
  text on two devices (an agent's "create" accepted on both); the one with
  the larger file id is kept as deleted here and its delete is sent, so
  every device files the two as one note.
* `Tracked.kept {path, base}`: the note left this device's selection; its
  copy stays at `path`, last synced as `base`. When the selection grows
  again, changes made to the copy are merged with the note as it is now.
* `left {path: {file, base?}}`: paths where an old copy of a note that moved
  on or was deleted elsewhere may still be on this disk. When one comes into
  the selection, a file there that is exactly a version of that note goes to
  `.trash/`; a changed one is merged if the note comes back to that path in
  the same pass, otherwise it is sent as a note of its own.
* Notes the engine doesn't hold yet (new, or inside a selection that grew)
  are applied from their latest revision in the pulled batch only, never by
  replaying their history.


## Engine state additions (0.13.2, `state*.json`)

Device-local; older versions ignore the field (serde defaults) and drop it
when they save the state:

* `skipped {file id: {path, rev, why}}`: a revision from another device
  that this one couldn't store, because its name is one this computer
  refuses (`:`, `?`, a trailing dot, `aux.md`… on Windows; a name longer
  than the disk allows) or because a different file here already has that
  name when capital letters don't count (Windows, macOS). The revision is
  skipped here: what this device has of the note stays as it was and is
  neither sent nor sent as deleted, and the person is told once. It is
  tried again (fetched from the note's history) when the name can be
  stored here; a newer revision of the note is applied as usual. A version
  before 0.13.2 that saves the state forgets the entry: the note then
  arrives on that device only when it changes again.

* `deletes_sent [{at, held, sent}…]`: one entry per pass of the last hour
  that sent counted deletes (Unix ms on this device's clock, notes held
  before it, deletes sent), at most 64 (older ones folded together). A pass
  whose deletes, added to these, are more than 10 and more than half of
  the most notes held among them sends nothing and asks first. A time
  after now counts as now. Deletes under `.quire/` and a note replaced by
  its encrypted file (or back) don't count; more than one vault settings
  file (`.quire/shared/` outside `agent/`) deleted in one pass asks too.
  (Development builds of 0.13.2 wrote `deletes {since, held, sent}`
  instead; it is ignored.)

Not in the state but next to it: `.quire/sync/held-deletes.json` (0.13.2),
written when a pass held deletes back:
`{"at": ms, "notes": [{"file": id, "path": p}…], "settings": true?, "allowed_until": ms?}`
(`settings`: vault settings files rather than notes).
*Send these deletes* in Settings → Sync (or `quire-cli sync allow-deletes
<vault>`) sets `allowed_until` 15 minutes out, only if `notes` is still the set
shown (same count and digest of the ids); until then, a pass whose
counted deletes are all among `notes` sends them. A different set is held
back again (the file is rewritten without `allowed_until`); the file goes
once a pass succeeds.

A state file that can't be parsed is copied to `<name>.unreadable` and sync
starts afresh, with a notice (0.13.2; before, it started afresh silently).
