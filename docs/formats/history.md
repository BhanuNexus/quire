# Version history: `.quire/history/<fnv>/`

Every saved version of one note. `<fnv>` is the 64-bit FNV-1a hash of the
note's lowercased path, 16 hex digits. Code: `quire_vault::history`,
`quire_vault::history_pack`.

| File | Holds |
|---|---|
| `<ms>.md.gz` | one version: gzip of the note's text, saved at `<ms>` (Unix ms) |
| `<ms>.prov.json` | who made that version: [provenance.md](provenance.md) |
| `<ms>.md.gz.qenc` | one version of a note in a locked folder: [locked-folders.md](locked-folders.md) |
| `older.pack` | the older versions of the note and their provenance, in one file |

`.quire/history/paths.jsonl` names the note of each folder:
[locked-folders.md](locked-folders.md#what-a-conversion-keeps-on-this-device).

## `older.pack`

A version in its own file takes at least one disk block (4 KiB on most
systems), its provenance another, and nearly the same text is compressed again
each time. A year of edits to 300 simulated notes (3,007 versions) took 21.2 MB
that way and 3.5 MB packed.

```
offset  size  value
0       8     "QUIREHP1"
8       4     length of the index, u32 little-endian
12      32    SHA-256 of the index
44      …     the index, JSON
…       …     the groups, one after another
```

The index is a list of groups, newest first:
`{"packed": <bytes>, "digest": [<32 bytes: SHA-256 of the packed bytes>], "versions": [{"at": <ms>, "text": <bytes>, "prov": <bytes>}]}`.
A group is raw deflate of its versions, newest first: the text, then the bytes
of its `.prov.json` as they were (`prov` is absent when it had none). A group
has at most 16 versions and, unless one version is larger, 1 MiB before packing,
so damage to one leaves the others readable.

* **When.** A version is packed once it is a day old: on a save when 8 or more
  files would go into the pack, and by the app's housekeeping, every 6 hours,
  from 2 files.
* **What is kept.** Packing removes no version. Thinning follows
  [provenance.md](provenance.md) and runs only when a new version is saved,
  for packed versions as for the others.
* **Nothing is removed before it is safe.** The pack is written by
  compare-and-swap over the one that was read, read back and compared; only then
  do the files go, each one only if the pack holds the same text and
  provenance. After a crash in between, a version is in both places and is
  listed once. A version that can't be read stays in its own file.
* **A pack that can't be read** is never written over; the person is told, and
  new versions are still kept in their own files.
* **Locked folders.** Versions of a locked note are never packed. Locking a
  folder, or moving a note into one, writes each packed version as its own
  encrypted file, checks it, and then deletes the pack.
  A folder locked while a pack is being written keeps that pack for the locking,
  which waits for the packing and then encrypts it. If another process did the
  locking, the pack can stay as plain text until the folder is next unlocked.
* **Renames** move the pack. If the new name already has one, they are joined.
