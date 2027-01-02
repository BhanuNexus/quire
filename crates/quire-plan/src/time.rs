// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fmt::Write as _;

use quire_base::dates::{self, Date, TimeZone, Zoned};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeEntry {
    pub start: Zoned,
    pub end: Option<Zoned>,
    pub description: Option<String>,
}

impl TimeEntry {
    pub fn minutes(&self, now: &Zoned) -> u32 {
        u32::try_from(self.seconds(now) / 60).unwrap_or(u32::MAX)
    }

    pub fn seconds(&self, now: &Zoned) -> i64 {
        dates::seconds_between(&self.start, self.end.as_ref().unwrap_or(now)).max(0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Style {
    #[default]
    Quire,
    TaskNotes,
}

impl Style {
    pub const fn list_key(self) -> &'static str {
        match self {
            Self::Quire => "time_entries",
            Self::TaskNotes => "timeEntries",
        }
    }

    const fn keys(self) -> (&'static str, &'static str) {
        match self {
            Self::Quire => ("start", "end"),
            Self::TaskNotes => ("startTime", "endTime"),
        }
    }
}

pub fn format_instant(t: &Zoned) -> String {
    dates::fmt_zoned(t, "%Y-%m-%dT%H:%M:%S%:z")
}

const RFC_3339_WITHOUT_SECONDS: &str = "%Y-%m-%dT%H:%M%:z";

pub fn parse_instant(s: &str, offset_seconds: i32) -> Option<Zoned> {
    let s = s.trim().trim_matches(['"', '\'']);
    if let Ok((dt, off)) = dates::parse_rfc3339(s) {
        return dates::at_offset(dt, off);
    }
    if let Ok((dt, off)) = dates::parse_with_offset(s, RFC_3339_WITHOUT_SECONDS) {
        return dates::at_offset(dt, off);
    }
    for f in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"] {
        if let Ok(n) = dates::parse_datetime(s, f) {
            return dates::at_offset(n, offset_seconds);
        }
    }
    None
}

pub fn entry_yaml(e: &TimeEntry, style: Style) -> String {
    let (sk, ek) = style.keys();
    let mut s = format!("{sk}: {}", format_instant(&e.start));
    if let Some(end) = &e.end {
        let _ = write!(s, "\n{ek}: {}", format_instant(end));
    }
    if let Some(d) = e.description.as_deref().filter(|d| !d.trim().is_empty()) {
        let _ = write!(s, "\ndescription: {}", quire_markdown::frontmatter::yaml_scalar(d));
    }
    s
}

fn unquote(v: &str) -> String {
    let v = v.trim();
    if let Some(inner) = v.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        without_yaml_escapes(inner)
    } else if let Some(inner) = v.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        inner.replace("''", "'")
    } else {
        v.to_string()
    }
}

fn without_yaml_escapes(inner: &str) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match (c, if c == '\\' { chars.next() } else { None }) {
            ('\\', Some('n')) => out.push('\n'),
            ('\\', Some('t')) => out.push('\t'),
            ('\\', Some(quoted @ ('"' | '\\'))) => out.push(quoted),
            (_, unknown) => {
                out.push(c);
                out.extend(unknown);
            }
        }
    }
    out
}

fn quoted_len(text: &str) -> Option<usize> {
    let quote = text.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let mut chars = text.char_indices().skip(1).peekable();
    while let Some((at, c)) = chars.next() {
        if c == '\\' && quote == '"' {
            chars.next();
        } else if c == quote {
            if quote == '\'' && chars.next_if(|(_, next)| *next == quote).is_some() {
                continue;
            }
            return Some(at + quote.len_utf8());
        }
    }
    None
}

fn without_yaml_comment(value: &str) -> &str {
    let after_quotes = quoted_len(value).unwrap_or(0);
    value[after_quotes..].find(" #").map_or(value, |at| value[..after_quotes + at].trim_end())
}

fn flow_items(text: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let (mut start, mut at, mut value_may_start) = (0, 0, true);
    while let Some(c) = text[at..].chars().next() {
        if value_may_start && let Some(len) = quoted_len(&text[at..]) {
            at += len;
            value_may_start = false;
            continue;
        }
        if c == ',' {
            items.push(&text[start..at]);
            start = at + 1;
        }
        value_may_start = matches!(c, ',' | ':') || (value_may_start && c.is_whitespace());
        at += c.len_utf8();
    }
    items.push(&text[start..]);
    items
}

