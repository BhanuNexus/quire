# How to do common jobs here

One short section per job: where the code goes, what to register, which test must pass, the one mistake to avoid. Rules that apply to every job are in [AGENTS.md](../AGENTS.md). If a line here is wrong, fix it in the same change.

## Add a command

- Add a variant to `Command` and a row to `COMMANDS` (`crates/quire-app/src/commands.rs`). That gives it a palette entry, a menu item and a line in the shortcut list. Pick its `Owner`.
- Handle it in `Workspace::run` (`workspace/run.rs`) or in its feature's `*_state.rs` module. The handler goes in `quire-app`, never in `apps/quire-desktop`.
- Give it no default key unless `Keymap::conflicts` (`keymap.rs`) accepts it on all three platforms: AltGr (`Ctrl+Alt+<letter>` is a letter on German keyboards), Option on macOS, and reserved keys.
- Tests that must pass: `shortcuts_are_unique` and `every_command_is_registered_once_with_an_owner` (`commands.rs`), and `every_default_shortcut_passes_the_conflict_checker` (`keymap.rs`), which fails on any conflict a new default key has.
- A CLI subcommand is a different thing: a module in `apps/quire-cli/src/commands/` with a `COMMANDS` table, added to `all()` in its `mod.rs`.
- Add a changelog bullet if a person sees it.

## Add a setting

- A table in `crates/quire-app/src/settings/<table>.rs`, off or unchanged by default. Keep unknown keys when saving (P3).
- Write the file with the atomic writer (P4): `quire_base::fs::write_atomic` with `Options::STATE` (`Options::SECRET` for keys and tokens).
- List the keys in `docs/formats/settings.md`. A preference that belongs to one vault goes in `.quire/shared/vault.toml` instead (`docs/formats/vault-prefs.md`).
- Its tab goes in `SETTINGS_TABS` (`apps/quire-desktop/src/registry.rs`); `layout_check` builds every tab.
- The mistake to avoid: putting a vault preference in the device settings, or writing `settings.toml` with a raw `fs::write`.

## Add a dialog

- Implement `OverlayView` in its own `*_ui.rs` file under `apps/quire-desktop/src/`, and open it through `ui_target` in `registry.rs` (`UiTarget::Overlay`) from a command's `UiRequest::Feature`. Do not grow `dialogs/` for a new dialog.
- Add every interesting state (empty, long text, an error) to `layout_samples` (`registry.rs`). `every_kind_of_dialog_has_a_sample` (`layout_check.rs`) fails while a new `OverlayView` or `Overlay` variant has none.
- Avoid vertical separators and `available_size()` that fill the height: a dialog then grows on every repaint (`layout_check.rs` explains). `cargo test -p quire-desktop layout_check` runs the check.
- Build it from `crate::design::parts` and take every size from `crate::design::tokens` ([the design system](design/design-system.md)); `sizes_and_spaces_come_from_the_design_tokens` fails on a number. Look at it with `QUIRE_SHOTS=/tmp/shots QUIRE_SHOT=<name> cargo test -p quire-desktop photograph_every_screen`.
- No disk, index-lock or vault-sized work in `show`/`ui` (it runs every frame): compute once and cache it.
- Escape, close, quit and lock must not drop unsaved text.
- Code behind the Lite edition (typeset, math, Mermaid, PDF, voice) must compile with `--no-default-features`: run the Lite clippy line of the gate.

## Add an MCP tool

- Add a file `crates/quire-mcp/src/tools/read/<name>.rs` (or `write/<name>.rs`): a `pub(super) fn register() -> Box<dyn Tool>` holding the `ToolSpec` (name, schemas, access) and the handler next to it.
- Add it to `tools_before_canvas()` in `tools/read/mod.rs` or `tools()` in `tools/write/mod.rs` (`ToolRegistry::standard()` in `tools/mod.rs` calls them in a fixed order), and add its name to the order test `every_0_9_tool_is_there_in_the_designs_order` in the same file. The test also requires a description of more than 80 characters that contains the word `Example`, and an output schema.
- Bound every list. Take `limit` with its default and maximum stated in the schema; if the result can exceed `DEFAULT_MAX_TOKENS`, also take `max_tokens` and a cursor (`bounds.rs`).
- Filter every returned path or title with `common::visible` (hidden folders, deny zones, locked folders). A count or title from a denied note is a leak. `crates/quire-mcp/tests/visibility.rs` calls every read tool of the registry against a vault with hidden notes; a ranked list must rank only visible notes (`retrieve_where`, `*_where` in `quire-index`), not filter after taking the top k.
- Set the access class: `Annotations::READ`, `WRITE` or `CREATE`; write tools are not listed to read-only clients.
- Update the lists agents read: `skills/quire/SKILL.md`, `docs/agents.md`, `instructions.rs`.

## Change a file format

- Change it freely: no migration, no reader for the old shape, no alias for an old name. Raise the format number so that a build with the other shape refuses the file with a clear error, or sets it aside; keep unknown fields and never rewrite a file of a newer format (P3).
- Update the note in `docs/formats/`. If there is none (for example `.quire/sync/state.d/`), write one.
- Say in an "Upgrading" line of the changelog what a person has to set up again. Notes themselves always stay readable.
- Formats do not depend on the edition (P5): the Lite build must read and write the same bytes.

## Change sync

- Never drop text. Edits beat deletes. A failed listing or read is an error, never a set of deletes (tests: `a_listing_that_lost_a_folder_is_retried_then_refused` in `crates/quire-vault/src/storage.rs` and the held-deletes tests).
- The wire format is `docs/formats/sync-protocol.md`; the engine is `crates/quire-sync/src/engine.rs` (read `crates/quire-sync/AGENTS.md` first); the app side is `crates/quire-app/src/vault_sync/`.
- There is one format and no fallback. A change raises the matching number (`PROTOCOL`, `VAULT_FORMAT`, `DATABASE_FORMAT`, `REVISION_VERSION` or the config format), so the other side refuses it and says what to update.
- State files are written with the atomic writer, not `fs::write`.
- The randomised folder tests (`crates/quire-sync/tests/folder_sync.rs`) are the guard: 150 seeds by default, `SYNC_SEEDS=<n>` to change. They must pass on Linux, macOS and Windows; do not weaken them to go faster, and do not loop them on a small machine.
- File names Windows cannot store are handled in `quire_sync::names`.
- Attach before and after numbers for a performance change, and add a changelog bullet only if a person sees it.
