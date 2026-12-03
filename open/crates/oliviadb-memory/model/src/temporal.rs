// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Time in text and in questions (English), for recall.
//!
//! * [`mentioned`]: the days a text speaks of, relative to the day it was written
//!   ("yesterday", "last Tuesday", "two weeks ago", "on the 14th", "on March 3rd"), as
//!   day ranges. An episode is found by a time window when it was written in it or speaks
//!   of a day in it.
//! * [`parse_query`]: the time windows a question asks about, relative to the day it is
//!   asked ("about two weeks ago", "in March", "last month", "yesterday"), and its parts
//!   when it compares events ("which happened first, A or B", "between A and B", "first
//!   after A"): each part is searched on its own, so every event it needs is a candidate.
//!
//! Days are counted from 1970-01-01 (UTC). Nothing here guesses beyond the phrases listed:
//! a text with none of them speaks of its own day only.

const MONTHS: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
const WEEKDAYS: [&str; 7] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
const NUMBERS: [&str; 21] = [
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
    "twenty",
];

pub fn day_of_ms(ms: u64) -> i64 {
    (ms / 86_400_000) as i64
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Monday = 0.
fn weekday(day: i64) -> i64 {
    (day + 3).rem_euclid(7)
}

fn month_range(y: i64, m: i64) -> (i64, i64) {
    let start = days_from_civil(y, m, 1);
    let next = if m == 12 { days_from_civil(y + 1, 1, 1) } else { days_from_civil(y, m + 1, 1) };
    (start, next - 1)
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect()
}

fn number(w: &str) -> Option<i64> {
    if let Ok(n) = w.parse::<i64>() {
        return (0..=400).contains(&n).then_some(n);
    }
    match w {
        "a" | "an" => Some(1),
        "couple" => Some(2),
        "few" => Some(3),
        _ => NUMBERS.iter().position(|x| *x == w).map(|i| i as i64),
    }
}

/// The day of month of an ordinal word ("14th", "3rd").
fn day_ordinal(w: &str) -> Option<i64> {
    let n: String = w.chars().take_while(|c| c.is_ascii_digit()).collect();
    let rest = &w[n.len()..];
    let d: i64 = n.parse().ok()?;
    (["st", "nd", "rd", "th"].contains(&rest) && (1..=31).contains(&d)).then_some(d)
}

/// The most recent day before `base` (strictly) that is weekday `wd`.
fn last_weekday(base: i64, wd: i64) -> i64 {
    let diff = (weekday(base) - wd).rem_euclid(7);
    base - if diff == 0 { 7 } else { diff }
}

/// Day ranges (inclusive) a text speaks of, written on day `base`.
pub fn mentioned(text: &str, base: i64) -> Vec<(i64, i64)> {
    let w = words(text);
    let mut out = vec![];
    let at = |i: usize| w.get(i).map(String::as_str).unwrap_or("");
    for i in 0..w.len() {
        match at(i) {
            "today" | "tonight" => out.push((base, base)),
            "this" if matches!(at(i + 1), "morning" | "afternoon" | "evening") => out.push((base, base)),
            "yesterday" => out.push((base - 1, base - 1)),
            "last" if at(i + 1) == "night" => out.push((base - 1, base - 1)),
            "last" | "past" if WEEKDAYS.contains(&at(i + 1)) => {
                let wd = WEEKDAYS.iter().position(|x| *x == at(i + 1)).unwrap() as i64;
                let d = last_weekday(base, wd);
                out.push((d, d));
            }
            "on" if WEEKDAYS.contains(&at(i + 1)) => {
                let wd = WEEKDAYS.iter().position(|x| *x == at(i + 1)).unwrap() as i64;
                let d = last_weekday(base, wd);
                out.push((d, d));
            }
            "last" if at(i + 1) == "week" => out.push((base - 13, base - 7)),
            "last" if at(i + 1) == "weekend" => {
                let sat = last_weekday(base, 5);
                out.push((sat, sat + 1));
            }
            "last" if at(i + 1) == "month" => {
                let (y, m, _) = civil_from_days(base);
                let (y, m) = if m == 1 { (y - 1, 12) } else { (y, m - 1) };
                out.push(month_range(y, m));
            }
            "ago" if i >= 2 => {
                let (n, unit) = (number(at(i - 2)).or_else(|| if at(i - 2) == "of" { number(at(i - 3)) } else { None }), at(i - 1));
                if let Some(n) = n {
                    match unit {
                        "day" | "days" => out.push((base - n, base - n)),
                        "week" | "weeks" => out.push((base - 7 * n - 3, base - 7 * n + 3)),
                        "month" | "months" => out.push((base - 30 * n - 7, base - 30 * n + 7)),
                        _ => {}
                    }
                }
            }
            "the" if day_ordinal(at(i + 1)).is_some() && !MONTHS.contains(&at(i + 3)) => {
                let d = day_ordinal(at(i + 1)).unwrap();
                let (y, m, today) = civil_from_days(base);
                let (y, m) = if d <= today {
                    (y, m)
                } else if m == 1 {
                    (y - 1, 12)
                } else {
                    (y, m - 1)
                };
                out.push((days_from_civil(y, m, d), days_from_civil(y, m, d)));
            }
            mo if MONTHS.contains(&mo) && (day_ordinal(at(i + 1)).is_some() || at(i + 1).parse::<i64>().is_ok_and(|d| (1..=31).contains(&d))) => {
                let m = MONTHS.iter().position(|x| *x == mo).unwrap() as i64 + 1;
                let d = day_ordinal(at(i + 1)).or_else(|| at(i + 1).parse().ok()).unwrap();
                let (by, _, _) = civil_from_days(base);
                let y = at(i + 2).parse::<i64>().ok().filter(|y| (1900..2200).contains(y)).unwrap_or(by);
                let mut day = days_from_civil(y, m, d);
                if day > base && at(i + 2).parse::<i64>().is_err() {
                    day = days_from_civil(y - 1, m, d);
                }
                out.push((day, day));
            }
            _ => {}
        }
    }
    out
}

/// What a question asks about in time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TimeQuery {
    /// Day ranges (inclusive) the question points at.
    pub windows: Vec<(i64, i64)>,
    /// The events a comparing question names, to be searched each on its own.
    pub parts: Vec<String>,
    /// "X after Y" / "X before Y": the part (index) that is the reference event, and
    /// whether the question looks after it (else before): the days following (or
    /// preceding) that event are a window too, once it is found.
    pub relative_to: Option<(usize, bool)>,
}

