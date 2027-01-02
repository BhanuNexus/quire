# AGENTS.md: quire-plan

Planning as pure logic over parsed notes: tasks, recurrence, the agenda, reminders, periodic notes, flashcards and the
task timer. No I/O and no UI; the caller passes the time in. Firing and snoozing reminders, and the timer's file, live in
`quire-app`. Edition: both (P5).

Formats: `docs/formats/tasks.md` (task lines, task notes, `[tasks]`, the timer file), `docs/formats/srs.md` (reviews) and
`docs/formats/vault-prefs.md` (`[periodic]`). Design: `docs/design/0.9.md` §E and `docs/design/0.11-tasks.md`.

## Units
- A duration in a `u32` is in whole minutes; an instant in an `i64` is Unix milliseconds. [review only]
- `task_note::Changes` lists property changes in order: `Some(value)` sets, `None` removes. [review only]

## `recur`
- The rules are a subset of RFC 5545. `COUNT`, `BYSETPOS`, `BYYEARDAY`, `BYWEEKNO`, a week start other than Monday and
  times are refused, not ignored, so a task never repeats on dates the rule doesn't mean. [test] `rrule_text`
- A weekday's ordinal counts within the month, or within the year for a yearly rule without months (RFC 5545 §3.3.10).
  [test] `weekdays_with_and_without_ordinals_combine`
- The random test leaves out rules that mix weekdays with and without an ordinal: `rrule` 0.14 gives no dates for them,
  which RFC 5545 allows. [review only]
- `ordinal_word` spells two suffixes as bytes because the `typos` check takes them for misspelled words. [review only]

## `srs`
- The scheduler is Quire's own and `fsrs` is only its oracle: a new `fsrs` release must not move a due date.
  [test] `a_review_log_of_two_devices_schedules_as_recorded`
- Since `fsrs` 7, `FSRS::new(&[])` means FSRS-7, so the oracle gets FSRS-6's 21 parameters.
  [test] `matches_the_fsrs_crate_on_10_000_histories`
- Everything a due date depends on is the same on every device: whole days between reviews need no time zone, and the
  fuzz is seeded by the card and its review count. [test] `two_devices_replay_identically`

## `timer`
- The hashes in `LineId` are written to the timer file, and the same hash picks the fuzz of due dates, so it never
  changes. It is no secret. [test] `the_hash_in_timer_files_and_due_dates_never_changes`
- `advance` moves one phase per call (the app calls it every second). A timer left overnight records the session that
  ended, and after a break that is long over work starts at `now`. [test] `pomodoro_cycles`
- A task in a locked folder leaves no words in the file: only hashes, the note's path, the line and the block id. [test] `a_locked_task_keeps_no_words`

## `time`
- The weekly report adds up seconds and rounds down to minutes per day, so a session over midnight on Sunday can lose a
  minute. [test] `a_session_over_the_week_boundary_rounds_down_in_each_week`

## Tests
- `rrule`, `chrono` (which `rrule` speaks) and `fsrs` are oracles for tests. Keep them dev-dependencies. [review only]
