// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_base::dates::{self, Date};
use quire_markdown::Task;
use quire_markdown::tasks::{self, Field, Format};

use crate::recur;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    pub done: String,
    pub next: Option<String>,
    pub next_date: Option<Date>,
    pub note: Option<String>,
}

pub fn parse_line(line: &str) -> Option<(usize, Task)> {
    let marker = tasks::marker_in_line(line)?;
    let text = line[marker + 3..].trim().to_string();
    let mut t = Task { done: matches!(line.as_bytes().get(marker + 1), Some(b'x' | b'X')), text, offset: marker, ..Task::default() };
    tasks::parse_meta(line, marker, &mut t);
    Some((marker, t))
}

fn date(s: Option<&str>) -> Option<Date> {
    dates::parse_ymd_prefix(s?)
}

pub fn complete(line: &str, today: Date, format: Format) -> Option<Completion> {
    let (marker, task) = parse_line(line)?;
    if task.done {
        return None;
    }
    let today_s = dates::ymd(today);
    let done = tasks::set_field(&tasks::set_done(line, marker, true), marker, Field::Done, Some(&today_s), format);
    let mut out = Completion { done, next: None, next_date: None, note: None };
    let Some(rule_text) = task.recurrence.as_deref() else { return Some(out) };
    let rule = match recur::parse(rule_text) {
        Ok(r) => r,
        Err(e) => {
            out.note = Some(e.to_string());
            return Some(out);
        }
    };
    let planned_for =
        [date(task.due.as_deref()), date(task.scheduled.as_deref()), date(task.start.as_deref())].into_iter().flatten().next();
    let base = if rule.when_done { Some(today) } else { planned_for };
    let Some(base) = base else {
        out.next = Some(next_line(line, marker, &task, 0, today, format));
        return Some(out);
    };
    let Some(next) = recur::next_occurrence(&rule, base) else {
        out.note = Some("The repeat rule has ended.".into());
        return Some(out);
    };
    let delta = dates::days_between(planned_for.unwrap_or(base), next);
    out.next = Some(next_line(line, marker, &task, delta, today, format));
    out.next_date = Some(next);
    Some(out)
}

fn next_line(line: &str, marker: usize, task: &Task, days_later: i64, today: Date, format: Format) -> String {
    let shift = |s: &str| date(Some(s)).map(|d| dates::ymd(dates::plus_days(d, days_later)));
    let mut l = tasks::set_field(line, marker, Field::Done, None, format);
    for (field, value) in [(Field::Due, &task.due), (Field::Scheduled, &task.scheduled), (Field::Start, &task.start)] {
        if let Some(v) = value.as_deref().and_then(shift) {
            l = tasks::set_field(&l, marker, field, Some(&v), format);
        }
    }
    if let Some(r) = task.reminder.as_deref() {
        let moved = dates::parse_datetime(r, "%Y-%m-%d %H:%M")
            .map(|t| dates::fmt("%Y-%m-%d %H:%M", &dates::Moment::naive(dates::plus_days_dt(t, days_later))))
            .ok()
            .or_else(|| shift(r));
        if let Some(m) = moved {
            l = tasks::set_field(&l, marker, Field::Reminder, Some(&m), format);
        }
    }
    if task.created.is_some() {
        l = tasks::set_field(&l, marker, Field::Created, Some(&dates::ymd(today)), format);
    }
    tasks::set_done(&without_block_id(&l), marker, false)
}

fn without_block_id(line: &str) -> String {
    let trimmed = line.trim_end();
    match trimmed.rsplit_once(" ^") {
        Some((before, id)) if !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') => {
            format!("{before}{}", &line[trimmed.len()..])
        }
        _ => line.to_string(),
    }
}

pub fn note_task(props: &std::collections::BTreeMap<String, quire_markdown::Value>, title: &str) -> Option<Task> {
    crate::task_note::note_task(props, title)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Date {
        dates::parse_ymd(s).unwrap()
    }

    #[test]
    fn completing_a_recurring_task_makes_the_next_one() {
        let line = "- [ ] Pay rent ⏫ 🔁 every month on the 1st ⏳ 2026-11-28 📅 2026-12-01 ⏰ 2026-11-30 09:00 ^rent";
        let c = complete(line, d("2026-12-02"), Format::Emoji).unwrap();
        assert_eq!(
            c.done,
            "- [x] Pay rent ⏫ 🔁 every month on the 1st ⏳ 2026-11-28 📅 2026-12-01 ⏰ 2026-11-30 09:00 ✅ 2026-12-02 ^rent"
        );
        assert_eq!(c.next.as_deref(), Some("- [ ] Pay rent ⏫ 🔁 every month on the 1st ⏳ 2026-12-29 📅 2027-01-01 ⏰ 2026-12-31 09:00"));
        assert_eq!(c.next_date, Some(d("2027-01-01")));
    }

    #[test]
    fn when_done_counts_from_today() {
        let c = complete("- [ ] Water plants 🔁 every 3 days when done 📅 2026-11-01", d("2026-11-05"), Format::Emoji).unwrap();
        assert_eq!(c.next.as_deref(), Some("- [ ] Water plants 🔁 every 3 days when done 📅 2026-11-08"));
        assert_eq!(c.next_date, Some(d("2026-11-08")));
    }

    #[test]
    fn plain_ended_and_unreadable() {
        let c = complete("- [ ] Call Bo", d("2026-11-02"), Format::Dataview).unwrap();
        assert_eq!((c.done.as_str(), c.next), ("- [x] Call Bo [completion:: 2026-11-02]", None));
        assert!(complete("- [x] Done already", d("2026-11-02"), Format::Emoji).is_none());
        assert!(complete("not a task", d("2026-11-02"), Format::Emoji).is_none());
        let c = complete("- [ ] Last 🔁 every day until 2026-11-01 📅 2026-11-01", d("2026-11-02"), Format::Emoji).unwrap();
        assert!(c.next.is_none() && c.note.is_some());
        let c = complete("- [ ] Odd 🔁 every blue moon 📅 2026-11-01", d("2026-11-02"), Format::Emoji).unwrap();
        assert!(c.next.is_none() && c.note.unwrap().contains("blue moon"));
        let c = complete("- [ ] Undated 🔁 every week", d("2026-11-02"), Format::Emoji).unwrap();
        assert_eq!(c.next.as_deref(), Some("- [ ] Undated 🔁 every week"), "no dates to move: a fresh copy, as Obsidian Tasks makes");
    }

    #[test]
    fn task_notes() {
        let props = std::collections::BTreeMap::from([
            ("type".to_string(), quire_markdown::Value::Str("task".into())),
            ("status".to_string(), quire_markdown::Value::Str("todo".into())),
            ("due".to_string(), quire_markdown::Value::Str("2026-11-20".into())),
            ("priority".to_string(), quire_markdown::Value::Str("high".into())),
        ]);
        let t = note_task(&props, "Write report").unwrap();
        assert_eq!((t.done, t.due.as_deref(), t.priority, t.text.as_str()), (false, Some("2026-11-20"), Some(1), "Write report"));
        assert!(note_task(&std::collections::BTreeMap::new(), "x").is_none());
    }
}
