//! Turns "yesterday", "20m", "last friday", "dec 24 14:00" into a moment.
//!
//! Everything is resolved in the machine's own time zone. A moment without a
//! year or a day means the most recent one that has already happened.

use jiff::civil::{Date, Time, Weekday};
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp, ToSpan, ZonedDateTime};

/// Parses a phrase. `Err` carries a sentence for the user.
pub fn parse(phrase: &str, now: &ZonedDateTime) -> Result<ZonedDateTime, String> {
    let lower = phrase.trim().to_lowercase().replace(',', " ");
    let mut words: Vec<&str> = lower.split_whitespace().collect();
    if words.first() == Some(&"since") {
        words.remove(0);
    }
    if words.is_empty() {
        return Err("no time given".into());
    }
    let found = absolute(&words, now)
        .or_else(|| ago(&words, now))
        .or_else(|| day_and_time(&words, now))
        .ok_or_else(|| format!("\"{}\" is not a time I understand", phrase.trim()))?;
    if found.timestamp() > now.timestamp() {
        return Err(format!(
            "{} is in the future",
            found.strftime("%Y-%m-%d %H:%M")
        ));
    }
    Ok(found)
}

/// `@1783664745`, `2026-12-24T14:00:00Z`, `2026-12-24T14:00`.
fn absolute(words: &[&str], now: &ZonedDateTime) -> Option<ZonedDateTime> {
    let [word] = words else { return None };
    if let Some(secs) = word.strip_prefix('@') {
        let ts = Timestamp::from_second(secs.parse().ok()?).ok()?;
        return Some(ts.to_zoned_datetime(now.time_zone().clone()));
    }
    let upper = word.to_uppercase();
    if !upper.contains('T') || !upper.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    if let Ok(ts) = upper.parse::<Timestamp>() {
        return Some(ts.to_zoned_datetime(now.time_zone().clone()));
    }
    let (day, clock) = upper.split_once('T')?;
    at(iso_date(day)?, clock_time(clock)?, now.time_zone())
}

/// `20m`, `1h30m`, `3 days ago`, `an hour ago`, `half an hour`, `a week`.
fn ago(words: &[&str], now: &ZonedDateTime) -> Option<ZonedDateTime> {
    let words = match words {
        [rest @ .., "ago"] => rest,
        ["last", "hour"] => &["1", "hour"],
        ["the", "last", rest @ ..] | ["last", rest @ ..] if rest.len() == 2 => rest,
        _ => words,
    };
    if matches!(words, ["half", "an", "hour"]) {
        return now.checked_sub(30.minutes()).ok();
    }
    // Break "1h30m" into "1 h 30 m".
    let mut parts: Vec<String> = Vec::new();
    for word in words {
        if matches!(*word, "and") {
            continue;
        }
        let mut digits = None;
        for c in word.chars() {
            let is_digit = c.is_ascii_digit();
            if digits != Some(is_digit) {
                parts.push(String::new());
                digits = Some(is_digit);
            }
            parts.last_mut()?.push(c);
        }
    }
    if parts.is_empty() || parts.len() % 2 != 0 {
        return None;
    }
    let mut span = Span::new();
    for pair in parts.chunks(2) {
        let n: i64 = match pair[0].as_str() {
            "a" | "an" | "one" => 1,
            "two" => 2,
            "three" => 3,
            digits => digits.parse().ok().filter(|n| *n <= 100_000)?,
        };
        span = match pair[1].as_str() {
            "s" | "sec" | "secs" | "second" | "seconds" => span.try_seconds(n),
            "m" | "min" | "mins" | "minute" | "minutes" => span.try_minutes(n),
            "h" | "hr" | "hrs" | "hour" | "hours" => span.try_hours(n),
            "d" | "day" | "days" => span.try_days(n),
            "w" | "wk" | "week" | "weeks" => span.try_weeks(n),
            "mo" | "month" | "months" => span.try_months(n),
            "y" | "yr" | "year" | "years" => span.try_years(n),
            _ => return None,
        }
        .ok()?;
    }
    now.checked_sub(span).ok()
}

