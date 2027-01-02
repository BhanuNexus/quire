// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fmt::Write as _;

use quire_base::dates::{self, Date, Weekday, from_monday, plus_days, ymd_opt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub freq: Freq,
    pub interval: u32,
    pub by_day: Vec<(Option<i8>, Weekday)>,
    pub by_month_day: Vec<i8>,
    pub by_month: Vec<u8>,
    pub until: Option<Date>,
    pub when_done: bool,
}

impl Rule {
    pub const fn new(freq: Freq) -> Self {
        Self { freq, interval: 1, by_day: Vec::new(), by_month_day: Vec::new(), by_month: Vec::new(), until: None, when_done: false }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecurError {
    Unsupported(String),
}

impl std::fmt::Display for RecurError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(t) => write!(f, "can't read the repeat rule “{t}” (try “every week on Monday” or “every month on the 1st”)"),
        }
    }
}

impl std::error::Error for RecurError {}

const WEEKDAYS: [Weekday; 7] =
    [Weekday::Monday, Weekday::Tuesday, Weekday::Wednesday, Weekday::Thursday, Weekday::Friday, Weekday::Saturday, Weekday::Sunday];
const RFC_5545_CODES: [&str; 7] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
const PERIODS_SEARCHED: i64 = 1000;
const MONTHS: [&str; 12] =
    ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];

fn weekday_word(w: &str) -> Option<Weekday> {
    let w = w.trim_end_matches(['s', '.', ',']).to_ascii_lowercase();
    let full = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
    full.iter()
        .position(|f| w.len() >= 2 && (f.starts_with(&w) || (w == "weds" && *f == "wednesday") || (w == "thur" && *f == "thursday")))
        .map(|i| WEEKDAYS[i])
}

fn month_word(w: &str) -> Option<u8> {
    let w = w.trim_end_matches(['.', ',']).to_ascii_lowercase();
    MONTHS.iter().position(|m| w.len() >= 3 && m.starts_with(&w)).map(|i| i as u8 + 1)
}

fn ordinal_word(w: &str) -> Option<i8> {
    let w = w.trim_end_matches([',', '.']).to_ascii_lowercase();
    match w.as_str() {
        "first" => return Some(1),
        "second" => return Some(2),
        "third" => return Some(3),
        "fourth" => return Some(4),
        "fifth" => return Some(5),
        "last" => return Some(-1),
        _ => {}
    }
    let digits: String = w.chars().take_while(char::is_ascii_digit).collect();
    let suffix = &w[digits.len()..];
    if digits.is_empty() || !matches!(suffix.as_bytes(), b"" | b"st" | [b'n', b'd'] | b"rd" | b"th") {
        return None;
    }
    digits.parse::<i8>().ok().filter(|n| (1..=31).contains(n))
}

fn unsupported(text: &str) -> RecurError {
    RecurError::Unsupported(text.trim().to_string())
}

pub fn parse(text: &str) -> Result<Rule, RecurError> {
    let t = text.trim();
    if without_rrule_prefix(t).is_some() || t.to_ascii_uppercase().starts_with("FREQ=") {
        return parse_rrule(t);
    }
    parse_natural(t)
}

fn without_rrule_prefix(text: &str) -> Option<&str> {
    let (prefix, body) = text.split_at_checked("RRULE:".len())?;
    prefix.eq_ignore_ascii_case("RRULE:").then_some(body)
}

