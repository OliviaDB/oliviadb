// SPDX-License-Identifier: Apache-2.0
//! The `interval` type: input, output (`IntervalStyle` postgres), comparison and arithmetic
//! with timestamps, dates and numbers.
//!
//! An interval is three fields, months, days and microseconds, as PostgreSQL 16 keeps it
//! (documentation 8.5.4 "Interval Input", 8.5.5 "Interval Output",
//! <https://www.postgresql.org/docs/16/datatype-datetime.html#DATATYPE-INTERVAL-INPUT>; 9.9
//! "Date/Time Functions and Operators", Table 9.33, for the operators). A year is 12 months,
//! a week 7 days, a fraction of a month is 30 days. The expected texts in the tests are the
//! answers of a PostgreSQL 16 server.

const USEC_DAY: i64 = 86_400_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interval {
    pub months: i32,
    pub days: i32,
    pub micros: i64,
}

fn bad(t: &str) -> String {
    format!("22007:invalid input syntax for type interval: \"{t}\"")
}

fn out_of_range() -> String {
    "22008:interval out of range".into()
}

/// A decimal number of the input: sign, whole part, fraction (as a double).
fn number(w: &str) -> Option<(f64, i64, f64)> {
    let (neg, body) = match w.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, w.strip_prefix('+').unwrap_or(w)),
    };
    if body.is_empty() || !body.bytes().all(|c| c.is_ascii_digit() || c == b'.') || body.matches('.').count() > 1 {
        return None;
    }
    let (i, f) = body.split_once('.').unwrap_or((body, ""));
    if i.is_empty() && f.is_empty() {
        return None;
    }
    let whole: i64 = if i.is_empty() { 0 } else { i.parse().ok()? };
    let frac: f64 = if f.is_empty() { 0.0 } else { format!("0.{f}").parse().ok()? };
    let sign = if neg { -1.0 } else { 1.0 };
    Some((sign, whole, frac))
}

impl Interval {
    pub const ZERO: Interval = Interval { months: 0, days: 0, micros: 0 };

    fn add_months(&mut self, m: i64) -> Result<(), String> {
        self.months = i32::try_from(self.months as i64 + m).map_err(|_| out_of_range())?;
        Ok(())
    }

    fn add_days(&mut self, d: i64) -> Result<(), String> {
        self.days = i32::try_from(self.days as i64 + d).map_err(|_| out_of_range())?;
        Ok(())
    }

    fn add_micros(&mut self, u: i64) -> Result<(), String> {
        self.micros = self.micros.checked_add(u).ok_or_else(out_of_range)?;
        Ok(())
    }

    /// A quantity of a unit, fractions spilling into the next smaller unit (months into days
    /// at 30 a month, days into time).
    fn add_unit(&mut self, sign: f64, whole: i64, frac: f64, unit: &str, text: &str) -> Result<(), String> {
        let w = whole.checked_mul(sign as i64).ok_or_else(out_of_range)?;
        let f = sign * frac;
        let spill_days = |me: &mut Interval, days_f: f64| -> Result<(), String> {
            let d = days_f.trunc();
            me.add_days(d as i64)?;
            me.add_micros(((days_f - d) * USEC_DAY as f64).round() as i64)
        };
        let mult = |per: i64| w.checked_mul(per).ok_or_else(out_of_range);
        match unit {
            "microsecond" => self.add_micros(w)?,
            "millisecond" => {
                self.add_micros(mult(1000)?)?;
                self.add_micros((f * 1000.0).round() as i64)?;
            }
            "second" => {
                self.add_micros(mult(1_000_000)?)?;
                self.add_micros((f * 1e6).round() as i64)?;
            }
            "minute" => {
                self.add_micros(mult(60_000_000)?)?;
                self.add_micros((f * 6e7).round() as i64)?;
            }
            "hour" => {
                self.add_micros(mult(3_600_000_000)?)?;
                self.add_micros((f * 3.6e9).round() as i64)?;
            }
            "day" => {
                self.add_days(w)?;
                spill_days(self, f)?;
            }
            "week" => {
                self.add_days(mult(7)?)?;
                spill_days(self, f * 7.0)?;
            }
            "month" => {
                self.add_months(w)?;
                spill_days(self, f * 30.0)?;
            }
            "year" => {
                self.add_months(mult(12)?)?;
                self.add_months((f * 12.0).round() as i64)?;
            }
            "decade" => {
                self.add_months(mult(120)?)?;
                self.add_months((f * 120.0).round() as i64)?;
            }
            "century" => {
                self.add_months(mult(1200)?)?;
                self.add_months((f * 1200.0).round() as i64)?;
            }
            "millennium" => {
                self.add_months(mult(12000)?)?;
                self.add_months((f * 12000.0).round() as i64)?;
            }
            _ => return Err(bad(text)),
        }
        Ok(())
    }