/// A day, a clock time, or a day followed by a clock time.
fn day_and_time(words: &[&str], now: &ZonedDateTime) -> Option<ZonedDateTime> {
    let tz = now.time_zone();
    let words: Vec<&str> = words
        .iter()
        .copied()
        .filter(|w| !matches!(*w, "at" | "on" | "the"))
        .collect();
    let words = match words[..] {
        ["last", "night"] => vec!["yesterday", "night"],
        ["tonight"] => vec!["today", "night"],
        ["this", part] if part_of_day(part).is_some() => vec!["today", part],
        _ => words,
    };
    // Only a clock time: today, or yesterday when that hasn't come yet.
    if let Some(time) = clock(&words) {
        let today = at(now.date(), time, tz)?;
        if today.timestamp() <= now.timestamp() {
            return Some(today);
        }
        return at(now.date().yesterday().ok()?, time, tz);
    }
    // "14:00 yesterday" is "yesterday 14:00".
    for n in 1..words.len().min(3) {
        if clock(&words[..n]).is_some() && day_of(&words[n..], now).is_some() {
            let turned = [&words[n..], &words[..n]].concat();
            return day_and_time(&turned, now);
        }
    }
    for split in (1..=words.len()).rev() {
        let (day, rest) = words.split_at(split);
        let Some((date, yearless)) = day_of(day, now) else {
            continue;
        };
        let time = match rest {
            [] => None,
            [part] => Some(part_of_day(part).or_else(|| clock(rest))?),
            _ => Some(clock(rest)?),
        };
        let mut found = match time {
            Some(time) => at(date, time, tz)?,
            None => tz
                .to_zoned_datetime(date.at(0, 0, 0, 0))
                .ok()?
                .start_of_day()
                .ok()?,
        };
        // "dec 24" said in January means last December.
        if yearless && found.timestamp() > now.timestamp() {
            let last = date.checked_sub(1.year()).ok()?;
            found = at(last, time.unwrap_or(Time::midnight()), tz)?;
        }
        return Some(found);
    }
    None
}

/// "monday morning": from when it can have begun.
fn part_of_day(word: &str) -> Option<Time> {
    let hour = match word {
        "morning" => 0,
        "afternoon" => 12,
        "evening" | "night" => 18,
        _ => return None,
    };
    Time::new(hour, 0, 0, 0).ok()
}

fn at(date: Date, time: Time, tz: &TimeZone) -> Option<ZonedDateTime> {
    tz.to_zoned_datetime(date.to_datetime(time)).ok()
}

/// The date, and whether the user left the year out.
fn day_of(words: &[&str], now: &ZonedDateTime) -> Option<(Date, bool)> {
    let today = now.date();
    let back = |days: i64| today.checked_sub(days.days()).ok().map(|d| (d, false));
    match words {
        ["today"] | ["midnight"] => return back(0),
        ["yesterday"] => return back(1),
        ["day", "before", "yesterday"] => return back(2),
        ["last", "week"] => return back(7),
        ["this", "week"] => {
            return back(today.weekday().to_monday_zero_offset() as i64);
        }
        ["last", "month"] => return Some((today.checked_sub(1.month()).ok()?, false)),
        ["last", "year"] => return Some((today.checked_sub(1.year()).ok()?, false)),
        ["christmas"] | ["xmas"] => return Some((Date::new(today.year(), 12, 25).ok()?, true)),
        ["new", "year"] | ["new", "years"] => {
            return Some((Date::new(today.year(), 1, 1).ok()?, false));
        }
        _ => {}
    }
    let (strictly_before, name) = match words {
        ["last", name] => (true, *name),
        ["this", name] => (false, *name),
        [name] => (false, *name),
        _ => (false, ""),
    };
    if let Some(day) = weekday(name) {
        let mut days = (today.weekday().to_monday_zero_offset() as i64
            - day.to_monday_zero_offset() as i64)
            .rem_euclid(7);
        if strictly_before && days == 0 {
            days = 7;
        }
        return back(days);
    }
    if let [word] = words {
        if let Some(date) = iso_date(word) {
            return Some((date, false));
        }
        return dotted_date(word, today);
    }
    // "dec 24", "24 dec", "dec 24 2025", "24th december 2025"
    let (month, day, year) = match words {
        [a, b] => match month(a) {
            Some(m) => (m, *b, None),
            None => (month(b)?, *a, None),
        },
        [a, b, y] => {
            let year: i16 = y.parse().ok().filter(|y| (1970..=9998).contains(y))?;
            match month(a) {
                Some(m) => (m, *b, Some(year)),
                None => (month(b)?, *a, Some(year)),
            }
        }
        _ => return None,
    };
    let day: i8 = day
        .trim_end_matches(|c: char| c.is_ascii_alphabetic())
        .parse()
        .ok()?;
    // 29 February in a year that has none: go back until there is one.
    let first = year.unwrap_or(today.year());
    let date = (0..=if year.is_some() { 0 } else { 8 })
        .find_map(|back| Date::new(first - back, month, day).ok())?;
    Some((date, year.is_none()))
}