fn parse_natural(text: &str) -> Result<Rule, RecurError> {
    let lower = text.to_ascii_lowercase().replace(',', " , ");
    let words: Vec<&str> = lower.split_whitespace().collect();
    let mut i = 0;
    let err = || unsupported(text);
    if words.first() != Some(&"every") {
        return Err(err());
    }
    i += 1;
    let mut rule;
    let mut interval = 1;
    if let Some(n) = words.get(i).and_then(|w| w.parse::<u32>().ok()) {
        if n == 0 {
            return Err(err());
        }
        interval = n;
        i += 1;
    } else if words.get(i) == Some(&"other") {
        interval = 2;
        i += 1;
    }
    let unit = *words.get(i).ok_or_else(err)?;
    i += 1;
    match unit {
        "day" | "days" => rule = Rule::new(Freq::Daily),
        "week" | "weeks" => rule = Rule::new(Freq::Weekly),
        "month" | "months" => rule = Rule::new(Freq::Monthly),
        "year" | "years" => rule = Rule::new(Freq::Yearly),
        "weekday" | "weekdays" if interval == 1 => {
            rule = Rule::new(Freq::Weekly);
            rule.by_day = WEEKDAYS[..5].iter().map(|d| (None, *d)).collect();
        }
        "weekend" | "weekends" if interval == 1 => {
            rule = Rule::new(Freq::Weekly);
            rule.by_day = vec![(None, Weekday::Saturday), (None, Weekday::Sunday)];
        }
        w if weekday_word(w).is_some() => {
            rule = Rule::new(Freq::Weekly);
            i -= 1;
            rule.by_day = weekday_list(&words, &mut i);
        }
        w if month_word(w).is_some() && interval == 1 => {
            rule = Rule::new(Freq::Yearly);
            i -= 1;
            rule.by_month = month_list(&words, &mut i);
        }
        _ => return Err(err()),
    }
    rule.interval = interval;
    while i < words.len() {
        match words[i] {
            "on" => {
                i += 1;
                if words.get(i) == Some(&"the") {
                    i += 1;
                    on_the(&mut rule, &words, &mut i).ok_or_else(err)?;
                } else {
                    let days = weekday_list(&words, &mut i);
                    if days.is_empty() || matches!(rule.freq, Freq::Monthly | Freq::Yearly) && rule.by_day.iter().any(|d| d.0.is_some()) {
                        return Err(err());
                    }
                    rule.by_day.extend(days);
                }
            }
            "in" => {
                i += 1;
                let months = month_list(&words, &mut i);
                if months.is_empty() || rule.freq == Freq::Weekly {
                    return Err(err());
                }
                rule.by_month.extend(months);
            }
            "until" => {
                i += 1;
                let d = words.get(i).and_then(|w| dates::parse_ymd(w)).ok_or_else(err)?;
                rule.until = Some(d);
                i += 1;
            }
            "when" if words.get(i + 1) == Some(&"done") => {
                rule.when_done = true;
                i += 2;
            }
            "," | "and" => i += 1,
            _ => return Err(err()),
        }
    }
    if rule.freq == Freq::Daily && rule.by_day.iter().any(|d| d.0.is_some()) {
        return Err(err());
    }
    if rule.freq == Freq::Weekly && (!rule.by_month_day.is_empty() || rule.by_day.iter().any(|d| d.0.is_some())) {
        return Err(err());
    }
    rule.by_day.dedup();
    rule.by_month_day.dedup();
    rule.by_month.dedup();
    Ok(rule)
}

fn on_the(rule: &mut Rule, words: &[&str], i: &mut usize) -> Option<()> {
    let mut any = false;
    while let Some(w) = words.get(*i) {
        if matches!(*w, "," | "and" | "the") {
            *i += 1;
            continue;
        }
        let Some(n) = ordinal_word(w) else { break };
        *i += 1;
        match words.get(*i).copied() {
            Some(d) if weekday_word(d).is_some() => {
                if !matches!(rule.freq, Freq::Monthly | Freq::Yearly) || n > 5 {
                    return None;
                }
                rule.by_day.push((Some(n), weekday_word(d)?));
                *i += 1;
            }
            Some("day") => {
                if rule.freq == Freq::Weekly || rule.freq == Freq::Daily {
                    return None;
                }
                rule.by_month_day.push(n);
                *i += 1;
            }
            _ => {
                if rule.freq == Freq::Weekly || rule.freq == Freq::Daily {
                    return None;
                }
                rule.by_month_day.push(n);
            }
        }
        any = true;
    }
    any.then_some(())
}

