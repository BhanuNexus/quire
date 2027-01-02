# Sync state: `.quire/sync/state.d/`

What sync did last on this device: for every synced file, its revision,
path and a print of its synced text, and the texts that three-way merges
start from. Device-local; never synced, never needed on another device
(losing it costs conflict copies, never text). Design:
[../design/0.14-sync-speed.md](../design/0.14-sync-speed.md) §3.2, §3.3, §3.7.
Owner: sync (`crates/quire-app/src/vault_sync/journal.rs`).

One folder, whatever part of the vault syncs here.

```
state.d/
  checkpoint-000007.json   the whole state, without texts
  journal-000007.jsonl     what changed since that checkpoint, one line a commit
  bases-000003.pack        merge-base texts, at most 16 MiB a pack
  bases-000004.pack        the pack being appended to
```

Only the process holding `.quire/sync/lock` writes here.

## Checkpoint: `checkpoint-<6 digits>.json`

One line, then a newline:

```
{"format":1,"h":"<SHA-256 of d, 64 lower-case hex>","d":<body>}
```

`d` is the body's JSON exactly as written (the hash is of those bytes):

| Field | Meaning |
|---|---|
| `state` | the engine state (`quire_sync::SyncState`): `cursor`, `files` (by file id: `path`, `synced_path`, `head`, `head_seq`, `base`, `deleted`, and when set `outside`, `absorbed`, `kept`, `up`, `disk`), `left`, `skipped`, `deletes_sent`. `base` (and `kept.base`, `left.*.base`) is a **print**: 64 hex of SHA-256 of the synced text (for an attachment, of its base64, as their fingerprint has it). `disk` is the vault manifest's hash of the bytes last known equal to the base. |
| `verified_at` | Unix ms of the last pass that read every note again; 0: never |
| `packs` | `{"<pack number>": <bytes the record names>}` |
| `places` | `{"<print>": [pack, offset, length]}`: where each note base's record is |

A `format` newer than this build knows is an error ("written by a newer
Quire; update Quire on this device"), never a fresh start.

## Journal: `journal-<6 digits>.jsonl`

The changes since the checkpoint of the same number, one line a commit:

```
{"h":"<SHA-256 of d>","d":{"files":{"<id>":<entry>|null},"cursor":7,"places":{"<print>":[1,0,90]|null},…}}
```

`files` and `places` hold only the entries that changed (`null`: removed);
`cursor`, `left`, `skipped`, `deletes_sent`, `verified_at` and `packs` are
there, whole, only when they changed. A commit that changes nothing writes
nothing. Once the journal passes a quarter of the checkpoint (at least
256 KiB), it is folded into the next checkpoint.

## Packs: `bases-<6 digits>.pack`

Records one after another, no header:

```
u32 length (little-endian, of `bytes`) | 32-byte print | u8 codec | bytes
```

Codec 0: the text as UTF-8; 1: raw deflate (level 1), used when smaller. A
record is good when its print is the SHA-256 of its text. Only note texts
are kept (attachments, settings files and encrypted files are never
merged); an empty text needs no record. A pack is appended to until it
passes 16 MiB.

## Writing

* **A commit**, at the end of a sync pass: flush the packs appended to
  (`sync_data`, and the folder when a file was made), then append the
  journal line and flush it. Data first, then what names it.
* **Compaction**: a pack (other than the one appended to) whose named
  records are under half its bytes has them copied to the active pack; the
  commit names their new places and drops the pack from `packs`, then it
  is deleted. On disk the packs stay under twice the live bytes plus one pack.
* **Locked folders**: when the last committed record named the text of a
  note in a folder that is locked now and the new one doesn't (its delete
  was sent, or the scrub cleared it), every pack with any unnamed bytes, the
  active one included, is compacted in that same commit, so no version of
  that text, nor the text of a note deleted earlier, stays in a pack; the
  packs of records kept aside as damaged (`state.d.unreadable…`) are deleted
  then too (`docs/design/0.11-secure.md`). A purge is also when the last committed
  record named a note's text that the new one doesn't, and the new one
  tracks an encrypted file the old one didn't (a note moved into a folder
  that was already locked). A purge commit writes a checkpoint, not a
  journal line, so no older line keeps the locked note's print or stamp.
* The copy kept aside when a record is damaged (below) stays until the next
  time a folder is locked: that purge deletes the kept copy's texts. A pack whose delete fails is
  tried again at the next commit.
* A write that wrote nothing (a full disk) keeps appending to the same
  pack; one that left part of a record behind moves on to a new pack.
* **A checkpoint** is written whole with `quire_base::fs::write_atomic`
  (flushed, then renamed); then the older checkpoint and journal are
  deleted.

## Opening

* The highest checkpoint that parses and passes its hash; then its
  journal's lines in order while each one ends in a newline and passes
  its hash.
* Only once those were accepted: the journal is cut after its last good
  line, each pack is cut to the bytes `packs` names, and checkpoints,
  journals and packs the record doesn't name (and temporary files) are
  deleted.
* **Can't be read now** (listing the folder, or reading a checkpoint or
  the journal fails for another reason than "not found"): an error; the
  pass doesn't run and nothing is changed.
* **No checkpoint parses**: the folder is renamed whole to
  `state.d.unreadable` (`-2`, `-3`… if taken), sync starts afresh and says
  so once. Its packs are deleted the next time a folder is locked.
* **The highest checkpoint is damaged, a lower one parses**: the lower one
  is used (it is complete: a checkpoint is written before the older pair is
  deleted), the damaged file is renamed to `….unreadable`, and a notice says so.
* **A torn last line** (no newline, or its hash fails, with no good line
  after it): a crash's leftover, cut silently.
* **A bad line followed by good ones**: damage. The state up to that line
  is used and saved as a new checkpoint; the journal is renamed to
  `….jsonl.unreadable`; a notice says so.
* **A pack record that is missing, short or fails its print**: that base
  is missing. A merge that needs it keeps both versions (the other device's
  as a conflict copy); a notice says so once. A pack that can't be read now
  fails the pass that needs it.
* A folder with no checkpoint at all (a first commit that stopped before
  its checkpoint) names nothing: it is deleted.
* `sync status`, history and setup read the record without changing it.

## Setting sync up and stopping it

Changing the folder selection keeps the record. Setting sync up, joining and
stopping remove it. Files of Quire 0.13 and before in `.quire/sync/`
(`state.json` and the like) are neither read nor deleted.