fn item_pairs(lines: &[&str]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for l in lines {
        let t = l.trim();
        let flow = t.strip_prefix('{').and_then(|t| t.strip_suffix('}'));
        let parts: Vec<&str> = flow.map_or_else(|| vec![t], flow_items);
        for part in parts {
            let part = part.trim();
            let at = part.find(": ").or_else(|| part.ends_with(':').then(|| part.len() - 1));
            if let Some(at) = at {
                out.push((unquote(&part[..at]), unquote(without_yaml_comment(part[at + 1..].trim()))));
            }
        }
    }
    out
}

pub fn parse_entries(raw: &str, offset_seconds: i32) -> Vec<TimeEntry> {
    let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#')).collect();
    let Some(dash) = lines.iter().filter(|l| l.trim_start().starts_with('-')).map(|l| l.len() - l.trim_start().len()).min() else {
        return Vec::new();
    };
    let mut items: Vec<Vec<&str>> = Vec::new();
    for l in &lines {
        let indent = l.len() - l.trim_start().len();
        if indent == dash && l.trim_start().starts_with('-') {
            items.push(vec![l.trim_start()[1..].trim_start()]);
        } else if indent > dash
            && let Some(last) = items.last_mut()
        {
            last.push(l);
        }
    }
    items
        .iter()
        .filter_map(|it| {
            let pairs = item_pairs(it);
            let get = |keys: &[&str]| pairs.iter().find(|(k, _)| keys.iter().any(|w| k.eq_ignore_ascii_case(w))).map(|(_, v)| v.as_str());
            let start = parse_instant(get(&["start", "startTime"])?, offset_seconds)?;
            let end = get(&["end", "endTime"]).filter(|v| !v.is_empty() && *v != "null").and_then(|v| parse_instant(v, offset_seconds));
            let description = get(&["description", "note"]).filter(|d| !d.is_empty()).map(str::to_string);
            Some(TimeEntry { start, end, description })
        })
        .collect()
}

pub fn parse_duration(s: &str) -> Option<u32> {
    let t = s.trim().trim_matches(['"', '\'']).to_ascii_lowercase();
    if t.is_empty() {
        return None;
    }
    if let Ok(n) = t.parse::<u32>() {
        return Some(n);
    }
    if let Some((h, m)) = t.split_once(':')
        && let (Ok(h), Ok(m)) = (h.parse::<u32>(), m.parse::<u32>())
        && m < 60
    {
        return h.checked_mul(60)?.checked_add(m);
    }
    let body = t.strip_prefix("pt").or_else(|| t.strip_prefix('p')).unwrap_or(&t);
    let (mut total, mut num, mut any) = (0.0f64, String::new(), false);
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() || c == '.' {
            num.push(c);
            continue;
        }
        if c.is_whitespace() {
            continue;
        }
        let mut unit = String::from(c);
        while let Some(&n) = chars.peek() {
            if n.is_ascii_alphabetic() {
                unit.push(n);
                chars.next();
            } else {
                break;
            }
        }
        let n: f64 = num.parse().ok()?;
        num.clear();
        let mins = match unit.as_str() {
            "d" | "day" | "days" => n * 1440.0,
            "h" | "hr" | "hrs" | "hour" | "hours" => n * 60.0,
            "m" | "min" | "mins" | "minute" | "minutes" => n,
            "s" | "sec" | "secs" | "second" | "seconds" => n / 60.0,
            _ => return None,
        };
        total += mins;
        any = true;
    }
    if !num.is_empty() || !any || !total.is_finite() || total > f64::from(u32::MAX) {
        return None;
    }
    Some(total.round() as u32)
}

pub fn format_duration(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h{m}m"),
    }
}

pub fn format_clock(seconds: i64) -> String {
    let s = seconds.max(0);
    let (h, m, s) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m:02}:{s:02}") }
}

pub fn total_minutes(entries: &[TimeEntry], now: &Zoned) -> u32 {
    let secs: i64 = entries.iter().map(|e| e.seconds(now)).sum();
    u32::try_from(secs / 60).unwrap_or(u32::MAX)
}