fn weekday_list(words: &[&str], i: &mut usize) -> Vec<(Option<i8>, Weekday)> {
    let mut out = Vec::new();
    while let Some(w) = words.get(*i) {
        if matches!(*w, "," | "and") {
            *i += 1;
            continue;
        }
        let Some(d) = weekday_word(w) else { break };
        out.push((None, d));
        *i += 1;
    }
    out
}

fn month_list(words: &[&str], i: &mut usize) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(w) = words.get(*i) {
        if matches!(*w, "," | "and") {
            *i += 1;
            continue;
        }
        let Some(m) = month_word(w) else { break };
        out.push(m);
        *i += 1;
    }
    out
}

fn parse_rrule(text: &str) -> Result<Rule, RecurError> {
    let err = || unsupported(text);
    let body = without_rrule_prefix(text.trim()).unwrap_or_else(|| text.trim());
    let mut rule: Option<Rule> = None;
    let mut parts = Vec::new();
    for part in body.split(';').filter(|p| !p.trim().is_empty()) {
        let (k, v) = part.split_once('=').ok_or_else(err)?;
        let (k, v) = (k.trim().to_ascii_uppercase(), v.trim().to_ascii_uppercase());
        if k == "FREQ" {
            rule = Some(Rule::new(match v.as_str() {
                "DAILY" => Freq::Daily,
                "WEEKLY" => Freq::Weekly,
                "MONTHLY" => Freq::Monthly,
                "YEARLY" => Freq::Yearly,
                _ => return Err(err()),
            }));
        } else {
            parts.push((k, v));
        }
    }
    let mut rule = rule.ok_or_else(err)?;
    for (k, v) in parts {
        match k.as_str() {
            "INTERVAL" => rule.interval = v.parse().ok().filter(|n| *n > 0).ok_or_else(err)?,
            "BYDAY" => {
                for d in v.split(',') {
                    let d = d.trim();
                    let (n, code) = d.len().checked_sub("MO".len()).and_then(|at| d.split_at_checked(at)).ok_or_else(err)?;
                    let wd = match code {
                        "MO" => Weekday::Monday,
                        "TU" => Weekday::Tuesday,
                        "WE" => Weekday::Wednesday,
                        "TH" => Weekday::Thursday,
                        "FR" => Weekday::Friday,
                        "SA" => Weekday::Saturday,
                        "SU" => Weekday::Sunday,
                        _ => return Err(err()),
                    };
                    let ord = if n.is_empty() {
                        None
                    } else {
                        Some(n.trim_start_matches('+').parse::<i8>().ok().filter(|n| *n != 0 && n.abs() <= 53).ok_or_else(err)?)
                    };
                    rule.by_day.push((ord, wd));
                }
            }
            "BYMONTHDAY" => {
                for d in v.split(',') {
                    rule.by_month_day.push(d.trim().parse::<i8>().ok().filter(|n| *n != 0 && n.abs() <= 31).ok_or_else(err)?);
                }
            }
            "BYMONTH" => {
                for m in v.split(',') {
                    rule.by_month.push(m.trim().parse::<u8>().ok().filter(|n| (1..=12).contains(n)).ok_or_else(err)?);
                }
            }
            "UNTIL" => {
                let d = v.get(..8).and_then(|d| dates::parse_date(d, "%Y%m%d").ok()).ok_or_else(err)?;
                rule.until = Some(d);
            }
            "WKST" if v == "MO" => {}
            _ => return Err(err()),
        }
    }
    if rule.by_day.iter().any(|d| d.0.is_some()) && matches!(rule.freq, Freq::Daily | Freq::Weekly) {
        return Err(err());
    }
    if rule.freq == Freq::Weekly && !rule.by_month_day.is_empty() {
        return Err(err());
    }
    Ok(rule)
}

