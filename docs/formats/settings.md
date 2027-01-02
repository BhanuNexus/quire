# Settings: `<config>/settings.toml` and `device.toml`

Device-local, never in the vault. `<config>` is the platform's config folder
for Quire (`directories::ProjectDirs("dev", "Quire", "Quire")`).

Everything in `settings.toml` applies to every vault opened on this device;
there are no per-vault overrides of these keys. What belongs to one vault
(periodic notes, tag colours, git, lint, staleness, citations, links, sort
order, icons) is in the vault's own [`.quire/shared/vault.toml`](vault-prefs.md),
which travels with the vault and syncs. `quire-cli prefs-copy` copies those
sections from one vault to another.

## settings.toml

The general keys (theme, editor, provider, spell checking) are at the top
level. Each area is a table in its own source file
(`crates/quire-app/src/settings/<table>.rs`), owned by its workstream; every
key defaults to off or unchanged. A new setting goes in a table.

| Table | Owner | Keys |
|---|---|---|
| `[onboarding]` | WS-D | `ai_done`, `ai_choice` (`""` not asked yet, `"off"`, `"cloud"`, `"device"` or `"both"`) |
| `[ai_local]` | WS-D | `pack` (on-device AI is on; while it is off, `llm`, `ocr` and `embeddings` are ignored, `docs/design/0.14-local-ai.md` §3.8), `experimental` (voice transcription on this computer and the older models; it also lets the other keys work without `pack`), `engine`, `embeddings`, `llm`, `ocr`, `embed_model`, `llm_model` (empty: no model chosen), `threads`, `gpu` (`"auto"`, `"on"` or `"off"`), `idle_unload_s`, `mirror_url`, `fast_prompts` |
| `[agent_panel]` | WS-D | `enabled`, `backend` (`"provider"` or `"acp"`), `model` (`""`, `"provider"` or `"device"`), `max_steps`, `acp_command`, `acp_args`, `acp_risk_ack` |
| `[trust]` | WS-C | `contradictions`, `claims_daily_cap`, `ask_before_tell`, `staleness`, `verify_citations`, `read_log_notice_seen` (the message about the list of notes agents read was answered) |
| `[mcp_http]` | WS-B | `enabled`, `bind`, `port`, `public_url` |
| `[editing]` | WS-F | `vim`, `vim_ctrl_scroll` (default on: with Vim keys, Ctrl+B, F, D and U scroll in Normal and Visual mode instead of running Quire's commands; not on macOS, where those are ⌘ keys), `tab_mode` (`"reuse"` or `"new"`), `display_titles`, `homepage` (a note's name or path), `two_pane`, `new_note_folder` (`"current"` or `"root"`), `date_format` (a strftime format such as `"%d.%m.%Y"` for how dates look in properties and views; empty: as stored; files always keep ISO dates) |
| `[tasks]` | WS-E | `reminders`, `new_occurrence` (`"above"` or `"below"` the completed task), `format` (`"emoji"` or `"dataview"`) |
| `[appearance]` | WS-F | `theme_file` (a bundled theme's name or a file in `<config>/themes/`, [themes.md](themes.md)), `accent` (`#RRGGBB`) |
| `[jobs]` | F0 | `pause_on_typing_ms`, `max_threads` |
| `[security]` | 0.11 security | `lock_after_idle_minutes` (default 15; 0 never): unlocked locked folders lock after this long without input |
| `[voice]` | 0.10 voice | `transcribe` (`""` off, `"device"` or `"provider"`), `device_model`, `provider_model`, `language` (empty: detected) |
| `[commands]` | 0.11 editor | `keys` (command id to shortcuts such as `"Ctrl+Shift+B"`, Ctrl is ⌘ on macOS; an empty list removes the defaults), `pinned`, `macros` (`name`, `steps`; named `macro:<name>` elsewhere). Ids a version doesn't know are kept |
| `[toolbar]` | 0.11 editor | `show`, `floating`, `[[toolbar.items]]` (the toolbar above the editor) and `[[toolbar.floating_items]]` (the toolbar next to a selection): each `command` (a command id, `macro:<name>`, `\|` for a separator, `menu:headings`), `icon`, `label`. A missing list is the default buttons; an empty one (`floating_items = []`) none. Design: [0.11-editor.md](../design/0.11-editor.md#12-the-toolbar-toolbar_uirs) |

* Keys and tables a version doesn't know are kept (`other` at the top level
  and in every table).
* A file that can't be read is copied to `settings.toml.unreadable`, the person
  is told, and Quire starts with the default settings.

## device.toml

```toml
format = 1
id = "d_7K2M9Q4W8XHZ"
name = "Asha's laptop"
```

Created on first use (`quire_app::device`). The id is random and never
reused; it appears in provenance and the ledger. A file that can't be read
is kept as `device.toml.unreadable` and replaced; one from a newer Quire is
used as it is and not rewritten. Tests never write it.
