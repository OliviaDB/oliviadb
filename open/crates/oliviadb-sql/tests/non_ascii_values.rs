// SPDX-License-Identifier: Apache-2.0
//! No parser of a value's text panics on text outside ASCII.

use oliviadb_sql::{datetime, exec, interval, value};

/// Each of `texts` with a character of two, three or four bytes put in and put in place of another, at every position.
fn outside_ascii(texts: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for text in texts {
        for c in ["\u{e9}", "\u{20ac}", "\u{1d11e}", "\u{661}"] {
            for i in 0..=text.len() {
                out.push(format!("{}{c}{}", &text[..i], &text[i..]));
                if i < text.len() {
                    out.push(format!("{}{c}{}", &text[..i], &text[i + 1..]));
                }
            }
        }
    }
    out
}

#[test]
fn value_parsers_do_not_panic_on_text_outside_ascii() {
    for text in outside_ascii(&["2026-01-01", "2026-01-01 10:00:00.1234567+05:30", "-1234.50", "1-2 3 04:05:06.5", "3 days"]) {
        let _ = datetime::parse_date(&text);
        let _ = datetime::parse_timestamp(&text);
        let _ = datetime::parse_timestamptz(&text);
        let _ = datetime::Zone::parse_setting(&text);
        let _ = interval::Interval::parse(&text);
        value::Dec::parse(&text);
        value::date_days(&text);
        value::timestamp_micros(&text);
        exec::stck_of(&text);
    }
}