impl Rule {
    pub fn to_rrule(&self) -> String {
        let mut s = format!(
            "RRULE:FREQ={}",
            match self.freq {
                Freq::Daily => "DAILY",
                Freq::Weekly => "WEEKLY",
                Freq::Monthly => "MONTHLY",
                Freq::Yearly => "YEARLY",
            }
        );
        if self.interval > 1 {
            let _ = write!(s, ";INTERVAL={}", self.interval);
        }
        if !self.by_month.is_empty() {
            let v: Vec<String> = self.by_month.iter().map(u8::to_string).collect();
            let _ = write!(s, ";BYMONTH={}", v.join(","));
        }
        if !self.by_month_day.is_empty() {
            let v: Vec<String> = self.by_month_day.iter().map(i8::to_string).collect();
            let _ = write!(s, ";BYMONTHDAY={}", v.join(","));
        }
        if !self.by_day.is_empty() {
            let v: Vec<String> = self
                .by_day
                .iter()
                .map(|(n, d)| {
                    format!("{}{}", n.map_or_default(|n| n.to_string()), RFC_5545_CODES[usize::try_from(from_monday(*d)).unwrap_or(0)])
                })
                .collect();
            let _ = write!(s, ";BYDAY={}", v.join(","));
        }
        if let Some(u) = self.until {
            let _ = write!(s, ";UNTIL={}", dates::fmt("%Y%m%d", &dates::Moment::date(u)));
        }
        s
    }
}

fn days_in_month(y: i32, m: u32) -> u32 {
    ymd_opt(y, m, 1).map_or(28, |d| u32::try_from(d.days_in_month()).unwrap_or(28))
}

fn year(d: Date) -> i32 {
    i32::from(d.year())
}

fn month(d: Date) -> u32 {
    u32::try_from(d.month()).unwrap_or(1)
}

fn day(d: Date) -> u32 {
    u32::try_from(d.day()).unwrap_or(1)
}

fn month_day(y: i32, m: u32, md: i8) -> Option<Date> {
    let n = days_in_month(y, m) as i32;
    let d = if md < 0 { n + 1 + i32::from(md) } else { i32::from(md) };
    (1..=n).contains(&d).then(|| ymd_opt(y, m, d as u32)).flatten()
}

fn weekdays_in(from: Date, to: Date, ord: Option<i8>, wd: Weekday) -> Vec<Date> {
    let shift = (7 + from_monday(wd) - from_monday(from.weekday())) % 7;
    let mut all = Vec::new();
    let mut d = plus_days(from, shift);
    while d <= to {
        all.push(d);
        let Some(next) = dates::add_days(d, 7) else { break };
        d = next;
    }
    match ord {
        None => all,
        Some(n) if n > 0 => all.get(n as usize - 1).copied().into_iter().collect(),
        Some(n) => all.len().checked_sub((-n) as usize).and_then(|i| all.get(i)).copied().into_iter().collect(),
    }
}

fn is_nth(d: Date, ord: Option<i8>, wd: Weekday, in_year: bool) -> bool {
    if d.weekday() != wd {
        return false;
    }
    let Some(n) = ord else { return true };
    let (from, to) =
        if in_year { (Some(d.first_of_year()), Some(d.last_of_year())) } else { (Some(d.first_of_month()), Some(d.last_of_month())) };
    let (Some(from), Some(to)) = (from, to) else { return false };
    weekdays_in(from, to, Some(n), wd).first() == Some(&d)
}

fn in_month(rule: &Rule, base: Date, y: i32, m: u32) -> Vec<Date> {
    let in_year = rule.freq == Freq::Yearly && rule.by_month.is_empty();
    let (Some(first), Some(last)) = (ymd_opt(y, m, 1), month_day(y, m, -1)) else { return Vec::new() };
    if !rule.by_month_day.is_empty() {
        rule.by_month_day
            .iter()
            .filter_map(|md| month_day(y, m, *md))
            .filter(|d| rule.by_day.is_empty() || rule.by_day.iter().any(|(o, w)| is_nth(*d, *o, *w, in_year)))
            .collect()
    } else if !rule.by_day.is_empty() {
        rule.by_day.iter().flat_map(|(o, w)| weekdays_in(first, last, *o, *w)).collect()
    } else {
        ymd_opt(y, m, day(base)).into_iter().collect()
    }
}