    /// The text of an interval literal: quantity-unit pairs (`1 year 2 mons`, `3 d`), a time
    /// `[-]H:MM[:SS[.f]]`, an optional leading `@`, a trailing `ago`, or the ISO 8601 form
    /// `P1Y2M3DT4H5M6S`.
    pub fn parse(text: &str) -> Result<Interval, String> {
        let t = text.trim();
        if t.is_empty() {
            return Err(bad(text));
        }
        if let Some(r) = t.strip_prefix(['P', 'p']) {
            return Self::parse_iso(r, text);
        }
        let t = t.strip_prefix('@').unwrap_or(t);
        let mut out = Interval::ZERO;
        let mut words: Vec<&str> = t.split_whitespace().collect();
        let ago = words.last().is_some_and(|w| w.eq_ignore_ascii_case("ago"));
        if ago {
            words.pop();
        }
        let mut seen = false;
        let mut i = 0;
        while i < words.len() {
            let w = words[i];
            if w.contains(':') {
                out.add_time(w, text)?;
                i += 1;
            } else {
                // A number, then its unit; the unit may be written against the number (`3d`).
                let split = w.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(w.len());
                let (n, rest) = w.split_at(split);
                let (sign, whole, frac) = number(n).ok_or_else(|| bad(text))?;
                // A number without a unit is seconds (PostgreSQL 16 answers `interval '1'` with
                // `00:00:01`).
                let unit = if rest.is_empty() {
                    match words.get(i + 1).and_then(|u| unit_name(u)) {
                        Some(u) => {
                            i += 1;
                            u
                        }
                        None => "second",
                    }
                } else {
                    unit_name(rest).ok_or_else(|| bad(text))?
                };
                out.add_unit(sign, whole, frac, unit, text)?;
                i += 1;
            }
            seen = true;
        }
        if !seen {
            return Err(bad(text));
        }
        if ago {
            out = out.negate()?;
        }
        Ok(out)
    }