fn iso_date(word: &str) -> Option<Date> {
    let sep = if word.contains('/') { '/' } else { '-' };
    let parts: Vec<&str> = word.split(sep).collect();
    let [y, m, d] = parts[..] else { return None };
    if y.len() != 4 {
        return None;
    }
    Date::new(y.parse().ok()?, m.parse().ok()?, d.parse().ok()?).ok()
}

/// `24.12.2026`, `24.12.`: with dots the day always comes first. `12/24` can
/// only be December, `5/6` could be two days and isn't guessed.
fn dotted_date(word: &str, today: Date) -> Option<(Date, bool)> {
    let slashes = word.contains('/');
    let parts: Vec<&str> = word.split(if slashes { '/' } else { '.' }).collect();
    let (d, m, y) = match parts[..] {
        [a, b, ref rest @ ..] if slashes => {
            let (x, y): (u8, u8) = (a.parse().ok()?, b.parse().ok()?);
            let (d, m) = match (x > 12, y > 12) {
                (true, false) => (a, b),
                (false, true) => (b, a),
                _ => return None,
            };
            match rest {
                [] => (d, m, None),
                [year] if year.len() == 4 => (d, m, Some(year.parse().ok()?)),
                _ => return None,
            }
        }
        [d, m, ""] => (d, m, None),
        [d, m, y] if y.len() == 4 => (d, m, Some(y.parse().ok()?)),
        _ => return None,
    };
    let date = Date::new(y.unwrap_or(today.year()), m.parse().ok()?, d.parse().ok()?).ok()?;
    Some((date, y.is_none()))
}

fn clock(words: &[&str]) -> Option<Time> {
    match words {
        [w] => clock_time(w),
        [w, half @ ("am" | "pm")] => clock_time(&format!("{w}{half}")),
        _ => None,
    }
}

/// `14:00`, `14:00:05`, `9am`, `9:30pm`, `noon`, `lunch`.
fn clock_time(word: &str) -> Option<Time> {
    match word {
        "noon" | "midday" | "lunch" => return Time::new(12, 0, 0, 0).ok(),
        _ => {}
    }
    let (digits, half) = match (word.strip_suffix("am"), word.strip_suffix("pm")) {
        (Some(d), _) => (d, Some(0)),
        (_, Some(d)) => (d, Some(12)),
        _ => (word, None),
    };
    let mut parts = digits.split(':');
    let mut hour: i8 = parts.next()?.parse().ok().filter(|h| *h >= 0)?;
    let minute = parts.next();
    if minute.is_none() && half.is_none() {
        return None; // a bare "9" could be anything
    }
    let minute: i8 = minute.map_or(Some(0), |m| (m.len() == 2).then(|| m.parse().ok())?)?;
    let second: i8 = parts.next().map_or(Some(0), |s| s.parse().ok())?;
    if parts.next().is_some() {
        return None;
    }
    if let Some(add) = half {
        if !(1..=12).contains(&hour) {
            return None;
        }
        hour = hour % 12 + add;
    }
    Time::new(hour, minute, second, 0).ok()
}

fn weekday(word: &str) -> Option<Weekday> {
    Some(match word {
        "monday" | "mon" => Weekday::Monday,
        "tuesday" | "tue" | "tues" => Weekday::Tuesday,
        "wednesday" | "wed" => Weekday::Wednesday,
        "thursday" | "thu" | "thur" | "thurs" => Weekday::Thursday,
        "friday" | "fri" => Weekday::Friday,
        "saturday" | "sat" => Weekday::Saturday,
        "sunday" | "sun" => Weekday::Sunday,
        _ => return None,
    })
}

