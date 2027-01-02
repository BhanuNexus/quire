# What Quire stores, changes and sends

Your notes are `.md` files in a folder you choose, and they stay readable without Quire. This page lists everything else: what Quire
writes, what it sends over the network, and how to take each thing away.

## In your notes folder

| What | When | To remove it |
|---|---|---|
| `.quire/`: old versions of your notes, the record of what agents did and read, suggestions, caches | From the first time Quire or Guard opens the folder | Delete the folder. Your notes stay, but old versions, waiting suggestions and undo are gone. `.quire/shared/` holds settings for the whole folder, such as what agents may do |
| `.trash/` | When you delete a note | Delete it |
| `attachments/` | When you paste or drop a file | These are your files |
| Changes inside notes | Only what you type, a command you choose, a suggestion you accept, or a connected agent you allowed to write | Version history (Ctrl+Alt+H), or "Revert run" for an agent |

Old versions hold the full text of your notes. In a [locked folder](design/0.11-secure.md) they are encrypted too.

## What Guard adds

`quire-cli guard on <folder>` is for Claude Code sessions in that folder.

| What | To remove it |
|---|---|
| Hooks in `<folder>/.claude/settings.local.json`. Your other settings there stay | `quire-cli guard off <folder>` |
| A version of every note, and the record of each session, in `<folder>/.quire/` | `guard off` leaves it, so that `report`, `why` and `undo` still work. Delete `.quire/` to remove it |
| If the folder is in a Git repository: three lines in its `.git/info/exclude`, which keep the hooks and `.quire/`, apart from `.quire/shared/`, out of your commits. In a linked worktree, the lines are in the main repository's file and count for all its worktrees | Delete the lines |

Guard runs on your computer and sends nothing. Claude Code itself sends what it reads to its provider, with or without Guard.

## On your computer

| Where | What is in it |
|---|---|
| Linux `~/.config/quire`, macOS `~/Library/Application Support/dev.Quire.Quire`, Windows `%APPDATA%\Quire\Quire` | Settings, the open tabs, the scratchpad's text, your themes and dictionary, recent folders, and `crashes.log` |
| Linux `~/.local/share/io.github.bhanunexus.quire`, macOS `~/Library/Application Support/io.github.bhanunexus.Quire`, Windows `%APPDATA%\io.github.bhanunexus.Quire` | The size and place of the window and its panels |
| Linux `~/.local/share/quire`; the folders above on macOS and Windows | Models and the engine that runs them, only if you turn on on-device AI |
| The system's keychain | API keys and sync secrets. Without a keychain, a file in the settings folder that only you can read |

`crashes.log` says when and where in its own code Quire crashed, for the last 30 places. It never holds the crash message, because that
can contain words of a note. Settings → About → "Details for a bug report" shows all of it.

Some features add something to the system, only when you use them:

| Feature | What it adds | To remove it |
|---|---|---|
| Reminders while Quire is closed | A job of your user that runs each minute (systemd or cron, launchd, Task Scheduler) | `quire-cli remind <vault> --uninstall` |
| Web clipper | A file, or on Windows a registry key, that lets the browser start `quire-cli` | `quire-cli clipper off` |
| The Windows installer | Shortcuts, and keys under `HKEY_CURRENT_USER` for `quire://` links and "Open with" | The uninstaller |

## What goes over the network

Nothing, until you use or turn on one of these:

| Feature | Who is asked | What is sent |
|---|---|---|
| Check for updates | GitHub | A request for the latest release. Nothing about you or your notes |
| Capture web page, `quire-cli capture --url`, and the same by an agent you allowed to write | The address you or the agent gives, and the pictures on that page | An ordinary request for the page. Nothing from your notes |
| An AI provider, embeddings or transcripts | The address you enter | Your question and the passages used to answer it, the notes to embed, or the recording |
| On-device AI | The address shown before the download | A request for the files. Your notes stay here |
| Sync | The folder, storage or server you choose | Your notes, encrypted on your device |
| Git | The remote of your repository | Your commits, as with any Git program |
| Agents over MCP | The agent you connect | The notes it asks for, within the permissions you set. The agent may send them to its own provider |

There is no telemetry and no account. Links you click open in your browser.

## Removing Quire

1. Turn off reminders, the clipper and Guard with the commands above.
2. Uninstall the app. On Linux that is `./install.sh --uninstall`, or your package manager.
3. Delete the folders under "On your computer", and `.quire/` in each notes folder.

Your notes stay where they are.