pub fn split_by_day(e: &TimeEntry, now: &Zoned, tz: &TimeZone) -> Vec<(Date, i64)> {
    let end = e.end.as_ref().unwrap_or(now).with_time_zone(tz.clone());
    let mut out = Vec::new();
    let mut at = e.start.with_time_zone(tz.clone());
    while at < end {
        let day = at.date();
        let next_midnight = day.tomorrow().ok().and_then(|d| dates::earliest_in(tz, d.at(0, 0, 0, 0)));
        let stop = next_midnight.map_or_else(|| end.clone(), |m| m.min(end.clone()));
        out.push((day, dates::seconds_between(&at, &stop)));
        if stop <= at {
            break;
        }
        at = stop;
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportRow {
    pub path: String,
    pub title: String,
    pub days: [u32; 7],
    pub total: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WeekReport {
    pub monday: Option<Date>,
    pub rows: Vec<ReportRow>,
    pub days: [u32; 7],
    pub total: u32,
}

pub fn week_report<'a>(
    tasks: impl IntoIterator<Item = (&'a str, &'a str, &'a [TimeEntry])>,
    monday: Date,
    now: &Zoned,
    tz: &TimeZone,
) -> WeekReport {
    let mut rows = Vec::new();
    let mut day_secs = [0i64; 7];
    for (path, title, entries) in tasks {
        let mut secs = [0i64; 7];
        for e in entries {
            for (d, s) in split_by_day(e, now, tz) {
                let i = dates::days_between(monday, d);
                if (0..7).contains(&i) {
                    secs[i as usize] += s;
                }
            }
        }
        if secs.iter().all(|s| *s == 0) {
            continue;
        }
        let days = secs.map(|s| u32::try_from(s / 60).unwrap_or(u32::MAX));
        for (t, s) in day_secs.iter_mut().zip(secs) {
            *t += s;
        }
        let total = u32::try_from(secs.iter().sum::<i64>() / 60).unwrap_or(u32::MAX);
        rows.push(ReportRow { path: path.to_string(), title: title.to_string(), days, total });
    }
    rows.sort_by(|a, b| b.total.cmp(&a.total).then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())));
    let days = day_secs.map(|s| u32::try_from(s / 60).unwrap_or(u32::MAX));
    let total = u32::try_from(day_secs.iter().sum::<i64>() / 60).unwrap_or(u32::MAX);
    WeekReport { monday: Some(monday), rows, days, total }
}

pub fn session(start: Zoned, end: Zoned) -> TimeEntry {
    let end = if end < start { start.clone() } else { end };
    TimeEntry { start, end: Some(end), description: None }
}

pub fn add_to_total(old: Option<&str>, minutes: u32) -> String {
    format_duration(old.and_then(parse_duration).unwrap_or(0).saturating_add(minutes))
}

pub fn trunc_seconds(t: &Zoned) -> Zoned {
    let ts = t.timestamp();
    let before_1970_with_a_fraction = ts.subsec_nanosecond() < 0;
    let whole = ts.as_second() - i64::from(before_1970_with_a_fraction);
    dates::Timestamp::from_second(whole).map_or_else(|_| t.clone(), |s| s.to_zoned_datetime(t.time_zone().clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn off(h: i32) -> i32 {
        h * 3600
    }

    fn tz(seconds: i32) -> TimeZone {
        TimeZone::fixed(dates::Offset::from_seconds(seconds).unwrap())
    }

    fn at(s: &str) -> Zoned {
        let (dt, o) = dates::parse_rfc3339(s).unwrap();
        dates::at_offset(dt, o).unwrap()
    }

    #[test]
    fn reads_both_styles_and_flow_items() {
        let raw = "  - start: 2026-11-06T10:00:00+01:00\n    end: \"2026-11-06T10:25:00+01:00\"\n  - {startTime: 2026-11-06T09:00:00Z, endTime: 2026-11-06T09:30:00Z, description: standup}\n  - startTime: \"2026-11-06T12:00:00Z\"\n  - end: 2026-11-06T13:00:00Z\n";
        let e = parse_entries(raw, off(1));
        assert_eq!(e.len(), 3, "the item without a start is skipped");
        assert_eq!(e[0].minutes(&at("2026-11-07T00:00:00Z")), 25);
        assert_eq!(e[1].description.as_deref(), Some("standup"));
        assert_eq!(e[1].minutes(&at("2026-11-07T00:00:00Z")), 30);
        assert!(e[2].end.is_none(), "a running TaskNotes entry");
        assert_eq!(e[2].minutes(&at("2026-11-06T12:10:00Z")), 10);
        let whole_field = "time_entries:\n  - start: 2026-11-06 10:00\n    end: 2026-11-06 10:45 # meeting\n";
        let e = parse_entries(whole_field, off(2));
        assert_eq!(e[0].start, at("2026-11-06T10:00:00+02:00"));
        assert_eq!(e[0].minutes(&at("2027-01-01T00:00:00Z")), 45);
    }

    #[test]
    fn a_quoted_description_keeps_its_commas_hashes_and_quotes() {
        let described = |raw: &str| parse_entries(raw, off(0)).first().and_then(|e| e.description.clone());
        assert_eq!(
            described("- start: 2026-11-06 10:00\n  description: \"call #12, then lunch\" # note").as_deref(),
            Some("call #12, then lunch")
        );
        assert_eq!(described("- {start: 2026-11-06T10:00:00Z, description: \"a, b: #c\"}").as_deref(), Some("a, b: #c"));
        assert_eq!(described("- {description: it's late, start: 2026-11-06T10:00:00Z}").as_deref(), Some("it's late"));
        assert_eq!(described("- start: 2026-11-06 10:00\n  description: 'it''s #1'").as_deref(), Some("it's #1"));
        for text in ["say \"hi\", then #leave", "C:\\new", "plain"] {
            let mut entry = session(at("2026-11-06T10:00:00Z"), at("2026-11-06T10:25:00Z"));
            entry.description = Some(text.to_owned());
            let raw = format!("- {}", entry_yaml(&entry, Style::Quire).replace('\n', "\n  "));
            assert_eq!(parse_entries(&raw, off(0)), vec![entry], "{raw}");
        }
    }

    #[test]
    fn whole_seconds_round_down_before_1970_too() {
        assert_eq!(trunc_seconds(&at("2026-11-06T10:00:00.9Z")), at("2026-11-06T10:00:00Z"));
        assert_eq!(trunc_seconds(&at("1969-12-31T23:59:58.9Z")), at("1969-12-31T23:59:58Z"));
    }

    #[test]
    fn writes_entries() {
        let e = session(at("2026-11-06T10:00:00+01:00"), at("2026-11-06T10:25:30+01:00"));
        assert_eq!(entry_yaml(&e, Style::Quire), "start: 2026-11-06T10:00:00+01:00\nend: 2026-11-06T10:25:30+01:00");
        assert_eq!(entry_yaml(&e, Style::TaskNotes), "startTime: 2026-11-06T10:00:00+01:00\nendTime: 2026-11-06T10:25:30+01:00");
        let back = parse_entries(&format!("- {}", entry_yaml(&e, Style::TaskNotes).replace('\n', "\n  ")), off(0));
        assert_eq!(back, vec![e]);
    }

    #[test]
    fn durations() {
        for (s, m) in [
            ("1h25m", 85),
            ("1h 25m", 85),
            ("25m", 25),
            ("2h", 120),
            ("1.5h", 90),
            ("90", 90),
            ("1:05", 65),
            ("PT1H25M", 85),
            ("pt45m", 45),
            ("2 hours 5 minutes", 125),
            ("30s", 1),
            ("1d", 1440),
        ] {
            assert_eq!(parse_duration(s), Some(m), "{s}");
        }
        for bad in ["", "soon", "1x", "h", "5h3", "1:75"] {
            assert_eq!(parse_duration(bad), None, "{bad}");
        }
        assert_eq!(format_duration(85), "1h25m");
        assert_eq!(format_duration(120), "2h");
        assert_eq!(format_duration(7), "7m");
        assert_eq!(format_clock(65), "01:05");
        assert_eq!(format_clock(3725), "1:02:05");
        assert_eq!(add_to_total(Some("1h"), 25), "1h25m");
        assert_eq!(add_to_total(Some("junk"), 5), "5m");
        assert_eq!(add_to_total(None, 0), "0m");
    }

    #[test]
    fn weekly_report_splits_at_midnight() {
        let monday = dates::ymd_opt(2026, 11, 2).unwrap();
        let a = [
            session(at("2026-11-02T23:30:00+01:00"), at("2026-11-03T00:45:00+01:00")),
            session(at("2026-11-08T10:00:00+01:00"), at("2026-11-08T10:10:00+01:00")),
            session(at("2026-11-09T10:00:00+01:00"), at("2026-11-09T11:00:00+01:00")),
        ];
        let b = [session(at("2026-11-04T09:00:00+01:00"), at("2026-11-04T11:00:00+01:00"))];
        let none: [TimeEntry; 0] = [];
        let r = week_report(
            [("A.md", "A", &a[..]), ("B.md", "B", &b[..]), ("C.md", "C", &none[..])],
            monday,
            &at("2026-11-10T00:00:00Z"),
            &tz(off(1)),
        );
        assert_eq!(r.rows.len(), 2);
        assert_eq!(r.rows[0].title, "B");
        assert_eq!(r.rows[1].days, [30, 45, 0, 0, 0, 0, 10]);
        assert_eq!(r.rows[1].total, 85);
        assert_eq!(r.days, [30, 45, 120, 0, 0, 0, 10]);
        assert_eq!(r.total, 205);
    }

    #[test]
    fn a_session_over_the_week_boundary_rounds_down_in_each_week() {
        let a = [session(at("2026-11-08T23:47:30+01:00"), at("2026-11-09T00:12:30+01:00"))];
        let this = week_report([("A.md", "A", &a[..])], dates::ymd_opt(2026, 11, 2).unwrap(), &at("2026-11-10T00:00:00Z"), &tz(off(1)));
        let next = week_report([("A.md", "A", &a[..])], dates::ymd_opt(2026, 11, 9).unwrap(), &at("2026-11-10T00:00:00Z"), &tz(off(1)));
        assert_eq!((this.total, next.total), (12, 12));
        assert_eq!(this.days[6], 12);
        assert_eq!(next.days[0], 12);
    }

    #[test]
    fn a_utc_entry_counts_on_the_day_it_was_where_the_person_is() {
        let monday = dates::ymd_opt(2026, 11, 2).unwrap();
        let a = [session(at("2026-11-03T01:00:00Z"), at("2026-11-03T02:00:00Z"))];
        let pacific = tz(-8 * 3600);
        let r = week_report([("A.md", "A", &a[..])], monday, &at("2026-11-10T00:00:00Z"), &pacific);
        assert_eq!(r.days, [60, 0, 0, 0, 0, 0, 0]);
        let r = week_report([("A.md", "A", &a[..])], monday, &at("2026-11-10T00:00:00Z"), &tz(0));
        assert_eq!(r.days, [0, 60, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn random_entries_read_back_and_add_up() {
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut rnd = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for _ in 0..5_000 {
            let offset = (rnd(27 * 4) as i32 - 12 * 4) * 900;
            let n = 1 + rnd(6) as usize;
            let mut entries = Vec::new();
            let base = at("2026-01-01T00:00:00Z").with_time_zone(tz(offset));
            for _ in 0..n {
                let start = dates::plus_seconds(&base, rnd(400 * 86_400) as i64).unwrap();
                let end = dates::plus_seconds(&start, rnd(3 * 86_400) as i64).unwrap();
                entries.push(session(start, end));
            }
            let style = if rnd(2) == 0 { Style::Quire } else { Style::TaskNotes };
            let mut raw = String::new();
            for e in &entries {
                let _ = writeln!(raw, "  - {}", entry_yaml(e, style).replace('\n', "\n    "));
            }
            let back = parse_entries(&raw, 0);
            assert_eq!(back, entries, "{raw}");
            let now = dates::plus_seconds(&base, 500 * 86_400).unwrap();
            for e in &entries {
                let parts = split_by_day(e, &now, &tz(offset));
                assert_eq!(parts.iter().map(|p| p.1).sum::<i64>(), e.seconds(&now), "the days add up to the session");
                assert!(parts.iter().all(|p| p.1 >= 0), "no day is negative");
                assert!(parts.windows(2).all(|w| w[0].0 < w[1].0), "days in order");
            }
            let total = total_minutes(&entries, &now);
            let sum: u32 = entries.iter().map(|e| e.minutes(&now)).sum();
            assert!(total >= sum && total <= sum + n as u32, "{total} vs {sum}");
            let monday = dates::plus_days(dates::ymd_opt(2026, 1, 5).unwrap(), 7 * rnd(55) as i64);
            let r = week_report([("t.md", "t", &entries[..])], monday, &now, &tz(offset));
            let rounding_of_seven_days = 7;
            assert!(r.total <= total + rounding_of_seven_days, "{} > {total}", r.total);
            let m = rnd(100_000) as u32;
            assert_eq!(parse_duration(&format_duration(m)), Some(m));
        }
    }
}
