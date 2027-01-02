# AGENTS.md: quire-cli

Headless Quire over the core the desktop uses: one-shot commands, the MCP server (`mcp`), the web app for self-hosters (`serve`)
and sync without the app (`sync`). Results go to stdout, errors and progress to stderr. Edition: both (P5); Lite leaves out
the `typeset` feature (`pdf`). `eval` and `bench-hooks` are development features, never in releases.

The commands are a library: `src/main.rs` is the program of its own that Windows gets and that tests and CI run. On Linux and
macOS the packages ship only `quire`, with `quire-cli` a link to it, and the desktop's `main` hands over when it is started by
that name. `current_exe` then gives `quire` on Linux, so a path that is written down for later comes from `this_command_line`
(`commands/mod.rs`) or `clipper::native_host_program`. [test] `apps/quire-desktop/tests/one_program.rs`

## Adding a command
- `src/commands/` has one module per area, each with a `COMMANDS` table; declare the module in `mod.rs` and add its table to `all`.
- `usage` is what people read in `--help`, which is built from the tables; `rank` is the place in it, everyday commands first.
  [test] `help_starts_with_the_everyday_commands_and_names_are_unique`
- The flags that take a value are found by reading the usage texts, so write a value as a placeholder (`N`, `<vault>`, `30d`,
  `real|words`). [test] `no_cache_is_taken_where_it_is_a_word_of_its_own`

## Invariants

### Arguments
- After `--` every word is text, for every command. Read flags only through `flag_value`, `has_flag` and `options`.
  [test] the `after_a_double_dash_*` tests (`tests/entry_cli.rs`)
- `--help` anywhere before a `--` prints help and touches nothing on disk.
  [test] `help_anywhere_before_a_double_dash_prints_help_and_runs_nothing`
- A usage mistake is one line and exit code 2 (`usage_error`); a command that ran and failed is 1. Arguments are checked before
  the vault is opened and indexed. [test] `tests/entry_cli.rs`
- A mistyped vault path is an error, never a new empty vault: open with `commands::open_vault`, which also keeps a locked folder
  locked when its key file is missing, so no plain write lands in it. Only `import --write` makes a folder, one level deep.
  [test] `tests/entry_cli.rs`, `a_locked_folder_whose_key_file_is_missing_stays_locked_for_tag_and_property_changes`
- Commands that change many notes print what would change and write only with `--write`. They keep each note's version before and
  after in history and read a note again just before writing it. [review only]
- A one-shot command writes the index's startup cache only when it was missing or more than 5% of the notes had changed.
  Design: `docs/design/0.14-index-startup.md` §3.6. [review only]

### Secrets
- A passphrase, token, secret key or recovery key never comes from the command line and is never printed: a prompt without echo,
  an environment variable or a file only. [test] `tests/sync_cli.rs`, `tests/lock_cli.rs`
- AWS variables are used with a note on stderr: they are often broader than the key limited to Quire's folder that the guide
  asks for. An error or summary from the storage is not printed after a credentials change; it comes from a call made with the
  secret. [test] `s3_and_webdav_from_the_command_line` (the AWS note)
- A new recovery key goes to a new file only this user can read. Check that it can be written before a vault moves, a device is
  removed or a key changes, and write it out before any file is converted: afterwards it may be the only copy.
  [test] `s3_and_webdav_from_the_command_line` (the move)
- The CLI keeps no unlocked state. Locking a folder also forgets the suggestions and caches made from its plain notes.

### Servers and sync
- Over HTTP (`serve`, `mcp serve-http`) `allow_write` is on because each token's scopes and the vault's policy decide;
  `serve --read-only` allows none. Sign-in is always needed, even on 127.0.0.1, and Quire terminates no TLS. `serve` holds a
  decrypted copy of what it syncs. Design: `docs/design/0.10-serve.md`. [review only]
- An MCP client whose key was revoked, or a vault with AI off, is refused at the start. [test] `tests/lock_cli.rs`
- One process syncs a vault on a machine. [test] `one_process_syncs_a_vault_others_refuse_or_wait_and_take_over`
- `--only` and `--exclude` compare folder names exactly. A folder that matches nothing is taken as typed, since it may be made
  later, with a warning: a mistyped `--exclude journal` would sync `Journal/` to the server's decrypted copy. [test] `scope_check.rs`
- `sync allow-deletes` approves exactly the set it showed, and is refused if the set changed meanwhile. [review only]

### Other commands
- `ai download` and `ai install` turn on-device AI on for that model only, before anything downloads, and nothing ticked while
  it was off wakes. The model is chosen only once it is installed and verified. Voice needs the experimental switch.
  [test] `the_model_is_switched_only_after_a_verified_download`, `a_download_with_the_pack_off_turns_on_only_its_own_capability`
- `export` cleans the note's own HTML (no scripts, event handlers or `javascript:` links), so the page is safe to open.
- `pdf` writes inside the vault first, so images resolve the same way, then copies: the target may be on another disk.
- `remind` holds its lock from reading the list of shown reminders to saving it, and lets go before notifying, which can wait.
- `tasks start|stop` replaces the timer file only if it still holds the same timer, because the app may have changed it. A
  session is logged first and cleared after; one that cannot be logged is kept. [test] `timer_from_the_command_line`
- Without `--hunks`, `agent accept` leaves conflicting hunks waiting: they are never accepted wholesale. [review only]
- `agent revert --write` turns undos that conflict with later edits into one suggestion. [review only]
- Someone else's skill is shown before it is installed, and only `--yes` installs it, never over an existing `SKILL.md`. `trust: untrusted` goes into the file itself as its only `trust` field, so a copy without `SKILL.source.json` stays untrusted. [test] `someone_elses_skill_needs_yes_and_stays_untrusted_when_copied`, `marking_a_skill_untrusted_leaves_no_other_trust_field_and_the_body_as_it_was`

## bench and eval
- `bench --suite` prints the `docs/design/0.9.md` §9 measures as JSON lines for the CI `perf` job; the budgets are in
  `packaging/perf-check.py`. Builds are cold: the startup cache would make them warm. `QUIRE_BENCH_MCP_NOTES` sets the size of the
  `mcp` vault (the budgets are for 10,000); `QUIRE_BENCH_PDFS` names a folder of PDFs to add to `pdf`.
- `bench vault --profile words` is the vault the sync budgets were set on. Generators are seeded: same vault every run.
- `bench sync-013` writes the sync record as 0.13 kept it, so the next pass migrates it (`docs/design/0.14-sync-speed.md` §2).
- `eval --embedder mock` hashes words, it is no trained model. Measure a real one before trusting a threshold.