fn strip_q(s: &str) -> String {
    s.trim().trim_end_matches(['?', '.', '!']).trim().to_string()
}

/// The time windows and parts of a question asked on day `today`.
pub fn parse_query(q: &str, today: i64) -> TimeQuery {
    let mut tq = TimeQuery::default();
    let w = words(q);
    let at = |i: usize| w.get(i).map(String::as_str).unwrap_or("");
    for i in 0..w.len() {
        match at(i) {
            "ago" if i >= 2 => {
                // "two weeks ago", "about a month ago", "3 days ago"
                if let Some(n) = number(at(i - 2)).or_else(|| if at(i - 2) == "of" { number(at(i - 3)) } else { None }) {
                    match at(i - 1) {
                        "day" | "days" => tq.windows.push((today - n - 1, today - n + 1)),
                        "week" | "weeks" => tq.windows.push((today - 7 * n - 4, today - 7 * n + 4)),
                        "month" | "months" => tq.windows.push((today - 30 * n - 8, today - 30 * n + 8)),
                        _ => {}
                    }
                }
            }
            "yesterday" => tq.windows.push((today - 1, today - 1)),
            "last" if at(i + 1) == "week" => tq.windows.push((today - 13, today - 7)),
            "last" if at(i + 1) == "weekend" => {
                let sat = last_weekday(today, 5);
                tq.windows.push((sat, sat + 1));
            }
            "last" if at(i + 1) == "month" => {
                let (y, m, _) = civil_from_days(today);
                let (y, m) = if m == 1 { (y - 1, 12) } else { (y, m - 1) };
                tq.windows.push(month_range(y, m));
            }
            "this" if at(i + 1) == "month" => {
                let (y, m, _) = civil_from_days(today);
                tq.windows.push(month_range(y, m));
            }
            "in" | "during" if MONTHS.contains(&at(i + 1)) => {
                let m = MONTHS.iter().position(|x| *x == at(i + 1)).unwrap() as i64 + 1;
                let (ty, tm, _) = civil_from_days(today);
                let y = at(i + 2).parse::<i64>().ok().filter(|y| (1900..2200).contains(y)).unwrap_or(if m <= tm { ty } else { ty - 1 });
                tq.windows.push(month_range(y, m));
            }
            _ => {}
        }
    }
    // Comparing questions: their events, each searched on its own.
    let lower = q.to_lowercase();
    let body = strip_q(q);
    let lb = body.to_lowercase();
    if let Some(p) = ["which happened first", "which came first", "what happened first", "which did i do first", "what did i do first"]
        .iter()
        .find_map(|k| lb.find(k).map(|i| i + k.len()))
    {
        let rest = body[p..].trim_start_matches([',', ':', ' ']);
        if let Some((a, b)) = rest.rsplit_once(" or ") {
            tq.parts = vec![strip_q(a), strip_q(b)];
        }
    } else if let Some(p) = lb.find(" between ") {
        let rest = &body[p + " between ".len()..];
        if let Some((a, b)) = rest.split_once(" and ") {
            tq.parts = vec![strip_q(a), strip_q(b)];
        }
    } else if let Some(p) = lb.find(" first after ") {
        tq.parts = vec![strip_q(&body[..p]), strip_q(&body[p + " first after ".len()..])];
        tq.relative_to = Some((1, true));
    } else if lower.contains(" before ") || lower.contains(" after ") {
        let after = !lower.contains(" before ");
        let k = if after { " after " } else { " before " };
        if let Some(p) = lb.find(k) {
            let (a, b) = (strip_q(&body[..p]), strip_q(&body[p + k.len()..]));
            if !a.is_empty() && !b.is_empty() {
                tq.parts = vec![a, b];
                tq.relative_to = Some((1, after));
            }
        }
    }
    tq
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentions() {
        // Thursday 2023-05-11.
        let b = days_from_civil(2023, 5, 11);
        assert_eq!(weekday(b), 3);
        assert_eq!(mentioned("I went hiking yesterday", b), [(b - 1, b - 1)]);
        assert_eq!(mentioned("We did it last Tuesday.", b), [(b - 2, b - 2)]);
        assert_eq!(mentioned("I saw the dentist last Thursday", b), [(b - 7, b - 7)]);
        assert_eq!(mentioned("bought it 3 days ago", b), [(b - 3, b - 3)]);
        assert_eq!(mentioned("a couple of weeks ago", b), [(b - 17, b - 11)]);
        assert_eq!(mentioned("on the 14th", b), [(days_from_civil(2023, 4, 14), days_from_civil(2023, 4, 14))]);
        assert_eq!(mentioned("on the 2nd", b), [(days_from_civil(2023, 5, 2), days_from_civil(2023, 5, 2))]);
        assert_eq!(mentioned("on April 21st, it rained", b), [(days_from_civil(2023, 4, 21), days_from_civil(2023, 4, 21))]);
        assert_eq!(mentioned("on March 3, 2022", b), [(days_from_civil(2022, 3, 3), days_from_civil(2022, 3, 3))]);
        assert!(mentioned("How do I keep pasta from sticking?", b).is_empty());
    }

    #[test]
    fn queries() {
        let t = days_from_civil(2023, 10, 23);
        assert_eq!(parse_query("Where did I go hiking about two weeks ago?", t).windows, [(t - 18, t - 10)]);
        assert_eq!(parse_query("How many times did I see a doctor in May 2023?", t).windows, [month_range(2023, 5)]);
        assert_eq!(parse_query("What did I buy in November?", t).windows, [month_range(2022, 11)]);
        let q = parse_query("Which happened first, starting my new job at Brightline or going to a Warriors game?", t);
        assert_eq!(q.parts, ["starting my new job at Brightline", "going to a Warriors game"]);
        let q = parse_query("How many days passed between my visit to the dentist and the concert at the Fillmore?", t);
        assert_eq!(q.parts, ["my visit to the dentist", "the concert at the Fillmore"]);
        let q = parse_query("Who did I have dinner with first after starting new job at Brightline?", t);
        assert_eq!(q.parts, ["Who did I have dinner with", "starting new job at Brightline"]);
        assert_eq!(q.relative_to, Some((1, true)));
        assert_eq!(parse_query("What is my favourite colour?", t), TimeQuery::default());
    }
}
