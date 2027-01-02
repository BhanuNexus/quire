# Shown reminders: `<config>/reminders/<vault>.json`

Which reminders this computer has shown for one vault, so that the app and
`quire-cli remind` show each one once. Device-local: it never syncs, and
losing it loses no note text. Type: `quire_app::remind_bg::FiredLog`. The
reminders themselves are in the notes ([tasks.md](tasks.md)).

`<vault>` is 8 hex characters: the upper half of the FNV-1a hash (64 bits)
of the vault's canonical path.

```json
{ "format": 1, "vault": "/home/ada/Notes",
  "fired": { "<reminder key>": "2026-11-05 09:31" } }
```

* `vault`: the folder, for a person who reads the file. Nothing reads it back.
* `fired`: for each reminder, its key and the local time it was shown. The
  key is the note's path, the task's text and the time it is due
  (`2026-11-05 09:30`), joined by U+001F. Entries older than
  30 days are dropped at the next save.
* No file yet: the first `quire-cli remind` shows nothing. It records the
  reminders already due, so that old ones don't all appear at once.
* Fields this version doesn't know are kept.
* A file with a newer `format` is read as far as possible and never written:
  `quire-cli remind` stops with a message, and the app still shows its own
  reminders.
* A damaged file is copied to `<vault>.json.unreadable` and a new one
  started, so reminders due in the last 7 days may show again. If the file
  can't be read or copied, it is left alone and `quire-cli remind` stops.

`<vault>.lock` beside it is empty. Whoever reads and writes the record holds
a lock on that file meanwhile. The record is written atomically.
