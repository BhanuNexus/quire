<p align="center"><img src="packaging/icons/quire-256.png" width="96" alt=""></p>

<h1 align="center">Quire</h1>

<p align="center">
<b>See what your AI agent did to your notes, and take it back.</b><br>
A fast, local-first Markdown app in Rust, with a command line that works beside any editor.
</p>

<p align="center">
<a href="https://github.com/BhanuNexus/quire/actions/workflows/ci.yml"><img src="https://github.com/BhanuNexus/quire/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
<a href="https://github.com/BhanuNexus/quire/releases"><img src="https://img.shields.io/github/v/release/BhanuNexus/quire?include_prereleases&sort=semver" alt="Release"></a>
<a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0-blue" alt="AGPL-3.0"></a>
<a href="https://github.com/BhanuNexus/quire/discussions"><img src="https://img.shields.io/github/discussions/BhanuNexus/quire" alt="Discussions"></a>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/editor-dark.png">
  <img src="docs/screenshots/editor-light.png" alt="Quire editing a note, with the file list on the left and backlinks, related notes and the outline on the right">
</picture>

An agent rewrites a plan, drops a sentence you wrote, and copies a wrong claim into other notes. Git shows you the changed lines. Quire also shows which of the removed sentences may be yours and what the agent had read, and undoes the session while keeping what you typed since.

![Guard reports what Claude Code changed in two notes, says where a sentence came from, and undoes the session while a line typed later stays](docs/screenshots/guard.gif)

*The recording replays a scripted Claude Code session. What `quire-cli` prints is real ([how it was made](docs/guard-tested.md)).*

```sh
quire-cli guard on ~/notes        # then start Claude Code in that folder
quire-cli guard report            # what it changed, and what it removed that may be yours
quire-cli guard why Plan.md:3     # who wrote this line, when and from what
quire-cli guard undo --write      # take it back; without --write you see what it would do
```

