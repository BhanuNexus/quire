# Quire Sync: what is sent and stored

The wire protocol of the sync server, the sealed form of a revision, and
the files in a sync folder and on a device. Owner: sync
(`crates/quire-sync`, `apps/quire-sync-server`). Design:
[../design/0.13-sync.md](../design/0.13-sync.md) (compaction, removing a
device), [../design/0.12-sync.md](../design/0.12-sync.md) (S3 and WebDAV).

There is one form of everything. What another version wrote is refused with
what to do about it, before anything is written, and no note is touched.
Something without the number, or under another name, isn't Quire Sync's:

| What | Number | Another number |
|---|---|---|
| The protocol between client and server, under `/sync/v1` | 1 | `426`: update Quire, or update the server |
| A vault in a sync folder, S3 or WebDAV: `format` in `vault.json` | 1 | update Quire. Without a `vault.json` there is no vault |
| `.quire/sync/config.json`: `format` | 1 | higher: update Quire. Absent: the file is damaged, set sync up again on this device |
| The server's database: `PRAGMA user_version` | 1 | the server doesn't start and leaves the file as it is |
| A sealed revision: its first byte | 1 | not read |

## The protocol

* `GET /sync/v1/info` (no token) answers
  `{"protocol": {"min": 1, "max": 1}, "server": "0.14.0"}`. A client asks it
  before it lists, makes or joins a vault. A `404` there, or one without an
  `error` anywhere, means no Quire Sync server it can use is at that address.
* A client sends `Quire-Sync-Protocol: 1` with every request. Any other
  value, or none, gets `426` with
  `{"error": "…", "protocol": {"min": 1, "max": 1}}`, before the token is looked at.

| Method and path | What it does |
|---|---|
| `GET /health` | `ok` (no token needed) |
| `GET /sync/v1/info` | The protocols it speaks and its version (no token needed) |
| `GET /sync/v1/spaces` | List spaces (`space`, `created` in Unix seconds, `revisions`), so a new device can pick one (server token) |
| `POST /sync/v1/spaces` | Create a space with its wrapped key (server token) |
| `POST /sync/v1/spaces/{space}/devices` | `{"device": id}` gives `{"token": "…"}`, a token for one device, once (server token) |
| `GET /sync/v1/spaces/{space}/key` | The wrapped key, so a new device can join |
| `GET /sync/v1/spaces/{space}/changes?after=N&limit=M` | Revisions after `N`, at most 1,000; `latest` may be past the last one returned |
| `GET /sync/v1/spaces/{space}/files/{file}` | One file's revisions, oldest first, for history and restore |
| `POST /sync/v1/spaces/{space}/revisions/batch` | Push up to 1,000 revisions in one transaction (below) |
| `POST /sync/v1/spaces/{space}/revisions` | Push one revision, when it is too big for a batch: `200` accepted, `409` with the current head |
| `GET /sync/v1/spaces/{space}/wait?after=N&timeout=S` | Long-poll until the log passes `N`, at most 55 seconds |
| `GET /sync/v1/spaces/{space}/devices` | Devices: enrolled, removed, newest revision (`last_seq`), their own record |
| `PUT /sync/v1/spaces/{space}/devices/{device}/record` | A device's record about itself (sealed name, public key, version), by that device |
| `DELETE /sync/v1/spaces/{space}/devices/{device}` | Remove a device: its token stops working |
| `GET /sync/v1/spaces/{space}/keys` | The vault's key records, oldest first |
| `PUT /sync/v1/spaces/{space}/keys/{epoch}` | Add the next key record; `409` if another came first |

Every `/sync/v1` request except `info` needs `Authorization: Bearer <token>`. The
server's token lists and makes spaces and makes device tokens, nothing else;
everything in a space takes a device token of that space. Making or joining a
vault trades the server's token for the device's own, and only that one is
kept on the device. A removed device's token gets `403`.

## Batch push

* `POST /sync/v1/spaces/{space}/revisions/batch`, at most 1,000 revisions and 8 MiB:

  ```json
  {"revisions": [{"file": "…", "rev": "…", "parents": ["…"], "seq": 0, "device": "…", "sealed": "…", "chain": []}]}
  ```

  They are taken in order in one transaction: a later revision of the same
  file can build on an earlier one. The reply (`200`) has one outcome per
  revision, in order, and the log's latest position:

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
  parents, a chain longer than 3, more than 1,000 revisions, bytes that are
  not a sealed revision), `403` (a device writing as another), `422` (any
  revision sealed under an older key epoch than the space's newest; the
  client takes the new key and seals again).
