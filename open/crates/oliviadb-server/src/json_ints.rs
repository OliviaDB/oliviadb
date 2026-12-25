// SPDX-License-Identifier: Apache-2.0
//! The range of integers in a request body (issue 856). RFC 8259 section 6 lets an implementation set
//! limits on the range and precision of the numbers it accepts, and asks that it say so; OliviaDB's
//! limit (spec/native-protocol.md, "Integers on the wire") is what int64 and uint64 hold: an integer
//! literal (no fraction, no exponent) must lie in -2^63 ..= 2^64 - 1. A parser that reads a larger one
//! into a double changes the number without a word, so the body is checked before it is parsed.

/// `Ok` when every integer literal in the JSON text `body` is in range; else a message naming the
/// member (`value.x[1].big`: the path from the top object) and the literal. Text that is not JSON is left
/// to the parser.
pub fn check_integers(body: &[u8]) -> Result<(), String> {
    let mut path: Vec<Step> = Vec::new();
    let mut i = 0;
    let n = body.len();
    let mut stack: Vec<bool> = Vec::new(); // true: object, false: array
    while i < n {
        let c = body[i];
        match c {
            b'{' => {
                stack.push(true);
                path.push(Step::Key(String::new()));
                i += 1;
            }
            b'[' => {
                stack.push(false);
                path.push(Step::Index(0));
                i += 1;
            }
            b'}' | b']' => {
                stack.pop();
                path.pop();
                i += 1;
            }
            b',' => {
                if let Some(Step::Index(k)) = path.last_mut() {
                    *k += 1;
                }
                i += 1;
            }
            b'"' => {
                let (text, next) = string(body, i)?;
                i = next;
                // A string directly inside an object and followed by ':' is a member name.
                let mut j = i;
                while j < n && body[j].is_ascii_whitespace() {
                    j += 1;
                }
                if stack.last() == Some(&true) && j < n && body[j] == b':' {
                    if let Some(Step::Key(k)) = path.last_mut() {
                        *k = text;
                    }
                    i = j + 1;
                }
            }
            b'-' | b'0'..=b'9' => {
                let start = i;
                i += 1;
                while i < n && matches!(body[i], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-') {
                    i += 1;
                }
                let lit = &body[start..i];
                if lit.iter().all(|b| b.is_ascii_digit() || *b == b'-') && !in_range(lit) {
                    return Err(format!(
                        "{}: the integer {} does not fit int64 or uint64 (range -9223372036854775808 to 18446744073709551615); send a string or a smaller number",
                        render(&path),
                        String::from_utf8_lossy(lit)
                    ));
                }
            }
            _ => i += 1,
        }
    }
    Ok(())
}

enum Step {
    Key(String),
    Index(usize),
}

fn render(path: &[Step]) -> String {
    let mut out = String::new();
    for s in path {
        match s {
            Step::Key(k) if k.is_empty() => {}
            Step::Key(k) => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(k);
            }
            Step::Index(k) => out.push_str(&format!("[{k}]")),
        }
    }
    if out.is_empty() { "body".into() } else { out }
}

/// The text of the string starting at `body[start]` (a quote) and the index after its closing quote.
fn string(body: &[u8], start: usize) -> Result<(String, usize), String> {
    let mut i = start + 1;
    let mut raw = vec![b'"'];
    while i < body.len() {
        match body[i] {
            b'\\' if i + 1 < body.len() => {
                raw.extend_from_slice(&body[i..i + 2]);
                i += 2;
            }
            b'"' => {
                raw.push(b'"');
                let text = serde_json::from_slice::<String>(&raw).unwrap_or_default();
                return Ok((text, i + 1));
            }
            b => {
                raw.push(b);
                i += 1;
            }
        }
    }
    Ok((String::new(), body.len())) // unterminated: the parser reports it
}

fn in_range(lit: &[u8]) -> bool {
    let s = std::str::from_utf8(lit).unwrap_or("");
    s.parse::<i64>().is_ok() || s.parse::<u64>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::check_integers;

    #[test]
    fn the_edges_of_int64_and_uint64() {
        for ok in ["9223372036854775807", "18446744073709551615", "-9223372036854775808", "0", "-0", "9007199254740993"] {
            assert!(check_integers(format!("{{\"v\":{ok}}}").as_bytes()).is_ok(), "{ok}");
        }
        for bad in ["18446744073709551616", "-9223372036854775809", "123456789012345678901234567890"] {
            let e = check_integers(format!("{{\"a\":{{\"b\":[0,{{\"c\":{bad}}}]}}}}").as_bytes()).unwrap_err();
            assert!(e.starts_with("a.b[1].c:") && e.contains(bad), "{e}");
        }
    }

    #[test]
    fn floats_strings_and_escapes_are_not_integers() {
        for ok in [r#"{"x":1e30}"#, r#"{"x":18446744073709551616.0}"#, r#"{"x":"18446744073709551616"}"#, r#"{"a\"b":"1\\", "x":-1.5E+400}"#, r#"[1,2,3]"#] {
            assert!(check_integers(ok.as_bytes()).is_ok(), "{ok}");
        }
        // A member name with an escaped quote and a big integer after it is named as written.
        let e = check_integers(br#"{"a\"b":18446744073709551616}"#).unwrap_err();
        assert!(e.starts_with("a\"b:"), "{e}");
    }
}