**Guard** works with Claude Code and any editor. It sees only what happens while it is on, and it never blocks the agent ([what it can tell](docs/agents.md#agents-that-edit-the-files-themselves), [how it is tested](docs/guard-tested.md)). Found a sentence that is false? **Mark it**, and Quire lists what rests on it and suggests the correction where the same sentence stands.

The app is a full Markdown editor: plain `.md` files in a folder, styled as you type, linked like Obsidian, with search and answers from your own notes, and no Electron.

**Open source, all of it.** The app, the CLI, the importers and the sync server are licensed under the [GNU AGPL v3 or later](LICENSE). Your notes are plain files you own. An optional, paid **managed sync** service will fund development later. You can always sync your folder with iCloud, Dropbox, Syncthing or Git instead, or run the sync server yourself.

[Install](#install) · [Features](#what-it-does) · [What Quire stores and sends](docs/what-quire-changes.md) · [Roadmap](ROADMAP.md) · [Architecture](ARCHITECTURE.md) · [Contributing](CONTRIBUTING.md) · [Discussions](https://github.com/BhanuNexus/quire/discussions)

## Install

Download from [Releases](https://github.com/BhanuNexus/quire/releases). Each release comes in two editions:

| | **Quire** | **Quire Lite** |
|---|---|---|
| Editor, links, search, sync, graph, callouts, spelling, capture… | ✓ | ✓ |
| Math and Mermaid diagrams drawn in place | ✓ | shown as their source |
| Export as PDF | ✓ | — |
| On-device AI engine (7 MB) | downloaded when you turn on-device AI on (included in the Flatpak) | downloaded when you turn on-device AI on |
| Voice notes (record from the microphone) | ✓ | — |
| App size (Linux x86-64) | ~71 MiB | ~46 MiB |
| File names | `Quire-<version>-…` | `Quire-Lite-<version>-…` |

They're the same app working on the same files and settings. Installing one replaces the other, so you can switch either way at any time and your notes, settings and sync carry over. Settings → About says which one you have. Not sure which to take? Take **Quire**.

Sizes are measured on the released Linux x86-64 binary and rounded up. A release fails when a binary is over its budget, which lives in one place: [`packaging/check-size.sh`](packaging/check-size.sh) (80 MiB full, 51 MiB Lite).


- **Windows 10/11:** `Quire-<version>-windows-x64-setup.exe` (no admin needed), or the portable zip.
- **macOS 11+:** `Quire-<version>-macos-apple-silicon.dmg` for a Mac with an Apple chip (M1 or later), or `Quire-<version>-macos-intel.dmg` for an Intel one. The Apple menu → About This Mac says which you have.
- **Linux (x86_64 and ARM64):** pick one. On an ARM64 machine (Raspberry Pi 5, Apple Silicon running Linux, Ampere and Graviton servers) take the `arm64` and `aarch64` files:
  - `Quire-<version>-linux-amd64.deb` / `-linux-arm64.deb` for Debian and Ubuntu: `sudo apt install ./Quire-<version>-linux-amd64.deb`
  - `Quire-<version>-linux-x86_64.AppImage` / `-linux-aarch64.AppImage`: make it executable and run it (needs FUSE 2, or set `APPIMAGE_EXTRACT_AND_RUN=1`)
  - `Quire-<version>-linux-x86_64.tar.xz` / `-linux-aarch64.tar.xz`: extract it and run `./install.sh` (no root needed)
  - `Quire-<version>-linux-x86_64.flatpak` / `-linux-aarch64.flatpak`: `flatpak install --user Quire-<version>-linux-x86_64.flatpak` (the full edition; see [Flatpak](#flatpak))
- **Quire Lite:** the same files (not the Flatpak) with `Quire-Lite-` in front (on Debian and Ubuntu the package is `quire-lite`, which replaces `quire` and the other way round).
- **Sync server (optional, Linux x86_64 only):** `quire-sync-server-<version>-linux-x86_64.tar.gz`, to [run your own Quire Sync](docs/self-hosting.md).

Until code signing is set up (planned for 1.0), your system will warn you the first time:

- **Windows:** SmartScreen says it protected your PC. Click *More info → Run anyway*.
- **macOS 15 and later:** macOS says it can't verify Quire. Click *Done*, open *System Settings → Privacy & Security*, scroll down and click *Open Anyway* next to Quire, then confirm. On macOS 14 and earlier, right-click the app and choose *Open* instead.

Every release file is built by GitHub Actions from a tagged commit, listed in `SHA256SUMS` and covered by a build-provenance attestation. You can verify a download:

```bash
sha256sum -c SHA256SUMS --ignore-missing
gh attestation verify Quire-<version>-linux-x86_64.tar.xz --repo BhanuNexus/quire
```

[RELEASING.md](RELEASING.md) explains how releases are built, attested and signed.

### Flatpak

The Flatpak is built from source for each release, for x86_64 and ARM64, and is the full edition. It isn't on Flathub yet; install the file from the release. Updates come from the next release's file, not from Flatpak.

- Run it with `flatpak run io.github.bhanunexus.Quire`, or from the app menu. It needs the freedesktop runtime 26.08, which Flatpak fetches from Flathub when you install the bundle.
- It can see your home folder, because your notes are in folders you choose and Quire watches them for changes made by sync tools. To use a folder elsewhere: `flatpak override --user --filesystem=/path/to/folder io.github.bhanunexus.Quire`.
- Its settings are inside the sandbox (`~/.var/app/io.github.bhanunexus.Quire/`), not shared with a Quire installed another way. Notes in your folders are the same files.
- `quire-cli` is in it too: `flatpak run --command=quire-cli io.github.bhanunexus.Quire search ~/Notes word`. For an AI app's MCP setup, the command is `flatpak` and the arguments are `run --command=quire-cli io.github.bhanunexus.Quire mcp /path/to/vault`.
- Building it yourself, and what a Flathub submission needs: [packaging/flatpak/README.md](packaging/flatpak/README.md).

### Opening `.md` files from your file manager

Quire opens a Markdown file outside any vault on its own (`quire notes.md`; a file inside a vault opens in it). The Linux packages, the Flatpak and the Windows installer list Quire under *Open with* for `.md` files. None of them makes Quire the default for `.md`: you choose that in your system (right-click → *Open With* → *Always use this app*, or Settings → Default apps on Windows).

- **Linux:** the desktop entry has `MimeType=text/markdown;text/x-markdown;` and `Exec=quire %f`. If you installed with `install.sh`, it is installed for you.
- **Windows:** the installer has a component, *Offer Quire for .md files* (on by default). The portable zip does nothing; use *Open with → Choose another app*.
- **macOS:** Quire isn't offered in Finder's *Open With* yet: the app can't receive Finder's open-file event without unsafe code (see [docs/design/0.13-pack.md](docs/design/0.13-pack.md#3-md-file-associations)). Use `open -a Quire --args notes.md`, `quire notes.md` from a terminal, or drop the file on Quire's window.
- Each file you open starts its own Quire window: there is no single running copy to hand it to yet. Only `.md` files are offered; Quire doesn't open `.markdown` files.

## Build and run

Builds with Rust 1.101.0, pinned in `rust-toolchain.toml` (rustup installs it automatically).

```bash
cargo run --release -p quire-desktop -- ./sample-vault      # desktop app
cargo run --release -p quire-cli -- index ./sample-vault    # headless tools
cargo test --workspace
```

Linux needs the usual X11/Wayland and OpenGL runtime libraries (`libxkbcommon`, `libGL`/Mesa).

Quire is **offline by default**. To use a model, open Settings (Ctrl+,) → *AI & search* and pick Ollama / LM Studio / any OpenAI-compatible server, or Anthropic. Keys go to the OS keychain (a 0600 file when no keychain exists), never the settings file.

Settings live in `~/.config/quire/settings.toml` (Linux), `~/Library/Application Support/dev.Quire.Quire/` (macOS) or `%APPDATA%\Quire\Quire\config\` (Windows).


**Quire Lite.** Math, Mermaid diagrams and PDF export use Typst, which is about 28 MB of the app. To build without them (they show as their Markdown source instead; everything else is the same), add `--no-default-features`:

```sh
cargo build --release -p quire-desktop --no-default-features   # ~45 MiB; the full edition is ~74 MiB
```

## What it does

<table>
<tr>
<td><img src="docs/screenshots/board-dark.png" alt="A project board: notes as cards in planned, active and done columns"></td>
<td><img src="docs/screenshots/ask-dark.png" alt="Ask your notes: an answer quoted from the vault with numbered sources"></td>
<td><img src="docs/screenshots/preview-light.png" alt="The editor beside the rendered preview"></td>
</tr>
<tr>
<td align="center">Boards and views from note properties</td>
<td align="center">Ask your notes, with sources</td>
<td align="center">Live styling and preview</td>
</tr>
</table>

| Area | Features |
|---|---|
| AI agents, under review | Agents' edits to your notes arrive as suggestions shown in the note (struck-through lines, their version underneath) to accept, reject or edit change by change. The Inbox (Alt+I) collects them; Agent activity shows every run with "Revert run". Per-folder permissions, `AGENTS.md` approval, vault checks |
| Guard for Claude Code | `quire-cli guard` records what Claude Code does to a folder of Markdown files, reports it, says who wrote a line, and undoes a session while your own edits stay ([guide](docs/agents.md#agents-that-edit-the-files-themselves)) |
| Locked folders | Lock a folder (say `Journal/`) and its notes and files are stored encrypted on disk with your passphrase (XChaCha20-Poly1305, Argon2id); the rest of the vault stays plain Markdown. Unlocked notes are decrypted in memory only, and while unlocked they are in your tasks, agenda, views, graph, backlinks and reminders, with their pictures shown; folders lock on demand, after idle time and on quit. A recovery key is shown once. Agents and the web app never see a locked folder; sync carries the encrypted files ([how it works](docs/design/0.11-secure.md)) |
| False sentences | Choose "This sentence is false…" and say what is true instead. Quire lists every sentence written from it, flags them in your notes, tells your agents, and suggests the correction for you to review ([how it works](docs/design/0.15-take-it-back.md)) |
| Sentences to check | A shield marks each sentence that rests on a captured page or an import nobody has checked. Press it to see who wrote the sentence, when and from which note, and say "I checked this", with undo. "What agents have read" lists the notes each agent read in the last 30 days ([how it works](docs/design/0.15-origins.md)) |
| Agent connections | Settings → Agents → Connections: every agent that used the vault, when, its reads, writes and waiting suggestions, its permissions per zone and an activity log. Revoke one in a click, limit one to chosen tags or folders, or turn AI off for the vault |
| Agent panel | Ctrl+Shift+J: ask about your notes or ask for changes, with `@note` and `#tag` context. Runs on the AI provider you set up (see AI providers); connect Claude Code or Codex (ACP) instead. "Ingest into wiki" turns a source into cited `wiki/` pages |
| On-device AI (off until you turn it on) | Settings → AI → "Turn on on-device AI…": reads text in images and scanned PDFs (OCR) on this computer, so search finds it. It downloads 12 MB once, after you confirm, and runs offline in a separate process. Writing, the agent and Ask use the AI provider you set up, which can be a server on your own computer such as Ollama or LM Studio. Built-in meaning search needs no model |
| Voice notes | Full edition: record from the microphone (only between Record and Stop) into the note or today's note; the recording is saved in the vault as WAV. Optional transcript through your provider (the recording is sent to it) or on this computer (experimental) |
| Answers you can check | Ask says "Not found" when your notes don't answer; cites exact sentences; Save as note keeps quotes as footnotes and flags them when the cited text changes. Staleness digest, contradictions (Preview), thinking timeline (Preview) |
| Planning | Tasks with dates, repeats and reminders (Obsidian Tasks emoji and Dataview fields), also while Quire is closed (a per-user job runs `quire-cli remind`), Agenda (Alt+A), Calendar, weekly/monthly/yearly notes, flashcards (FSRS, Ctrl+Alt+R), templates with questions |
| Task notes & time | A note per task (TaskNotes' property names read and kept) with status, priority, contexts, projects and estimates; New task… (Ctrl+Shift+K). A timer on any task (Ctrl+Shift+M, the agenda, the status bar, `quire-cli tasks start`), pomodoros with notifications, time entries in the note's front matter, and a "time this week" report. The agenda shows task-note cards, a board by status and a calendar |
| Canvas & drawing | `.canvas` files (JSON Canvas) with cards (rendered like the preview), connections and groups (Ctrl+Alt+C); pen, highlighter and shapes on a canvas or as a sketch in a note, saved as SVG. Links in cards open notes and web pages. Excalidraw drawings (`.excalidraw`, `.excalidraw.md`): edit them (shapes, arrows that stay attached, freehand, text, pictures, styles, links to notes), and they show as pictures in notes, the preview, canvases, HTML and PDF export |
| PDFs & citations | PDF viewer with highlights kept in a Markdown note (full edition; Lite shows the text). PDF pages are searchable ("paper.pdf p. 3"). `[@key]` citations from a BibTeX library, rendered in preview, HTML, websites and PDF export |
| Vim & themes | Vim keys (Normal, Insert, Visual and Visual-block, text objects, registers, macros, marks, `:s`, Ctrl+B/F/D/U to scroll), bundled and custom themes, a Git tab |
| Math & diagrams | `$x^2$`, `$$ … $$` and ```` ```mermaid ```` render in place (Typst + a pure-Rust Mermaid renderer, no browser), in the preview, canvas cards and PDFs. Diagrams pan (drag) and zoom (Ctrl+wheel), and open full screen |
| Callouts & paragraph links | Obsidian callouts (`> [!tip] Title`) as coloured boxes everywhere; `[[Note#^id]]` links to a paragraph; Ctrl+Alt+L copies one |
| Spelling | Red underlines, suggestions on right-click, a personal dictionary; English built in, other Hunspell dictionaries picked up from your system |
| Quick capture | Ctrl+Alt+Space (⌘⇧Space) from any app adds a timestamped line to today's note; `quire-cli capture` too |
| Web clipper | A browser extension saves the page you are reading, or your selection, as a note with its images and address ([set it up](extension/README.md)) |
| Links from other apps | `quire://note/Plan.md` opens that note ([forms](docs/design/0.15-clipper.md)); "Copy link for other apps" makes one |
| PDF export | Ctrl+Alt+E or `quire-cli pdf`: a typeset PDF with callouts, code, tables, images, math and diagrams |
| Copy as HTML | "Copy as HTML" (command palette, or right-click a note or tab) puts the note, or the selected part, on the clipboard as formatted HTML with the Markdown as plain text, so a paste into mail or a document keeps headings, callouts, tables, drawings, and (full edition) math and diagrams as pictures. Images point at the files on this computer (`file://`); links to other notes become their text. `quire-cli html <vault> <note>` prints the same HTML |
| Graph view | Your notes and links as a map, around the open note or the whole vault (Ctrl+G) |
| Split & fold | Two notes side by side (Ctrl+Alt+\\, or right-click → Open to the side), and fold any section under its heading |
| Editor | Fast virtualized editor: draws only visible lines, stays smooth on 10 MB / 100k-line files. Multiple cursors (Ctrl+D, Ctrl+Shift+L, Ctrl+Alt+↑/↓ (Alt+Shift+↑/↓ on Linux), Alt+click), word/line selection by double/triple click, IME input. Classic egui editor kept as a fallback |
| Writing | Live Markdown styling (heading sizes, bold, code, quotes, dimmed syntax), focus mode, preview pane, autosave with no save dialogs, scratchpad. A `goal: 1500` property shows your progress in the status bar (`640 / 1,500 words · 43%`) |
| Find & replace | In-note bar (Ctrl+F / Ctrl+H, ⌘F / ⌘R on macOS) with match case, whole word, regex and `$1` captures; vault-wide replace (Ctrl+Shift+R) with a per-note preview you can untick |
| Images & files | Paste a screenshot (Ctrl+V) or drop files: they're saved to `attachments/` and embedded; images show inline under the line and in the preview. Pasting a URL over selected text makes a link |
| Formatting toolbar | Off by default (View: Formatting toolbar): bold, italic, strikethrough, highlight, code, links, headings, lists, task, quote, callout, table, math, footnote, rule, attachments, on every cursor, one undo step each, and bolding bold text unbolds it. Add any command or macro as a button with your own icon; a small toolbar next to selected text if you like, with its own buttons; F10 for the keyboard |
| Your commands | Settings → Commands: change any shortcut (conflicts checked for Windows, macOS and Linux, AltGr included), pin commands to the top of the palette, and macros: a list of commands under one name, with a shortcut or a toolbar button |
| Smart editing | Type `/` for a menu of headings, lists, checklists, code, tables, views, dates and your templates; `#` suggests tags you already use. List/task/quote continuation on Enter, Tab/Shift-Tab list indent, toggle checklist, wrap selection, heading levels, table auto-format |
| Inline intelligence | `12 * 4 =` + Enter → result (variables, `ans`, `%`, functions), `@tomorrow` / `@next friday` / `@in 3 days` → `[[2026-11-02]]` |
| Linking | Type `[[` for a list of notes to link (or a new one). `[[wikilinks]]`, `[[note#heading|alias]]`, embeds, click/Alt+Enter to follow, unresolved links create notes, F2 rename rewrites every link |
| Typed links & hierarchy | Dataview and Breadcrumbs syntax as written: `parent:: [[X]]`, `[supports:: [[Y]]]`, `up: "[[X]]"`. A breadcrumbs trail above the note, Insights grouped by type (Parents, Children, Supports, Contradicts…), a Hierarchy tree, graph edges coloured and filtered by type, views and Bases by type, "Add typed link…", Go to parent / sibling. Settings → Links; the trail and "Links by type" in the web app and in published sites; Breadcrumbs' tag, folder, list and Dendron notes. Agents get `links`, `hierarchy` and `add_link` ([format](docs/formats/links.md)) |
| Knowledge | Backlinks with context, unlinked mentions, suggested links, related notes (TF-IDF), suggested tags, key sentences, nested `#tags`, tasks across the vault |
| Finding | Ctrl+P fuzzy quick open, Ctrl+K command palette, search that combines exact words (BM25, `"phrases"`, `#tag`, `-exclude`) with meaning (≈ results); accents optional ("cafe" finds "Café"). Large vaults open fast: the app, `quire-cli`, the MCP server and `quire-cli serve` start from a cache and read only the notes changed since ([command line](#command-line)) |
| Ask your notes | Ctrl+Shift+A: answers from your own notes with `[[Note#Heading]]` citations to the exact sentences. Offline it quotes the best sentences; with a provider it writes an answer from the same sources, shown as it is written, with Stop |
| Notes & folders | New notes take their name from the first line (until you rename them yourself). Right-click a note in the sidebar or a tab to rename, move to a folder, see version history, copy a `[[link]]`, show in folder or trash it. Double-click a tab to rename. Right-click a folder for "New note here" |
| Projects | **+ → Project…** above the file list (Ctrl+Alt+N) creates `Projects/<name>.md` with status, due date and owner, and adds a project board (kanban + due-date table) the first time. Add `Templates/Project.md` to change what new projects contain |
| Publish | **Publish as a website** (command palette, or `quire-cli publish`): notes marked `publish: true` (or all of them) become a static site with links, backlinks, tags and search, ready for GitHub Pages, Netlify or any web server. Free, no account. Links to unpublished notes become plain text; pages get the breadcrumbs trail and typed links when the vault uses hierarchy fields |
| Single files & dates | `quire notes.md` (or drop a `.md` file on the welcome screen) opens a file outside any vault without making its folder one; Settings → Editing → Date format shows dates your way (files keep ISO); a template with `applies_to: ["*"]` is the default for new notes; nested tags fold in the Tags tab |
| Files | Daily notes, templates (`{{title}} {{date}} {{cursor}}`), atomic writes, soft delete to `.trash/`, outside-change detection, HTML export |
| Properties & views | Edit front matter in the Insights panel (types inferred: date, number, yes/no, list, text). ` ```quire-view ` blocks render live tables, lists, kanban boards and month calendars, and stay plain Markdown elsewhere. Boards keep the order you drag cards into (in the view, not your notes), with swimlanes, coloured columns, cards you edit in place and + per column. Obsidian `.base` files open with their formulas, summaries, `groupBy`, kanban boards and map views (pins on a built-in offline world outline) |
| Version history | Every save keeps a compressed snapshot in `.quire/history/` (thinned to hourly/daily/weekly, max 200 per note). Ctrl+Alt+H shows versions with a diff; restore is undoable. Board moves, vault-wide replace and AI edits are versioned too |
| Import | File → Import… in five steps: Logseq, Notion (.zip or folder, incl. database CSVs), Bear, Evernote (.enex), Roam (JSON), Google Keep (Takeout), Joplin (.jex), Day One (JSON), HTML folders (Apple Notes, OneNote exports) and any Markdown folder. Attachments, dates, tags and links kept; dry-run preview; never overwrites; one click to undo the whole import. Safe on hostile archives ([guide](docs/import.md)) |
| Tidy notes | A Markdown linter and formatter (Settings → Linter): headings, lists, blank lines, spacing, front matter, line endings. Per note (one undo step), on save (off by default) or over a folder with a diff preview and one batch undo. Never touches code, math or HTML ([settings](docs/formats/lint-format.md)) |
| Home | An optional start page: recent and pinned notes, today's tasks, a view or Base, the Inbox, quick capture, a random note, writing counts. Opens at start if you choose ([settings](docs/formats/home.md)) |
| AI providers | Offline by default. Optional OpenAI-compatible (Ollama, LM Studio, OpenAI) or Anthropic, streaming and with tools, with *Test connection*. Optional neural embeddings from the same kind of endpoint, cached per passage, falling back to the built-in index |
| MCP server | `quire-cli mcp <vault>` (stdio) or over HTTP with OAuth: AI apps search by section, read line ranges, and edit precisely. Read-only unless started with `--allow-write`, which writes per the vault's agent policy (suggestions outside `wiki/`). See [docs/agents.md](docs/agents.md) |
| History | Undo tree: undo, type something else, and the old branch is still reachable |
| Your server, for agents and a browser (Beta) | `quire-cli serve`: a web app (read, search, light editing with conflict checks, voice notes and drawings shown in place) and MCP for agents on one port of a machine you own, behind a sign-in. It keeps the vault in sync with `--sync` (or `quire-cli sync`, also selective with `--only`). That machine holds a decrypted copy of the notes it serves ([setup](docs/serve.md)) |
| Quire Sync (beta) | Optional end-to-end encrypted sync, free through a folder you already sync (Dropbox, iCloud Drive, Google Drive, OneDrive, Syncthing), straight to S3-compatible storage (AWS S3, Cloudflare R2, Backblaze B2, Wasabi, MinIO) or a WebDAV folder (Nextcloud, Fastmail, Synology, rclone) ([setup and costs](docs/sync-backends.md)), or through a server you run yourself ([guide](docs/self-hosting.md)). Only ciphertext leaves your device; concurrent edits merge line by line and never overwrite each other. Remove a lost device (it can't read what's written afterwards), and old history is compacted ([how](docs/design/0.13-sync.md)). A managed service is planned |
| Sync safety | Works with any folder sync (iCloud, Dropbox, Syncthing, Nextcloud, Git). A note changed elsewhere while you edit is merged line by line; overlapping edits pause autosave and let you keep yours, take theirs or keep both. Conflict copies made by sync tools are found and merged back |
| Updates | Optional daily check for a new release (Settings → About). Sends nothing about you; nothing installs itself |

### Coming from Obsidian plugins

Quire reads what these plugins write, in place, so a vault works in both.

| Plugin | In Quire |
|---|---|
| Breadcrumbs | Typed links in properties and inline fields (`up`, `down`, `same`, `next`, `prev` and your own names), implied reverse links, the trail, a hierarchy tree, previous/next. Tag, folder, list and Dendron notes are read (0.13). Not read: Johnny.Decimal, date and regex notes and transitive rules beyond reversal ([mapping](docs/formats/links.md#mapping-from-dataview-and-breadcrumbs)) |
| Dataview | Inline fields (`key:: value`, `[key:: value]`) and properties; `dataview` query blocks are translated to `quire-view` blocks, saying what can't be (no DataviewJS) |
| Tasks | Emoji and Dataview task fields, recurrence, reminders, the agenda |
| TaskNotes | Task notes with TaskNotes' property names, read and kept |
| Bases (core) | `.base` files with formulas, summaries, `groupBy`, kanban and map views |
| Linter | Tidy notes: per note, on save or over a folder with a diff, every rule a switch in `[lint.format]`; heading levels, list markers, spacing, front matter order and tags, line endings, date modified. Not read: Linter's custom regex replacements and YAML-title rules ([settings](docs/formats/lint-format.md)) |
| Importer | Import…: Obsidian-style vaults are just folders; Notion, Evernote, Roam, Keep, Joplin, Day One, Bear, Logseq and HTML exports with an undoable dry run ([guide](docs/import.md)) |
| Excalidraw | `.excalidraw.md` drawing notes (compressed or not) and `.excalidraw` files, edited in place and kept in their form; `[[links]]` in texts and element links are links of the note. Drawn in a clean style (not hand-drawn), with Quire's fonts. Not edited: frames, libraries, scripts, LaTeX, embedded web pages, multi-point and elbow arrows (all kept) ([format](docs/formats/excalidraw.md)) |
| Homepage, Hearth, Apex Dashboard | Home: an optional start page from `[home]`: recent, pinned, today, a view or `.base`, Inbox, capture, daily note, writing stats. Not read: widgets, custom CSS and plugin-specific layouts ([settings](docs/formats/home.md)) |

## Keyboard

On macOS, Ctrl is ⌘ and Alt is ⌥. This is the common set, except where the system keeps a key (below). The complete list, with any shortcuts you changed, is in the app (Ctrl+/); it is generated from the command registry (`crates/quire-app/src/commands.rs`), so it cannot drift. Ctrl+O also opens Quick open, and Ctrl+Shift+P the command palette.

| Keys | Action | Keys | Action |
|---|---|---|---|
| Ctrl+P | Quick open | Ctrl+K | Command palette |
| Ctrl+N | New note | Alt+D | Today's note |
| Ctrl+Shift+F | Search | F2 | Rename (updates links) |
| Ctrl+E | Preview | F11 | Focus mode |
| Ctrl+B / I | Bold / italic | Ctrl+L | Toggle checklist |
| Ctrl+1–3 / 0 | Heading / paragraph | Ctrl+Shift+T | Format table |
| Ctrl+\\ | Insert `[[link]]` | Alt+Enter | Follow link |
| Ctrl+Enter | Evaluate math on line | Ctrl+Shift+E | Export HTML |
| Ctrl+F / Ctrl+H (⌘R) | Find / replace | Ctrl+Shift+R | Replace in all notes |
| Ctrl+D | Add next occurrence | Ctrl+Shift+L | Select all occurrences |
| Ctrl+Alt+↑/↓ (Linux: Alt+Shift+↑/↓) | Add cursor above/below | Ctrl+Shift+A | Ask your notes |
| Ctrl+Alt+H | Version history | Ctrl+, | Settings |
| Ctrl+Alt+N | New project | Alt+S | Scratchpad |
| Ctrl+Alt+\\ | Split editor | Ctrl+Shift+[ | Fold/unfold section |
| Ctrl+G | Graph view | Ctrl+Alt+[ / ] | Fold / unfold all |
| Ctrl+Alt+E | Export as PDF | Ctrl+Alt+L | Copy link to paragraph |
| Ctrl+Alt+Space (⌘⇧Space) | Quick capture, from any app | Ctrl+Shift+J | Agent panel |
| Alt+I | Inbox | Alt+] / Alt+[ | Next / previous suggested change |
| Ctrl+Alt+Y | Accept suggested change | Ctrl+Alt+Backspace | Reject suggested change |
| Ctrl+Alt+Shift+Y | Accept all in this note | Alt+A | Agenda |
| Ctrl+Alt+R | Review flashcards | Ctrl+Alt+C | New canvas |
| Ctrl+Shift+B | Lock locked folders now | Alt+T | Open tasks |
| Ctrl+Shift+I | Insights panel | Ctrl+Shift+\\ | Show/hide the sidebar |
| Ctrl+= / Ctrl+- | Zoom in / out (text size) | F3 / Shift+F3 | Find next / previous |
| Ctrl+Shift+S | Summarize note | Ctrl+Shift+D | Insert today's date |
| Ctrl+Shift+K | New task | Ctrl+Shift+M | Start / stop the timer on this task |
| F10 | Formatting toolbar (← → Enter, Esc back) | Ctrl+/ | All shortcuts (change them in Settings → Commands) |

On macOS the system keeps a few of these, so there Next / previous tab are ⌘⌥→ / ⌘⌥←, Inline code is ⌘⇧C and Find / replace is ⌘R; on Linux Add cursor above / below is Alt+Shift+↑/↓.

## Views

![A kanban board view built from project notes](docs/screenshots/board-light.png)

````markdown
```quire-view
from: "#project"            # tag, folder ("Projects/"), "./Sub/" (relative to this note) or all
where: status != done and due < 2026-12-01   # = != > < >= <= contains exists missing; "today" works
sort: due asc
layout: kanban              # table | list | kanban | calendar
group: status               # kanban columns (default: status)
columns: [planned, active, done]
fields: [title, due, owner] # front-matter fields plus title, folder, tags, tasks, open_tasks, words
date: due                   # calendar field
```
````

"Format: Insert view" adds a starter block. Clicking a title opens the note.

## Layout

```
crates/quire-text      rope buffer, transactions, undo tree, motions, multi-cursor edits (domain, no I/O)
crates/quire-markdown  highlight (whole or windowed), extract, front matter, render, smart edits
crates/quire-vault     Storage port, LocalFs/MemFs, notes, attachments, templates, rename refactor, watcher
crates/quire-index     BM25, fuzzy open, link graph, passages, semantic index, hybrid search, background actors
crates/quire-intel     related, mentions, tags, summary, calculator, dates, Ask, LLM port
crates/quire-import    Logseq, Notion, Bear, Evernote, Roam, Google Keep, Joplin, Day One, HTML and Markdown importers, Obsidian Bases and Kanban, web capture
crates/quire-agent     the agent store: one write path, policy, proposals, provenance, ledger, Inbox
crates/quire-mcp       MCP server (stdio, HTTP + OAuth), tools, resources, prompts
crates/quire-assistant the agent loop, prompts, conversations, ACP bridge, ingest into wiki
crates/quire-ai        on-device models: catalog, downloads, the engine process (apps/quire-ai-engine)
crates/quire-plan      tasks, repeats, reminders, agenda, periodic notes, flashcards (FSRS)
crates/quire-canvas    JSON Canvas model, operations, node-level diff, ink
crates/quire-pdf       PDF text, find, highlight anchors, page rendering (full edition)
crates/quire-app       Document, Workspace, commands, find & replace, attachments, Ask, AI providers,
                       keychain, version history ops, properties & views (UI-agnostic)
apps/quire-desktop     egui frontend; view/ is the virtualized editor, view_ui renders quire-view blocks
apps/quire-cli         headless frontend, MCP server, importer, benchmark
```

## Command line

```bash
quire-cli search  ./sample-vault rope undo           # ≈ marks results found by meaning
quire-cli ask     ./sample-vault why do editors use ropes
quire-cli replace ./sample-vault "old" "new" --write # dry run without --write
quire-cli import  ~/Downloads/notion.zip ./vault --into Imported   # dry run; add --write (import makes ./vault if missing)
quire-cli import  --undo last ./vault                # undo the last import
quire-cli format  ./vault Projects                   # tidy a folder: diff first; add --write
quire-cli history ./sample-vault "Quire Roadmap"     # saved versions of a note
quire-cli mcp     ./sample-vault                     # MCP server on stdio (read-only)
quire-cli agent   proposals ./sample-vault           # suggestions agents made, waiting for review
quire-cli ingest  ./sample-vault "Rope Notes"        # a source into cited wiki pages
quire-cli tasks   ./sample-vault --agenda            # overdue, today and the next seven days
quire-cli remind  ./sample-vault --install           # reminders as notifications, even when Quire is closed
quire-cli sync    once ./vault                       # one sync pass without the app (after `sync join`)
quire-cli serve   ./vault --sync                     # Beta: web app + MCP for agents, on a server you own
quire-cli lock    ./vault Journal --recovery-key-file ~/journal-key.txt   # encrypt a folder (asks for a passphrase)
quire-cli status  ./vault                            # locked folders and unfinished conversions
quire-cli ai      models                             # on-device models
quire-cli bench   10                                 # performance on a 10 MB note
quire-cli index   ./vault --timings                  # load phases, files opened, startup cache used or written
quire-cli cache   clear ./vault                      # remove Quire's caches (notes unchanged; next start reads every note)
```

Commands that read a vault (`search`, `tasks`, `mcp`, `serve`, …) start from the index's startup cache in `.quire/cache/index/`, which the app and long-running servers keep up to date: only notes changed since it was written are read. A one-shot command writes it only when it is missing or more than 5% of the notes changed. Add `--no-cache` to any command to read every note and leave the cache alone.

To use Quire from Claude Desktop or another MCP client, add a server whose command is `quire-cli` with args `["mcp", "/path/to/vault"]`. Add `"--allow-write"` to let it edit: since 0.9 it writes directly only in agent folders (`wiki/`) and suggests changes everywhere else, for you to review in Quire. Settings → Connections has the setup for each app and fills in the full path of `quire-cli`; on macOS (inside `Quire.app`, in `Contents/MacOS`) and on Windows (next to `quire.exe`) the installer does not put it on your `PATH`, so a bare `quire-cli` works only after you add it.

Set `QUIRE_TRACE=1` when launching the desktop app to print per-frame timings.

### Your agents and your browser, on a server you own (Beta)

`quire-cli serve` is **Beta, for self-hosters.** A headless Quire on a
machine you control (a VPS, a home box) keeps a copy of the vault in sync
and serves it: a web app to read, search and lightly edit from any browser,
and MCP at `/mcp` for agents, on one port, always behind a sign-in.

Quire Sync stays end-to-end encrypted, but **this machine holds a decrypted
copy** of the folders it serves and syncs, so it can read your notes; run it
only on a machine you trust, and give it just the folders it needs
(`--only`). This isn't "Quire on the web": an end-to-end encrypted app that
runs in the browser is planned separately.

```bash
mkdir -p ~/vault && quire-cli sync join ~/vault --server https://sync.example.com --only Work   # or --folder ~/Sync, --s3 …, --webdav …
quire-cli serve passwd                                                       # the web app's passphrase
quire-cli serve ~/vault --sync --public-url https://notes.example.com        # behind Caddy/nginx for HTTPS
```

[docs/serve.md](docs/serve.md) has the setup: reverse proxy, a systemd
unit, hiding folders from the web, and connecting Claude or other MCP
clients.

## Known limits

- **Built-in meaning search is a latent semantic index** learned from your own notes. It needs a few dozen notes before it helps much. For neural quality, point *Meaning search* at an embeddings endpoint (e.g. Ollama + `nomic-embed-text`).
- **On-device AI reads text only (OCR), and only letters without accents:** in "Café résumé" the accented letters are lost, and other scripts aren't read. Writing and voice transcription on this computer say "Not available in this build"; writing and the agent use the AI provider you set up. For development, `QUIRE_MODELS_DIR` moves the models folder (its files are still checked) and `QUIRE_AI_ENGINE` runs an engine you built, unchecked (`docs/formats/model-catalog.md`).
- **Voice notes** need the full edition and a microphone; Linux builds of the full edition link the ALSA library. Recordings are WAV (about 1.9 MB a minute). Transcripts on this computer use Whisper (experimental, models not pinned yet); through a provider, the recording is sent to that provider.
- **Contradictions and the thinking timeline are previews:** their thresholds come from the design, not from measurements on real vaults, and the prompts are English-first.
- The PDF viewer (pages, highlights, area selection) is in the full edition; Quire Lite shows a PDF's text and highlights and opens it in your system's viewer. OCR reads printed text best.
- An external agent connected to the agent panel runs with your permissions on your computer; only its writes through Quire are reviewed.
- **Agents search by keyword only** when they may not see every note (search by meaning for them returns in a later update), and for a moment after Quire or `quire-cli mcp` starts, until meaning search has loaded; their `search` and `ask` replies say so.
- **A link clicked in the desktop app opens outside Quire only when it is a web or mail address** (`https:`, `http:`, `mailto:`). A `file:`, network-share or other app's link is not opened, and a notice says so.
- On macOS, the Alt shortcuts (Alt+I, Alt+A, Alt+] and Alt+[) may type characters with some keyboard layouts; the commands are also in the palette (Ctrl+K).
- The fast editor reports itself to screen readers as a multi-line text field named after the note, with the caret's line as its value, each visible line as a text run (the note's source text, not what live preview draws) and the selection from its anchor to the caret. This and the inline IME pre-edit were checked in code and tests, not with a real screen reader or IME.
- Notes over 512 KB still edit and style fully, but outline, word count, insights and preview are turned off for them.
- egui has no complex-script shaping, so Devanagari and Arabic render but conjuncts may not join correctly.
- AI providers and the agent panel were tested against a local mock of the OpenAI-compatible API (chat, tools, streaming, models, embeddings), not against live Ollama or Anthropic servers.
- Importers were tested on synthetic exports that follow each app's documented format; run a dry run on your real export first.
- Vim mode has no vimrc, `:normal`, Ctrl+A or Ctrl+X. Ctrl+V reaches Quire as a paste, so it starts Visual-block mode only when the clipboard holds something (copy anything first); Vim's other key for it, Ctrl+Q, quits Quire. A Visual-block insert types on every row as you go (Vim fills the other rows at Escape), so Enter in a block insert reaches every row.
- Reminders while Quire is closed need `quire-cli` next to the app or on the PATH. The job was run for real with cron on Linux; the systemd, launchd and Task Scheduler jobs were checked by unit tests only.
- Excalidraw drawings are drawn in a clean style rather than Excalidraw's hand-drawn one, with the bundled fonts. The editor makes two-point lines and arrows (multi-point and elbow arrows are kept and drawn, not edited); frames, libraries, the laser pointer, collaboration and Mermaid-to-Excalidraw aren't there. When a drawing changes in Excalidraw, the editor reloads it at once; pictures of it in other notes and canvases update after Quire restarts (edits made in Quire update them at once). Canvas cards don't render math, and their links aren't clickable.
- **Git** runs only in a repository you have trusted on this computer (click `git: off (not trusted)` in the status bar, or use the Git tab), because a repository's own settings and hooks can run programs whenever git runs and they travel with a copied or synced folder. Trust is kept outside the vault, for that path and that repository only (Quire writes a small `quire-trust` id file into its `.git` folder); a copy elsewhere starts untrusted. Once trusted, git runs as your own would, hooks included. A git repository inside the vault is never committed or looked into by Quire, and Quire doesn't stage submodule changes; use git itself for those. Upgrading from 0.13.0, each repository needs trusting once.
- **`quire-cli serve` is Beta.** Its server holds a decrypted copy of the notes it serves; it does no TLS itself (put a reverse proxy or tunnel in front); a restart signs everyone out; the web app doesn't rename, move or delete notes, upload attachments or review agents' suggestions (review them in the app once synced).
- **Locked folders protect files on disk, not a running, unlocked Quire.** While a folder is unlocked, anyone using your computer account can read it, and the operating system may page memory to disk (use full-disk encryption too). File and folder names, sizes and times stay visible, so name notes in a locked folder with that in mind (Quire doesn't name them after their first line). Copies made before a folder was locked aren't changed: backups, git history, a cloud provider's version history, notes already in the trash, other devices' trash and (until the folder is first unlocked there) their history, and old disk blocks. Changing only the passphrase keeps the folder's key, so an old copy of the key file still opens it with the old passphrase: if a passphrase or recovery key leaked, change the folder's key too. Someone who can write the folder can delete or swap its files, though not read or change them. Two devices editing one locked note offline keep both versions instead of merging them.
- Locked notes are in search, quick open, tasks, the agenda, views and Bases, the graph, backlinks and reminders only while their folder is unlocked (from memory; their reminders fire only then), and never in the timeline, flashcards or any AI feature; renaming a plain note doesn't update links inside locked notes. Pictures and Excalidraw drawings in a locked folder show and edit while it is unlocked; PDFs there don't open yet. The CLI and `quire-cli serve` can't unlock a folder for reading beyond `quire-cli unlock --cat`.
- Connections, allow lists, revoking and "AI off" are enforced by Quire 0.11; a Quire 0.10 device sharing the vault ignores them (it keeps them in the policy file). Revoking an unverified stdio client is matched by the name it reports; a local process can report another name (and can read the vault's files anyway), so give clients you may need to shut out a `--client` key or an HTTP token.
- **Sync:** removing a device stops it reading what's written afterwards and ignores what it writes, but on a sync folder, S3 or WebDAV every device shares the storage access: take that away too (a new storage key, or stop sharing the folder). Changes another device makes before it hears of the removal (seconds; with a slow sync tool, longer) still use the old key. Removing devices, compaction and authenticated headers on folders and servers need the 0.13 sync format, which Quire 0.12 and older can't sync. A device offline for longer than compaction keeps history (90 days by default) that edited a note others changed gets a conflict copy instead of a merge. "All devices" history keeps the last 90 days and 10 versions per note once compacted; Version history on each device keeps everything as before. A sync server keeps all revisions unless `QUIRE_SYNC_KEEP_DAYS` is set.
- **Sync safety stops:** deleting a large part of the vault within an hour (what an unplugged drive or a signed-out cloud folder looks like), or several vault settings files at once, sends nothing and waits for you. In the app, Settings → Sync says how many notes are held back, can show which, and has *Send these N deletes* if you meant it; the approval covers only the notes that were shown. `quire-cli sync allow-deletes <vault>` is the command-line way (it lists the notes and asks you to confirm, or needs `--yes` when it is not run in a terminal). A note whose name this computer can't store (`:` or `?` on Windows, names that differ only in capitals) is skipped here with a notice and never deleted. Details: [docs/design/0.13.2-sync.md](docs/design/0.13.2-sync.md).
- Bases: no grouping, map or list views, `this`, `image`, `icon`, `html` or regular expressions. `file.ctime` is the last change (Quire keeps no creation time) and `file.size` counts characters.

## Contributing

Bug reports, imports from your real notes, docs and code are all welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md), then look for [`good first issue`](https://github.com/BhanuNexus/quire/labels/good%20first%20issue). Ideas and questions go in [Discussions](https://github.com/BhanuNexus/quire/discussions). Report vulnerabilities privately, as described in [SECURITY.md](SECURITY.md). Everyone taking part follows the [Code of Conduct](CODE_OF_CONDUCT.md).

## Licence

Copyright © 2026 The Quire contributors.

Quire is free software: you can redistribute it and/or modify it under the terms of the [GNU Affero General Public License](LICENSE), version 3 or (at your option) any later version. In short: you may use, study, change and share it. If you distribute it, or run a modified version as a network service, you must share the source under the same licence.

The app bundles:

- **Fonts:** the [Inter](https://rsms.me/inter/), [JetBrains Mono](https://www.jetbrains.com/lp/mono/) and [STIX Two Math](https://github.com/stipub/stixfonts) typefaces, under the [SIL Open Font License 1.1](apps/quire-desktop/fonts/Inter-OFL.txt).
- **Word lists:** the English word lists used for spell checking, from [SCOWL](http://wordlist.aspell.net/) by Kevin Atkinson. Their copyright and permission notices are in [`crates/quire-spell/dictionaries/`](crates/quire-spell/dictionaries/) and under **Settings → About → Third-party notices**.