* A client sends at most 1,000 revisions and 4 MiB of body a request. On
  `413` (a proxy's smaller limit) it halves the byte cap for the rest of the
  session and sends the same revisions again, down to one a request; a
  revision refused alone in a batch goes through `POST …/revisions`. A
  connection cut while sending more than one revision halves the cap too,
  until a pass goes without a cut; a cut on one revision is an ordinary
  offline error.

## A sealed revision

```text
0x01 | key epoch (u32, little-endian) | nonce (24 bytes) | XChaCha20-Poly1305 text and tag
```

Bound to it, so none of it can be changed: the vault, file, revision and
device ids, the parents, the chain and the epoch
(`quire-sync/revision/v1/<space>/<file>/<rev>/<device>/<parents>/<chain>/<epoch>`).
Every transport writes and reads this form only. Wrapped keys, sealed device
names and earlier keys use `0x01 | nonce | text and tag`, each bound to its
own purpose, so neither form opens as the other. The content is JSON, padded so that its length says little:

```json
{ "path": "wiki/Ropes.md", "deleted": false, "text": "…", "from": "Asha's laptop", "at": 1793577600000,
  "actor": { "id": "mcp:claude-code", "label": "Claude Code", "kind": "agent" } }
```

`actor` is present only when the version being sent is exactly what an agent,
job or importer wrote (its history snapshot's provenance); absent for the
person's own edits. A receiving device records it as the provenance of the
incoming version (`via: "sync"`). It may hold `"trust": "untrusted"`, when
that version is untrusted; the receiving device then marks it so. Absent says
nothing about trust. An untrusted version the person wrote or accepted is sent
with `kind: "unknown"`.

## A sync folder

```text
<space>/vault.json
<space>/devices/<device>/000001.jsonl     that device's revisions: notes, attachments and .quire/shared/**
<space>/keys/                             key records
<space>/snapshots/                        compacted history
```

```json
{ "format": 1, "space": "…", "created": 1793577600, "wrapped_key": { … } }
```

Storage (S3, WebDAV) holds the same `vault.json` and the same revisions, one
object each. A vault whose `format` isn't 1 is refused, also when another
device changes it under a running sync. A `vault.json` that is missing or
can't be parsed yet may still be downloading: the devices already in the vault
go on, and joining waits. A new vault is made only under an id that holds
nothing yet, so it never mixes with what was there.

## `.quire/sync/config.json` (vault, device-local)

| Field | Meaning |
|---|---|
| `format` | 1. A file with a higher one is never replaced |
| `server`, `folder` or `remote` | where the vault syncs |
| `space`, `device`, `device_name` | the vault, and this device in it |
| `only`, `exclude` | folder prefixes ending in `/`, when a selection is set |
| `shared_state` | `"on"` or `"off"`: whether `.quire/shared/**` syncs here (`quire-cli sync share <vault> on\|off`). Absent: not chosen, and the first such file from another device turns it on, so those files are never mistaken for deleted ones |

With `shared_state` on, `.quire/shared/**` (files up to 10 MB, including the
review history under `.quire/shared/agent/`, [shared-review.md](shared-review.md))
travels with the notes. Off, the files here stay as they are: nothing of them
is sent, written or deleted. A review history file that another device removed
is deleted, not moved to `.trash/`.

A file that can't be read or parsed, or lacks a field, is an error, never
"sync is off"; setting sync up again replaces it.

## `.quire/sync/lock` (vault, device-local)

An empty file. The process that syncs the vault on this device holds an
exclusive OS file lock on it (`flock` on Unix, `LockFileEx` on Windows) for
as long as it runs: the app's worker, `quire-cli sync watch`, `serve --sync`,
or one `sync once`. `sync scope` takes it too, so a selection never changes
under a running pass. The OS releases it when the process ends, however it
ends; the file itself stays. A second app or `watch`/`serve` waits for the
lock and says so ("Quire is already syncing this vault (the app or
`quire-cli serve`)"); `once` and `scope` refuse.

## Engine state

Device-local, in the record described in [sync-state.md](sync-state.md):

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
* `skipped {file id: {path, rev, why}}`: a revision from another device
  that this one couldn't store, because its name is one this computer
  refuses (`:`, `?`, a trailing dot, `aux.md`… on Windows; a name longer
  than the disk allows) or because a different file here already has that
  name when capital letters don't count (Windows, macOS). The revision is
  skipped here: what this device has of the note stays as it was and is
  neither sent nor sent as deleted, and the person is told once. It is
  tried again (fetched from the note's history) when the name can be
  stored here; a newer revision of the note is applied as usual.
* `deletes_sent [{at, held, sent}…]`: one entry per pass of the last hour
  that sent counted deletes (Unix ms on this device's clock, notes held
  before it, deletes sent), at most 64 (older ones folded together). A pass
  whose deletes, added to these, are more than 10 and more than half of
  the most notes held among them sends nothing and asks first. A time
  after now counts as now. Deletes under `.quire/` and a note replaced by
  its encrypted file (or back) don't count; more than one vault settings
  file (`.quire/shared/` outside `agent/`) deleted in one pass asks too.

Not in the state but next to it: `.quire/sync/held-deletes.json`,
written when a pass held deletes back:
`{"at": ms, "notes": [{"file": id, "path": p}…], "settings": true?, "allowed_until": ms?}`
(`settings`: vault settings files rather than notes).
*Send these deletes* in Settings → Sync (or `quire-cli sync allow-deletes
<vault>`) sets `allowed_until` 15 minutes out, only if `notes` is still the set
shown (same count and digest of the ids); until then, a pass whose
counted deletes are all among `notes` sends them. A different set is held
back again (the file is rewritten without `allowed_until`); the file goes
once a pass succeeds.