fn period_dates(rule: &Rule, base: Date, start: Date) -> Vec<Date> {
    let month_ok = |d: &Date| rule.by_month.is_empty() || rule.by_month.contains(&(d.month() as u8));
    let mut v: Vec<Date> = match rule.freq {
        Freq::Daily => {
            let d = start;
            let ok = month_ok(&d)
                && (rule.by_month_day.is_empty() || rule.by_month_day.iter().any(|md| month_day(year(d), month(d), *md) == Some(d)))
                && (rule.by_day.is_empty() || rule.by_day.iter().any(|(_, w)| *w == d.weekday()));
            if ok { vec![d] } else { Vec::new() }
        }
        Freq::Weekly => {
            let days: Vec<Weekday> = if rule.by_day.is_empty() { vec![base.weekday()] } else { rule.by_day.iter().map(|d| d.1).collect() };
            (0..7).map(|k| plus_days(start, k)).filter(|d| days.contains(&d.weekday()) && month_ok(d)).collect()
        }
        Freq::Monthly => {
            if month_ok(&start) {
                in_month(rule, base, year(start), month(start))
            } else {
                Vec::new()
            }
        }
        Freq::Yearly => {
            let y = year(start);
            if !rule.by_month.is_empty() {
                rule.by_month.iter().flat_map(|m| in_month(rule, base, y, u32::from(*m))).collect()
            } else if !rule.by_month_day.is_empty() {
                (1..=12).flat_map(|m| in_month(rule, base, y, m)).collect()
            } else if !rule.by_day.is_empty() {
                let (Some(from), Some(to)) = (ymd_opt(y, 1, 1), ymd_opt(y, 12, 31)) else {
                    return Vec::new();
                };
                rule.by_day.iter().flat_map(|(o, w)| weekdays_in(from, to, *o, *w)).collect()
            } else {
                ymd_opt(y, month(base), day(base)).into_iter().collect()
            }
        }
    };
    v.sort();
    v.dedup();
    v
}

fn period_start(rule: &Rule, base: Date, k: i64) -> Option<Date> {
    let step = k * i64::from(rule.interval);
    match rule.freq {
        Freq::Daily => dates::add_days(base, step),
        Freq::Weekly => {
            let monday = dates::add_days(base, -from_monday(base.weekday()))?;
            dates::add_days(monday, step.checked_mul(7)?)
        }
        Freq::Monthly => {
            let months = i64::from(base.year()) * 12 + i64::from(base.month() - 1) + step;
            ymd_opt(i32::try_from(months.div_euclid(12)).ok()?, months.rem_euclid(12) as u32 + 1, 1)
        }
        Freq::Yearly => ymd_opt(i32::try_from(i64::from(base.year()) + step).ok()?, 1, 1),
    }
}

pub fn next_occurrence(rule: &Rule, base: Date) -> Option<Date> {
    for k in 0..PERIODS_SEARCHED {
        let start = period_start(rule, base, k)?;
        if rule.until.is_some_and(|u| start > u) {
            return None;
        }
        if let Some(d) = period_dates(rule, base, start).into_iter().find(|d| *d > base) {
            return rule.until.is_none_or(|u| d <= u).then_some(d);
        }
    }
    None
}