fn month(word: &str) -> Option<i8> {
    const NAMES: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    let word = word.trim_end_matches('.');
    if word.len() < 3 {
        return None;
    }
    let hit = NAMES
        .iter()
        .position(|n| n.starts_with(word) || (word == "sept" && *n == "september"))?;
    Some(hit as i8 + 1)
}

/// "Wednesday 00:00", "09:00 today", "Thursday, December 24, 14:00".
pub fn words(moment: &ZonedDateTime, now: &ZonedDateTime) -> String {
    let days = days_between(moment, now);
    if days == 0 {
        moment.strftime("%H:%M today").to_string()
    } else if days == 1 {
        moment.strftime("yesterday (%A) %H:%M").to_string()
    } else if days < 7 {
        moment.strftime("%A %H:%M").to_string()
    } else if moment.year() == now.year() {
        moment.strftime("%A, %B %-d, %H:%M").to_string()
    } else {
        moment.strftime("%B %-d %Y, %H:%M").to_string()
    }
}

/// The same moment inside a sentence: "today at 14:02", "on Wednesday at 14:02".
pub fn in_sentence(moment: &ZonedDateTime, now: &ZonedDateTime, with_clock: bool) -> String {
    let days = days_between(moment, now);
    let day = match days {
        0 => "today".to_string(),
        1 => "yesterday".to_string(),
        2..=6 => moment.strftime("on %A").to_string(),
        _ if moment.year() == now.year() => moment.strftime("on %B %-d").to_string(),
        _ => moment.strftime("on %B %-d %Y").to_string(),
    };
    if with_clock {
        format!("{day} at {}", moment.strftime("%H:%M"))
    } else {
        day
    }
}