    /// `[-]H:MM[:SS[.f]]`.
    fn add_time(&mut self, w: &str, text: &str) -> Result<(), String> {
        let (neg, body) = match w.strip_prefix('-') {
            Some(r) => (true, r),
            None => (false, w.strip_prefix('+').unwrap_or(w)),
        };
        let parts: Vec<&str> = body.split(':').collect();
        if !(2..=3).contains(&parts.len()) {
            return Err(bad(text));
        }
        let int = |s: &str| s.parse::<i64>().ok().filter(|_| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()));
        let h = int(parts[0]).ok_or_else(|| bad(text))?;
        let m = int(parts[1]).ok_or_else(|| bad(text))?;
        let mut micros = h.checked_mul(3_600_000_000).ok_or_else(out_of_range)? + m * 60_000_000;
        if let Some(s) = parts.get(2) {
            let (sec, frac) = s.split_once('.').unwrap_or((s, ""));
            let sec = int(sec).ok_or_else(|| bad(text))?;
            micros += sec * 1_000_000;
            if !frac.is_empty() {
                if !frac.bytes().all(|c| c.is_ascii_digit()) {
                    return Err(bad(text));
                }
                let f: f64 = format!("0.{frac}").parse().map_err(|_| bad(text))?;
                micros += (f * 1e6).round() as i64;
            }
        }
        self.add_micros(if neg { -micros } else { micros })
    }

    /// The part after `P` of an ISO 8601 duration (PostgreSQL documentation 8.5.4, "Interval
    /// input": the format with designators).
    fn parse_iso(r: &str, text: &str) -> Result<Interval, String> {
        let mut out = Interval::ZERO;
        let mut in_time = false;
        let mut num = String::new();
        let mut seen = false;
        for c in r.chars() {
            match c {
                'T' | 't' => in_time = true,
                '0'..='9' | '.' | '-' | '+' => num.push(c),
                _ => {
                    let unit = match (c.to_ascii_uppercase(), in_time) {
                        ('Y', false) => "year",
                        ('M', false) => "month",
                        ('W', false) => "week",
                        ('D', false) => "day",
                        ('H', true) => "hour",
                        ('M', true) => "minute",
                        ('S', true) => "second",
                        _ => return Err(bad(text)),
                    };
                    let (sign, whole, frac) = number(&num).ok_or_else(|| bad(text))?;
                    out.add_unit(sign, whole, frac, unit, text)?;
                    num.clear();
                    seen = true;
                }
            }
        }
        if !num.is_empty() || !seen {
            return Err(bad(text));
        }
        Ok(out)
    }

    pub fn negate(self) -> Result<Interval, String> {
        Ok(Interval {
            months: self.months.checked_neg().ok_or_else(out_of_range)?,
            days: self.days.checked_neg().ok_or_else(out_of_range)?,
            micros: self.micros.checked_neg().ok_or_else(out_of_range)?,
        })
    }

    pub fn plus(self, o: Interval) -> Result<Interval, String> {
        Ok(Interval {
            months: self.months.checked_add(o.months).ok_or_else(out_of_range)?,
            days: self.days.checked_add(o.days).ok_or_else(out_of_range)?,
            micros: self.micros.checked_add(o.micros).ok_or_else(out_of_range)?,
        })
    }

    pub fn minus(self, o: Interval) -> Result<Interval, String> {
        self.plus(o.negate()?)
    }

    /// `extract(field FROM interval)` as (digits, scale) of a numeric. PostgreSQL 16 documentation, 9.9.1 "EXTRACT,
    /// date_part" (<https://www.postgresql.org/docs/16/functions-datetime.html#FUNCTIONS-DATETIME-EXTRACT>): the fields
    /// "match the interpretation used by the interval output function" (so `extract(minutes from '80 minutes')` is 20);
    /// `month` is the months modulo 12, `year` the years of the months field, `century`, `decade` and `millennium` the
    /// year field divided by 100, 10 and 1000, `day` the number of days, `hour` unrestricted, `epoch` the total number
    /// of seconds. The page gives no month length for `epoch` and no rule for `quarter`, `week` and the weekday fields
    /// of an interval, so those are refused (0A000) instead of guessed.
    pub fn extract(self, field: &str) -> Result<(i128, u32), String> {
        let years = (self.months / 12) as i128;
        let whole = |v: i128| Ok((v, 0));
        let sec_us = self.micros % 60_000_000;
        match field {
            "year" | "years" => whole(years),
            "month" | "months" => whole((self.months % 12) as i128),
            "day" | "days" => whole(self.days as i128),
            "hour" | "hours" => whole((self.micros / 3_600_000_000) as i128),
            "minute" | "minutes" => whole((self.micros / 60_000_000 % 60) as i128),
            "second" | "seconds" => Ok((sec_us as i128, 6)),
            "milliseconds" | "millisecond" => Ok((sec_us as i128, 3)),
            "microseconds" | "microsecond" => whole(sec_us as i128),
            "decade" | "decades" => whole(years / 10),
            "century" | "centuries" => whole(years / 100),
            "millennium" | "millennia" => whole(years / 1000),
            "epoch" if self.months == 0 => Ok((self.days as i128 * USEC_DAY as i128 + self.micros as i128, 6)),
            f => Err(format!("0A000:extract({f} FROM interval) is not supported for this interval (the documentation does not define it)")),
        }
    }

    /// The order PostgreSQL compares intervals in: a month is 30 days, a day 24 hours.
    pub fn key(self) -> i128 {
        (self.months as i128 * 30 + self.days as i128) * USEC_DAY as i128 + self.micros as i128
    }

    /// `interval * factor` or `interval / factor` (`div`): fractions of months become days,
    /// fractions of days become time.
    pub fn scale(self, factor: f64, div: bool) -> Result<Interval, String> {
        if factor.is_nan() || (div && factor == 0.0) {
            return Err(if div { "22012:division by zero".into() } else { out_of_range() });
        }
        let ap = |x: f64| if div { x / factor } else { x * factor };
        let m = ap(self.months as f64);
        let d = ap(self.days as f64);
        let months = m.trunc();
        let mut days = d.trunc();
        // PostgreSQL rounds the days of a month's fraction to microsecond precision first.
        let month_days = ((m - months) * 30.0 * 1e6).round() / 1e6;
        let sec_rem = (d - days + month_days - month_days.trunc()) * 86_400.0;
        let mut sec_rem = (sec_rem * 1e6).round() / 1e6;
        if sec_rem.abs() >= 86_400.0 {
            let whole = (sec_rem / 86_400.0).trunc();
            days += whole;
            sec_rem -= whole * 86_400.0;
        }
        days += month_days.trunc();
        let micros = ap(self.micros as f64) + sec_rem * 1e6;
        if months.abs() > i32::MAX as f64 || days.abs() > i32::MAX as f64 || micros.abs() > i64::MAX as f64 {
            return Err(out_of_range());
        }
        Ok(Interval { months: months as i32, days: days as i32, micros: micros.round() as i64 })
    }

    /// The interval of a time difference: whole days and the rest as time (PostgreSQL's
    /// `timestamp - timestamp` justifies hours into days, never months).
    pub fn between(a: i64, b: i64) -> Result<Interval, String> {
        let d = a.checked_sub(b).ok_or_else(out_of_range)?;
        Ok(Interval { months: 0, days: i32::try_from(d / USEC_DAY).map_err(|_| out_of_range())?, micros: d % USEC_DAY })
    }

    /// A timestamp (microseconds since 1970-01-01) plus this interval: months first (the day
    /// of the month is kept, cut to the end of a shorter month), then days, then time.
    pub fn add_to(self, ts: i64) -> Result<i64, String> {
        let mut t = ts;
        if self.months != 0 {
            let days = t.div_euclid(USEC_DAY);
            let tod = t.rem_euclid(USEC_DAY);
            let (y, m, d) = crate::exec::civil(days);
            let total = y * 12 + (m as i64 - 1) + self.months as i64;
            let (ny, nm) = (total.div_euclid(12), (total.rem_euclid(12) + 1) as u32);
            let last = crate::exec::days(if nm == 12 { ny + 1 } else { ny }, if nm == 12 { 1 } else { nm + 1 }, 1) - crate::exec::days(ny, nm, 1);
            let nd = (d as i64).min(last) as u32;
            t = crate::exec::days(ny, nm, nd) * USEC_DAY + tod;
        }
        t = t.checked_add(self.days as i64 * USEC_DAY).ok_or_else(out_of_range)?;
        t.checked_add(self.micros).ok_or_else(|| "22008:timestamp out of range".into())
    }

    /// The binary form (`interval_send`): time, days, months.
    pub fn to_binary(self) -> Vec<u8> {
        let mut v = self.micros.to_be_bytes().to_vec();
        v.extend_from_slice(&self.days.to_be_bytes());
        v.extend_from_slice(&self.months.to_be_bytes());
        v
    }

    /// The value of the binary form (`interval_recv`, PostgreSQL 16 `src/backend/utils/adt/timestamp.c`):
    /// time as microseconds (int64), days (int32), months (int32), 16 bytes.
    pub fn from_binary(b: &[u8]) -> Option<Interval> {
        let b: [u8; 16] = b.try_into().ok()?;
        Some(Interval {
            micros: i64::from_be_bytes(b[..8].try_into().ok()?),
            days: i32::from_be_bytes(b[8..12].try_into().ok()?),
            months: i32::from_be_bytes(b[12..].try_into().ok()?),
        })
    }

    /// The text PostgreSQL writes with `IntervalStyle` postgres: `1 year 2 mons 3 days
    /// 04:05:06`; a field after a negative one that is positive carries a `+`.
    pub fn text(self) -> String {
        let (year, mon) = (self.months / 12, self.months % 12);
        let mut out = String::new();
        let mut zero = true;
        let mut before = false;
        for (v, unit) in [(year, "year"), (mon, "mon"), (self.days, "day")] {
            if v == 0 {
                continue;
            }
            if !zero {
                out.push(' ');
            }
            if before && v > 0 {
                out.push('+');
            }
            out.push_str(&format!("{v} {unit}{}", if v != 1 { "s" } else { "" }));
            before = v < 0;
            zero = false;
        }
        if zero || self.micros != 0 {
            let minus = self.micros < 0;
            let u = self.micros.unsigned_abs();
            let (h, m, s, f) = (u / 3_600_000_000, u / 60_000_000 % 60, u / 1_000_000 % 60, u % 1_000_000);
            if !zero {
                out.push(' ');
            }
            out.push_str(if minus {
                "-"
            } else if before {
                "+"
            } else {
                ""
            });
            out.push_str(&format!("{h:02}:{m:02}:{s:02}"));
            if f != 0 {
                out.push_str(&format!(".{}", format!("{f:06}").trim_end_matches('0')));
            }
        }
        out
    }
}

