# How Guard is tested

Guard says which changes are the agent's and which may be yours, and undoes only the first. These are the cases it is tested on, and
those it gets wrong. The tests run on Linux, macOS and Windows for every change that reaches them.

They send Guard the events Claude Code sends before and after each tool call, change the files as the tool would, and compare the
notes byte by byte after an undo. They do not run a model, so they show what Guard makes of a session, not how often a session has each
case. No accuracy figure is given, because none has been measured on real sessions. The recording in the README was made the same way:
the agent's steps are replayed, and what `quire-cli` prints is real.

## What is checked

| Case | What must happen | Test |
|---|---|---|
| The agent rewrites a sentence, and you type in the same note later | The report shows your removed sentence. Undo brings it back and keeps what you typed | `a_session_is_told_explained_and_taken_back` |
| You change a note while the agent is idle | Listed apart. Undo leaves it, unless you add `--all` | `what_you_typed_meanwhile_is_listed_apart_and_undone_only_when_asked` |
| You type while Claude Code waits for your permission | Yours | `what_you_typed_while_claude_waited_for_permission_is_yours` |
| You type just before an edit is allowed | Yours, in the same note the agent then edits | `what_you_typed_before_an_edit_was_allowed_is_yours` |
| An edit fails, or you refuse a command | What changed around it is yours | `what_you_typed_before_an_edit_failed_is_yours`, `what_you_typed_before_you_refused_a_command_is_yours` |
| Two sessions are open | A change belongs to the session whose command ran | `a_change_belongs_to_the_session_whose_command_ran` |
| The agent read a page through a shell command, then wrote | The new sentence is marked as resting on that page | `notes_read_through_the_shell_or_grep_count_as_read` |
| A command only lists or moves files | It doesn't count as reading them | `notes_only_listed_or_moved_do_not_count_as_read` |
| A note can't be read when the session starts | It is never taken for a new one, so undo doesn't trash it | `a_note_unreadable_at_the_start_is_never_taken_for_one_the_session_made` |
| A note isn't UTF-8 text | It isn't brought back damaged | `a_version_that_was_not_utf8_is_not_brought_back_damaged` |
| Guard is turned on and off | Your other Claude Code settings stay | `turning_it_on_and_off_keeps_the_settings_that_were_there` |

The tests are in `apps/quire-cli/src/commands/guard/tests.rs`, `crates/quire-agent/src/tool_watch_tests.rs` and `crates/quire-agent/src/tests.rs`. To run them:

```sh
cargo test -p quire-cli --no-default-features --locked guard
cargo test -p quire-agent --locked
```

## What it gets wrong

- What you type in a note while the agent's shell command runs counts as the command's, and undo takes it back. Read the preview first.
- A command left running in the background is seen as you or another program.
- A page a script opens by itself, or one fetched through another MCP server, isn't seen as read.
- On Windows, a command that moves an older note over another is logged as anyone's.

[The design note](design/0.15-guard.md) has the whole list and the reasons. If Guard got a session of yours wrong, that is the most
useful report you can send: [open a bug](https://github.com/BhanuNexus/quire/issues/new?template=bug_report.yml) and choose
"Agents / Guard".