pub fn days_between(moment: &ZonedDateTime, now: &ZonedDateTime) -> i64 {
    moment
        .date()
        .until(now.date())
        .map(|s| i64::from(s.get_days()))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> ZonedDateTime {
        // A Thursday.
        "2026-12-31T12:30:00-08:00[America/Los_Angeles]"
            .parse()
            .unwrap()
    }

    fn check(phrase: &str, want: &str) {
        let got = parse(phrase, &now()).map(|z| z.strftime("%Y-%m-%d %H:%M:%S").to_string());
        assert_eq!(got.as_deref(), Ok(want), "{phrase}");
    }

    #[test]
    fn phrases() {
        for (phrase, want) in [
            ("yesterday", "2026-12-30 00:00:00"),
            ("Yesterday 14:00", "2026-12-30 14:00:00"),
            ("yesterday at 2pm", "2026-12-30 14:00:00"),
            ("today", "2026-12-31 00:00:00"),
            ("this morning", "2026-12-31 00:00:00"),
            ("20m", "2026-12-31 12:10:00"),
            ("2h", "2026-12-31 10:30:00"),
            ("1h30m", "2026-12-31 11:00:00"),
            ("90 minutes ago", "2026-12-31 11:00:00"),
            ("an hour ago", "2026-12-31 11:30:00"),
            ("half an hour ago", "2026-12-31 12:00:00"),
            ("last hour", "2026-12-31 11:30:00"),
            ("last 3 days", "2026-12-28 12:30:00"),
            ("3d", "2026-12-28 12:30:00"),
            ("a week ago", "2026-12-24 12:30:00"),
            ("2 weeks", "2026-12-17 12:30:00"),
            ("1mo", "2026-11-30 12:30:00"),
            ("last week", "2026-12-24 00:00:00"),
            ("monday", "2026-12-28 00:00:00"),
            ("thursday", "2026-12-31 00:00:00"),
            ("last thursday", "2026-12-24 00:00:00"),
            ("last friday", "2026-12-25 00:00:00"),
            ("fri 9am", "2026-12-25 09:00:00"),
            ("9am", "2026-12-31 09:00:00"),
            ("9 am", "2026-12-31 09:00:00"),
            ("12am", "2026-12-31 00:00:00"),
            ("12pm", "2026-12-31 12:00:00"),
            ("23:15", "2026-12-30 23:15:00"),
            ("14:00 yesterday", "2026-12-30 14:00:00"),
            ("2 pm dec 24", "2026-12-24 14:00:00"),
            ("last night", "2026-12-30 18:00:00"),
            ("monday morning", "2026-12-28 00:00:00"),
            ("last friday evening", "2026-12-25 18:00:00"),
            ("24.12.", "2026-12-24 00:00:00"),
            ("24.12.2025 9:00", "2025-12-24 09:00:00"),
            ("12/24", "2026-12-24 00:00:00"),
            ("24/12/2025", "2025-12-24 00:00:00"),
            ("2026-12-24", "2026-12-24 00:00:00"),
            ("2026-12-24 14:00", "2026-12-24 14:00:00"),
            ("2026-12-24T14:00", "2026-12-24 14:00:00"),
            ("2026-12-24T22:00:00Z", "2026-12-24 14:00:00"),
            ("dec 24 14:00", "2026-12-24 14:00:00"),
            ("24 dec", "2026-12-24 00:00:00"),
            ("December 24th, 2025", "2025-12-24 00:00:00"),
            ("feb 29", "2024-02-29 00:00:00"),
            ("lunch", "2026-12-31 12:00:00"),
            ("christmas", "2026-12-25 00:00:00"),
            ("@1783664745", "2026-07-09 23:25:45"),
        ] {
            check(phrase, want);
        }
    }

    #[test]
    fn not_times() {
        for phrase in [
            "",
            "ffmpeg",
            "9",
            "5/6",
            "25:00",
            "13pm",
            "-3d",
            "0x20",
            "m",
            "3",
            "maybe",
            "node",
            "dec",
            "dec 45",
            "2026-13-01",
            "mo",
            "99999999999999999999d",
            "2027-01-01",
            "é5m",
        ] {
            assert!(parse(phrase, &now()).is_err(), "{phrase}");
        }
    }

    #[test]
    fn a_month_that_has_not_come_yet_is_last_years() {
        let january: ZonedDateTime = "2027-01-02T08:00:00+01:00[Europe/Paris]".parse().unwrap();
        let got = parse("dec 24", &january).unwrap();
        assert_eq!(got.strftime("%F").to_string(), "2026-12-24");
        let got = parse("christmas", &january).unwrap();
        assert_eq!(got.strftime("%F").to_string(), "2026-12-25");
    }

    #[test]
    fn days_follow_the_calendar_over_a_clock_change() {
        // Clocks went back on 2026-11-01 in Los Angeles.
        let after: ZonedDateTime = "2026-11-02T10:00:00-08:00[America/Los_Angeles]"
            .parse()
            .unwrap();
        let got = parse("2d", &after).unwrap();
        assert_eq!(got.strftime("%F %H:%M").to_string(), "2026-10-31 10:00");
        // Midnight doesn't exist on this day in Santiago.
        let chile: ZonedDateTime = "2026-09-06T10:00:00-03:00[America/Santiago]"
            .parse()
            .unwrap();
        let got = parse("today", &chile).unwrap();
        assert_eq!(got.strftime("%F %H:%M").to_string(), "2026-09-06 01:00");
    }

    #[test]
    fn said_back_in_words() {
        let now = now();
        let say = |p: &str| words(&parse(p, &now).unwrap(), &now);
        assert_eq!(say("9am"), "09:00 today");
        assert_eq!(say("yesterday"), "yesterday (Wednesday) 00:00");
        assert_eq!(say("monday"), "Monday 00:00");
        assert_eq!(say("dec 20 14:00"), "Sunday, December 20, 14:00");
        assert_eq!(say("2025-12-24"), "December 24 2025, 00:00");
    }

    #[test]
    fn random_input_never_panics() {
        let mut seed = 7u64;
        let bits = [
            "last",
            "3",
            "d",
            "monday",
            "at",
            "9",
            "am",
            ":",
            "-",
            "dec",
            "2026",
            "ago",
            "a",
            "é",
            " ",
            "T",
            "@",
            "99999999999",
            "week",
            "the",
        ];
        for _ in 0..20_000 {
            let mut phrase = String::new();
            for _ in 0..(crate::rng(&mut seed) % 6) {
                phrase.push_str(bits[(crate::rng(&mut seed) % bits.len() as u64) as usize]);
                if crate::rng(&mut seed) % 2 == 0 {
                    phrase.push(' ');
                }
            }
            let _ = parse(&phrase, &now());
        }
    }
}
