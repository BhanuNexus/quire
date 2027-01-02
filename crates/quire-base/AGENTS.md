# AGENTS.md: quire-base

The bottom of the crate graph: stateless helpers for a job that several crates do and that must be done one way.
It knows nothing about notes, vaults, sync, settings or the UI, has no caches, threads or globals, and depends on no
other workspace crate. A helper one crate uses stays in that crate. A new dependency here is a dependency of every
crate, so say why in the pull request. Edition: both (P5).

## Invariants
- The raw calls these modules wrap (`std::fs::rename`, `getrandom::fill`, `ureq::Agent::config_builder`) are refused
  everywhere else. [lint] `disallowed-methods` in `clippy.toml`

### `fs`: the one atomic write (P4)
- Readers see the old file or the new one, never half of either. [test] `a_failing_write_leaves_the_old_file_and_no_temporary_file`
- Rename with `std::fs::rename`, not `tempfile`'s `persist`: `persist` calls `MoveFileExW`, which fails on Windows while
  another program has the destination open for reading. [review only]
- On Windows, access denied is worth retrying for a rename and not for a read, where it can be a real permission error.
  [test] on Windows, in `fs.rs`
- `Options::EXISTING_FOLDER` never makes the folder: a shared folder that is missing was removed on purpose.
- `Options::lazy` skips the flush to disk. Use it only for caches and for counters that may lag after a crash.
- `failing` and the `test-hooks` feature exist for other crates' tests. Turn the feature on only as a dev-dependency.

### `cache`: the one cache container
- Any doubt about a cache means there is no cache. It is never migrated. A valid file in a newer format is left alone (P3).
- The numbers in `Kind` are persisted and never reused. Format: `docs/formats/cache-container.md`.

### `path`: one check, named rules
- The rules differ on purpose; the tests pin what each accepts. `HideEntry` is the loosest because an entry it refuses is
  dropped, and a dropped entry hides nothing.
- No rule trims. A caller that accepts `/notes/` as typed trims first.

### `enc`: three ways to percent-decode
- `percent_decode_strict` when a path or a name results, so a mangled name is never taken for another.
  `percent_decode_lossy` for text shown or matched. `percent_decode_bytes` when the caller decodes the bytes itself.

### `rand`, `recovery`, `net`
- A failed random source is an error, never zeros: a zero key looks like any other.
- The recovery-key format is written on paper by people. Never change it.
  [test] `the_format_people_wrote_on_paper_never_changes`
- A client that signs requests or sends a password uses `Redirects::Refuse`, so nothing follows it to another host.
- `net` is a feature only the crates P6 allows on the network turn on, so `ureq` stays out of every other build.

### `dates`
- People type these patterns into templates and settings, so they read and write exactly as chrono 0.4 did.
  Design: `docs/design/0.14-jiff.md`. [test] `tests/chrono_oracle.rs` compares with chrono, its only use.
- jiff has no leap seconds: `:60` reads as the last nanosecond of second 59.
- A front matter date may carry a time, so `parse_ymd_prefix` reads the first ten bytes. A date field a person typed into
  uses `parse_ymd`, which reads the whole text.
