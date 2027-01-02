// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use quire_base::dates::{self, DateTime};

pub const TIME_WHEN_ONLY_A_DATE_IS_GIVEN: (u32, u32) = (9, 0);
pub const MISSED_DAYS: i64 = 7;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Reminder {
    pub at: DateTime,
    pub path: String,
    pub offset: usize,
    pub text: String,
}

impl Reminder {
    pub fn key(&self) -> String {
        format!("{}\u{1f}{}\u{1f}{}", self.path, self.text, dates::fmt("%Y-%m-%d %H:%M", &dates::Moment::naive(self.at)))
    }
}

pub fn parse_at(s: &str) -> Option<DateTime> {
    let s = s.trim();
    if let Ok(t) = dates::parse_datetime(&s.replacen('T', " ", 1), "%Y-%m-%d %H:%M") {
        return Some(t);
    }
    let d = dates::parse_ymd(s)?;
    Some(d.at(i8::try_from(TIME_WHEN_ONLY_A_DATE_IS_GIVEN.0).ok()?, i8::try_from(TIME_WHEN_ONLY_A_DATE_IS_GIVEN.1).ok()?, 0, 0))
}

pub fn schedule<'a>(tasks: impl IntoIterator<Item = (&'a str, &'a quire_markdown::Task)>) -> Vec<Reminder> {
    let mut v: Vec<Reminder> = tasks
        .into_iter()
        .filter(|(_, t)| !t.done)
        .filter_map(|(path, t)| {
            let at = parse_at(t.reminder.as_deref()?)?;
            Some(Reminder { at, path: path.to_string(), offset: t.offset, text: t.text.clone() })
        })
        .collect();
    v.sort();
    v
}

pub fn due_in(list: &[Reminder], after: DateTime, until: DateTime) -> Vec<&Reminder> {
    list.iter().filter(|r| r.at > after && r.at <= until).collect()
}

pub fn missed(list: &[Reminder], now: DateTime, last_run: Option<DateTime>) -> Vec<&Reminder> {
    let floor = dates::plus_days_dt(now, -MISSED_DAYS);
    let after = last_run.map_or(floor, |l| l.max(floor));
    list.iter().filter(|r| r.at > after && r.at <= now).collect()
}

pub fn next_after(list: &[Reminder], now: DateTime) -> Option<&Reminder> {
    list.iter().find(|r| r.at > now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reminder_keeps_its_key_when_its_line_moves() {
        let r = Reminder { at: parse_at("2026-11-02").unwrap(), path: "A.md".into(), offset: 4, text: "Call Bo".into() };
        assert_eq!(Reminder { offset: 90, ..r.clone() }.key(), r.key());
    }

    #[test]
    fn soonest_first() {
        let t = |r: &str| quire_markdown::Task { reminder: Some(r.into()), ..Default::default() };
        let (a, b, c) = (t("2026-11-30 09:00"), t("2026-11-02 18:30"), t("2026-11-02"));
        let done = quire_markdown::Task { done: true, ..t("2026-11-01 08:00") };
        let s = schedule([("A.md", &a), ("B.md", &b), ("C.md", &quire_markdown::Task::default()), ("D.md", &c), ("E.md", &done)]);
        assert_eq!(s.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), ["D.md", "B.md", "A.md"]);
        assert_eq!(s[0].at, parse_at("2026-11-02 09:00").unwrap());
        let now = parse_at("2026-11-02 12:00").unwrap();
        assert_eq!(next_after(&s, now).map(|r| r.path.as_str()), Some("B.md"));
        assert_eq!(due_in(&s, parse_at("2026-11-02 08:00").unwrap(), now).len(), 1);
        assert_eq!(missed(&s, now, None).len(), 1);
        assert_eq!(missed(&s, now, Some(parse_at("2026-11-02 10:00").unwrap())).len(), 0);
        assert_eq!(missed(&s, parse_at("2026-11-20 12:00").unwrap(), None).len(), 0, "older than a week");
        assert_ne!(s[0].key(), s[1].key());
    }
}
