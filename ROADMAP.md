# Quire roadmap

*Updated January 2027. It replaces the plan of November 2026, whose items have mostly shipped. What is already in Quire is in the [README](README.md) and the [changelog](CHANGELOG.md).*

## Where Quire is going

People and their AI agents now write in the same notes. When one of those notes is wrong, the mistake spreads: other notes, and other agents, build on it.

**Quire is becoming the place where what you and your agents believe is kept, checked and can be taken back.** You find a wrong sentence and mark it false. Quire shows every note that was built on it and offers a repair for each, and your own later edits stay.

The first people it should win over are developers who already work with AI agents. Researchers and analysts, then everyone who keeps notes, have the same problem and come next.

Quire already has the parts this needs: agents' edits reviewed piece by piece, a record of every agent write, undo for a whole agent run, and answers that cite exact sentences.

## The plan

Each step is tried with real people before the next one starts. If it doesn't help them, the plan changes. The names are working names, and nothing below has a promised date.

| Order | Step | What you get |
|---|---|---|
| Now | **Honest record** | Quire never says a person wrote or approved something when it doesn't know. A claim from an untrusted page stays marked when an agent copies it, and an agent never overwrites what you are saving. Each sentence keeps a record of who wrote it and from what, and you can mark it as checked. |
| Next | **Guard** | See, explain and undo what agents did in a folder of Markdown files, whichever editor you use. First for Claude Code, from the command line: [how to turn it on](docs/agents.md#agents-that-edit-the-files-themselves). |
| Then | **Take it back** | Mark a belief false, find everything that rests on it, and repair it. Guesses about what rests on what are always marked as guesses. |
| Later | **Reality check** | A sentence can carry a check against a page, a file, a number or a date, and turns red when the world has moved. |
| Exploring | **Signed work file** | Agents draft, a professional signs each figure, and a changed source reopens the conclusion. |
| Exploring | **Handles** | Drag a number in a sentence, and everything that depends on it moves. |
| Exploring | **Many agents at once** | Each agent works from its own snapshot. You are asked only where they really disagree. |

## What gets bug fixes only, for now

Canvas, Excalidraw, Vim keys, flashcards, the PDF reader and publishing stay in Quire and keep getting fixes. New features there wait.

## Not planned now

- **A full editor for phones.** A phone should approve suggestions, ask and capture; `quire-cli serve` is the start of that.
- **Live co-editing.**
- **Plugins.** Quire doesn't run other people's code.
- **Approving agents' changes automatically** by learning from your earlier decisions.

## What stays true

- Your notes are plain Markdown files in a folder you own.
- Quire works offline. Nothing is sent anywhere unless you turn it on.
- Agents get no access until you give it, and what they change can be undone.
- Quire is open source under AGPL-3.0-or-later.

## Tell us

The most useful thing you can send is a story: what did you do the last time an agent got your notes wrong? Write it in [Discussions](https://github.com/BhanuNexus/quire/discussions).