pub fn hint(rule: &Rule, base: Date) -> Option<&'static str> {
    (rule.freq == Freq::Monthly && rule.by_month_day.is_empty() && rule.by_day.is_empty() && base.day() > 28)
        .then_some("Months without this day are skipped; “every month on the last day” repeats at each month's end.")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Date {
        dates::parse_ymd(s).unwrap()
    }

    fn next(rule: &str, base: &str) -> Option<String> {
        next_occurrence(&parse(rule).unwrap(), d(base)).map(|d| d.to_string())
    }

    #[test]
    fn a_rule_in_another_script_is_refused_without_a_panic() {
        for text in ["každý týden", "abcdeé", "FREQ=WEEKLY;BYDAY=é€", "RRULE:FREQ=WEEKLY;BYDAY=€", "毎週"] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn natural_language() {
        assert_eq!(next("every day", "2026-11-02").as_deref(), Some("2026-11-03"));
        assert_eq!(next("every 3 days", "2026-11-30").as_deref(), Some("2026-12-03"));
        assert_eq!(next("every week", "2026-11-02").as_deref(), Some("2026-11-09"));
        assert_eq!(next("every 2 weeks on Mon, Thu", "2026-11-02").as_deref(), Some("2026-11-05"));
        assert_eq!(next("every 2 weeks on Mon, Thu", "2026-11-05").as_deref(), Some("2026-11-16"));
        assert_eq!(next("every weekday", "2026-11-06").as_deref(), Some("2026-11-09"));
        assert_eq!(next("every weekend", "2026-11-02").as_deref(), Some("2026-11-07"));
        assert_eq!(next("every Tuesday and Friday", "2026-11-04").as_deref(), Some("2026-11-06"));
        assert_eq!(next("every month on the 1st", "2026-12-01").as_deref(), Some("2027-01-01"));
        assert_eq!(next("every month on the 1st and 15th", "2026-12-01").as_deref(), Some("2026-12-15"));
        assert_eq!(next("every month on the last day", "2027-01-31").as_deref(), Some("2027-02-28"));
        assert_eq!(next("every month on the last", "2027-01-31").as_deref(), Some("2027-02-28"));
        assert_eq!(next("every month on the 2nd Tuesday", "2026-11-10").as_deref(), Some("2026-12-08"));
        assert_eq!(next("every month on the last Friday", "2026-11-02").as_deref(), Some("2026-11-27"));
        assert_eq!(next("every year", "2028-02-29").as_deref(), Some("2032-02-29"));
        assert_eq!(next("every year in March on the 15th", "2026-11-02").as_deref(), Some("2027-03-15"));
        assert_eq!(next("every January", "2026-11-02").as_deref(), Some("2027-01-02"));
        assert_eq!(next("every other week", "2026-11-02").as_deref(), Some("2026-11-16"));
        assert_eq!(next("every day until 2026-11-03", "2026-11-03"), None);
        let r = parse("every week when done").unwrap();
        assert!(r.when_done);
        for bad in [
            "every",
            "each day",
            "every 0 days",
            "every week on the 1st",
            "every day on the 2nd Monday",
            "every month on the 40th",
            "every fortnight",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn weekdays_with_and_without_ordinals_combine() {
        let fridays_and_the_second_to_last_wednesday = parse("RRULE:FREQ=YEARLY;BYDAY=FR,-2WE").unwrap();
        let r = fridays_and_the_second_to_last_wednesday;
        assert_eq!(next_occurrence(&r, d("2009-08-25")), Some(d("2009-08-28")));
        assert_eq!(next_occurrence(&r, d("2009-12-19")), Some(d("2009-12-23")));
        let r = parse("every month on the 2nd Wednesday").map(|mut r| {
            r.by_day.push((None, Weekday::Friday));
            r
        });
        assert_eq!(next_occurrence(&r.unwrap(), d("2026-11-06")), Some(d("2026-11-11")));
    }

    #[test]
    fn invalid_dates_are_skipped() {
        assert_eq!(next("every month", "2027-01-31").as_deref(), Some("2027-03-31"));
        assert!(hint(&parse("every month").unwrap(), d("2027-01-31")).is_some());
        assert!(hint(&parse("every month").unwrap(), d("2027-01-15")).is_none());
    }

    #[test]
    fn rrule_text() {
        let r = parse("RRULE:FREQ=MONTHLY;INTERVAL=2;BYDAY=-1FR;UNTIL=20271231T000000Z").unwrap();
        assert_eq!(
            (r.freq, r.interval, r.by_day.clone(), r.until),
            (Freq::Monthly, 2, vec![(Some(-1), Weekday::Friday)], Some(d("2027-12-31")))
        );
        assert_eq!(r.to_rrule(), "RRULE:FREQ=MONTHLY;INTERVAL=2;BYDAY=-1FR;UNTIL=20271231");
        assert_eq!(parse(&r.to_rrule()).unwrap(), r);
        assert!(parse("RRULE:FREQ=DAILY;COUNT=3").is_err());
        assert!(parse("RRULE:FREQ=WEEKLY;BYDAY=2MO").is_err());
        assert!(parse("FREQ=HOURLY").is_err());
    }

    #[test]
    fn matches_rrule_on_random_rules() {
        use chrono::Datelike as _;
        use rrule::{RRuleSet, Tz};
        let to_date = |d: Date| chrono::NaiveDate::from_ymd_opt(year(d), month(d), day(d)).unwrap();
        let from_date = |d: chrono::NaiveDate| ymd_opt(d.year(), d.month(), d.day()).unwrap();
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut rnd = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let (mut compared, mut none) = (0, 0);
        for _ in 0..10_000 {
            let freq = [Freq::Daily, Freq::Weekly, Freq::Monthly, Freq::Yearly][rnd(4) as usize];
            let mut r = Rule::new(freq);
            r.interval = [1, 1, 1, 2, 3, 4][rnd(6) as usize];
            let every_weekday_has_an_ordinal = matches!(freq, Freq::Monthly | Freq::Yearly) && rnd(2) == 0;
            if rnd(2) == 0 {
                for _ in 0..=rnd(3) {
                    let ord = every_weekday_has_an_ordinal.then(|| [1, 2, 3, 4, -1, -2][rnd(6) as usize]);
                    let wd = WEEKDAYS[rnd(7) as usize];
                    if !r.by_day.iter().any(|x| x.1 == wd) {
                        r.by_day.push((ord, wd));
                    }
                }
            }
            if freq != Freq::Weekly && rnd(3) == 0 {
                for _ in 0..=rnd(2) {
                    let md = [1, 2, 13, 15, 28, 29, 30, 31, -1, -2][rnd(10) as usize];
                    if !r.by_month_day.contains(&md) {
                        r.by_month_day.push(md);
                    }
                }
            }
            if rnd(4) == 0 {
                for _ in 0..=rnd(2) {
                    let m = 1 + rnd(12) as u8;
                    if !r.by_month.contains(&m) {
                        r.by_month.push(m);
                    }
                }
            }
            let base = plus_days(ymd_opt(1995 + rnd(60) as i32, 1, 1).unwrap(), rnd(366) as i64);
            if rnd(5) == 0 {
                r.until = Some(plus_days(base, rnd(800) as i64));
            }
            let ours = next_occurrence(&r, base);
            let mut rr = r.to_rrule();
            if let Some(u) = r.until {
                let u = dates::fmt("%Y%m%d", &dates::Moment::date(u));
                rr = rr.replace(&format!("UNTIL={u}"), &format!("UNTIL={u}T000000Z"));
            }
            let text = format!("DTSTART:{}T000000Z\n{rr}", dates::fmt("%Y%m%d", &dates::Moment::date(base)));
            let set: RRuleSet = text.parse().unwrap_or_else(|e| panic!("{text}: {e}"));
            let after = chrono::TimeZone::from_utc_datetime(&Tz::UTC, &to_date(plus_days(base, 1)).and_hms_opt(0, 0, 0).unwrap());
            let horizon = period_start(&r, base, PERIODS_SEARCHED)
                .map(|h| chrono::TimeZone::from_utc_datetime(&Tz::UTC, &to_date(h).and_hms_opt(0, 0, 0).unwrap()));
            let mut set = set.after(after);
            if let Some(h) = horizon {
                set = set.before(h);
            }
            let theirs = set.all(1).dates.first().map(|t| from_date(t.date_naive()));
            assert_eq!(ours, theirs, "{} from {base}", text.replace('\n', " "));
            if ours.is_some() {
                compared += 1;
            } else {
                none += 1;
            }
        }
        assert!(compared > 9_000, "{compared} compared, {none} without a next date");
    }
}