/// The unit a word names (documentation 8.5.4, Table B.1 of the manual's appendix of
/// date/time keywords: the singular and plural names and the usual abbreviations).
fn unit_name(w: &str) -> Option<&'static str> {
    Some(match w.to_ascii_lowercase().as_str() {
        "us" | "usec" | "usecs" | "microsecond" | "microseconds" | "microsec" | "microsecs" => "microsecond",
        "ms" | "msec" | "msecs" | "millisecond" | "milliseconds" | "millisecon" | "msecond" | "mseconds" => "millisecond",
        "s" | "sec" | "secs" | "second" | "seconds" => "second",
        "m" | "min" | "mins" | "minute" | "minutes" => "minute",
        "h" | "hr" | "hrs" | "hour" | "hours" => "hour",
        "d" | "day" | "days" => "day",
        "w" | "week" | "weeks" => "week",
        "mon" | "mons" | "month" | "months" => "month",
        "y" | "yr" | "yrs" | "year" | "years" => "year",
        "dec" | "decs" | "decade" | "decades" => "decade",
        "c" | "cent" | "century" | "centuries" => "century",
        "millennium" | "millennia" | "mil" | "mils" => "millennium",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> String {
        Interval::parse(s).unwrap().text()
    }

    // The expected texts are the answers of a PostgreSQL 16 server to `select interval '...'`.
    #[test]
    fn input_and_output_as_postgresql() {
        for (i, o) in [
            ("1 month", "1 mon"),
            ("1 year 2 months 3 days 04:05:06", "1 year 2 mons 3 days 04:05:06"),
            ("-1 year 2 mons", "-10 mons"),
            ("1 year -2 mons", "10 mons"),
            ("2 days ago", "-2 days"),
            ("1.5 days", "1 day 12:00:00"),
            ("0.5 month", "15 days"),
            ("90 minutes", "01:30:00"),
            ("1 week", "7 days"),
            ("25 hours", "25:00:00"),
            ("-25 hours", "-25:00:00"),
            ("1 day -3 hours", "1 day -03:00:00"),
            ("1 second 500 milliseconds", "00:00:01.5"),
            ("@ 1 day", "1 day"),
            ("01:02:03.5", "01:02:03.5"),
            ("P1Y2M3DT4H5M6S", "1 year 2 mons 3 days 04:05:06"),
            ("0", "00:00:00"),
            ("1", "00:00:01"),
            ("1 day 2", "1 day 00:00:02"),
            ("-1 year 1 day", "-1 years +1 day"),
            ("-1 day 1 hour", "-1 days +01:00:00"),
            ("-1 month 3 days 1 hour", "-1 mons +3 days 01:00:00"),
            ("-1 day -1 hour", "-1 days -01:00:00"),
            ("3 days -1 mon", "-1 mons +3 days"),
            ("1d 2h 3m 4s", "1 day 02:03:04"),
            ("-0.5 days", "-12:00:00"),
            ("1.5 months", "1 mon 15 days"),
            ("1.25 hours", "01:15:00"),
            ("1 millennium", "1000 years"),
            ("1 decade 1 century", "110 years"),
        ] {
            assert_eq!(t(i), o, "{i}");
        }
    }

    #[test]
    fn bad_input_is_22007() {
        for s in ["x", "1 fortnight", ""] {
            assert!(Interval::parse(s).unwrap_err().starts_with("22007:"), "{s}");
        }
    }

    #[test]
    fn arithmetic_as_postgresql() {
        let ts = |s: &str| crate::datetime::parse_timestamp(s).unwrap();
        let add = |s: &str, i: &str| crate::datetime::fmt_timestamp(Interval::parse(i).unwrap().add_to(ts(s)).unwrap());
        assert_eq!(add("2026-01-31 10:00:00", "1 month"), "2026-02-28 10:00:00");
        assert_eq!(add("2026-03-31 10:00:00", "-1 month"), "2026-02-28 10:00:00");
        assert_eq!(add("2026-01-01 00:00:00", "1 day 2 hours"), "2026-01-02 02:00:00");
        let d = Interval::between(ts("2026-03-01"), ts("2026-01-01")).unwrap();
        assert_eq!(d.text(), "59 days");
        assert_eq!(Interval::between(ts("2026-01-01 12:00"), ts("2026-01-01 10:30")).unwrap().text(), "01:30:00");
        assert_eq!(Interval::parse("1 hour").unwrap().scale(2.0, false).unwrap().text(), "02:00:00");
        assert_eq!(Interval::parse("1 day").unwrap().scale(1.5, false).unwrap().text(), "1 day 12:00:00");
        assert_eq!(Interval::parse("1 month").unwrap().scale(7.0, true).unwrap().text(), "4 days 06:51:25.6896");
        assert_eq!(Interval::parse("1 day").unwrap().scale(0.3, false).unwrap().text(), "07:12:00");
        assert_eq!(Interval::parse("1 day").unwrap().scale(2.0, true).unwrap().text(), "12:00:00");
        assert_eq!(Interval::parse("1 day").unwrap().minus(Interval::parse("2 hours").unwrap()).unwrap().text(), "1 day -02:00:00");
        assert_eq!(Interval::parse("1 day 12 hours").unwrap().key(), Interval::parse("36 hours").unwrap().key());
        assert_eq!(Interval::parse("1 month").unwrap().key(), Interval::parse("30 days").unwrap().key());
    }
}
