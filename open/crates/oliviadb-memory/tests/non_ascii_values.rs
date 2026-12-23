// SPDX-License-Identifier: Apache-2.0
//! No parser of a time's text panics on text outside ASCII; all refuse it.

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
fn a_time_outside_ascii_is_refused() {
    for text in outside_ascii(&["2026-01-01", "2026-01-01T10:00:00.123Z", "2026-01-01T10:00:00+05:30", "1720000000"]) {
        assert_eq!(oliviadb_memory::parse_time(&text), None, "{text}");
    }
}
