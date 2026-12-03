// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The regular expressions of the `~` operators, as far as catalog queries use them
//! (psql turns its patterns into `^(name)$`, with `.*` and `.` for `*` and `?`):
//! literals, `.`, bracket expressions `[...]` (ranges, `^` negation), groups with `|`,
//! the quantifiers `*`, `+`, `?`, anchors `^` and `$`, and `\` escapes. Matching finds the
//! pattern anywhere in the text, as PostgreSQL's `~` does ("Pattern Matching", POSIX
//! regular expressions). Anything else is refused by name.

#[derive(Debug, Clone)]
enum Node {
    Char(char),
    Any,
    Class(Vec<(char, char)>, bool),
    Group(Vec<Vec<Piece>>),
    Start,
    End,
}

#[derive(Debug, Clone)]
struct Piece {
    node: Node,
    min: usize,
    max: usize,
}

pub struct Regex {
    alts: Vec<Vec<Piece>>,
}

struct P<'a> {
    c: &'a [char],
    i: usize,
}

impl P<'_> {
    fn alts(&mut self) -> Result<Vec<Vec<Piece>>, String> {
        let mut alts = vec![self.seq()?];
        while self.c.get(self.i) == Some(&'|') {
            self.i += 1;
            alts.push(self.seq()?);
        }
        Ok(alts)
    }

    fn seq(&mut self) -> Result<Vec<Piece>, String> {
        let mut out = vec![];
        while let Some(&c) = self.c.get(self.i) {
            if c == '|' || c == ')' {
                break;
            }
            self.i += 1;
            let node = match c {
                '.' => Node::Any,
                '^' => Node::Start,
                '$' => Node::End,
                '(' => {
                    if self.c.get(self.i) == Some(&'?') {
                        return Err("0A000:regular expression (?...) groups are not supported".into());
                    }
                    let g = self.alts()?;
                    if self.c.get(self.i) != Some(&')') {
                        return Err("2201B:invalid regular expression: parentheses () not balanced".into());
                    }
                    self.i += 1;
                    Node::Group(g)
                }
                '[' => {
                    let neg = self.c.get(self.i) == Some(&'^');
                    if neg {
                        self.i += 1;
                    }
                    let mut ranges = vec![];
                    let mut first = true;
                    loop {
                        let Some(&x) = self.c.get(self.i) else { return Err("2201B:invalid regular expression: brackets [] not balanced".into()) };
                        self.i += 1;
                        if x == ']' && !first {
                            break;
                        }
                        first = false;
                        if self.c.get(self.i) == Some(&'-') && self.c.get(self.i + 1).is_some_and(|&y| y != ']') {
                            ranges.push((x, self.c[self.i + 1]));
                            self.i += 2;
                        } else {
                            ranges.push((x, x));
                        }
                    }
                    Node::Class(ranges, neg)
                }
                '\\' => {
                    let x = *self.c.get(self.i).ok_or("2201B:invalid regular expression: trailing backslash")?;
                    self.i += 1;
                    match x {
                        'd' => Node::Class(vec![('0', '9')], false),
                        'w' | 's' | 'D' | 'W' | 'S' | 'b' | 'B' => return Err(format!("0A000:regular expression class \\{x} is not supported")),
                        x => Node::Char(x),
                    }
                }
                '*' | '+' | '?' | '{' => return Err("2201B:invalid regular expression: quantifier operand invalid".into()),
                c => Node::Char(c),
            };
            let (min, max) = match self.c.get(self.i) {
                Some('*') => (0, usize::MAX),
                Some('+') => (1, usize::MAX),
                Some('?') => (0, 1),
                Some('{') => return Err("0A000:regular expression bounds {m,n} are not supported".into()),
                _ => (1, 1),
            };
            if (min, max) != (1, 1) {
                self.i += 1;
            }
            out.push(Piece { node, min, max });
        }
        Ok(out)
    }
}

fn one(n: &Node, t: &[char], i: usize, k: &mut dyn FnMut(usize) -> bool) -> bool {
    match n {
        Node::Char(c) => t.get(i) == Some(c) && k(i + 1),
        Node::Any => i < t.len() && k(i + 1),
        Node::Class(r, neg) => t.get(i).is_some_and(|c| r.iter().any(|&(a, b)| a <= *c && *c <= b) != *neg) && k(i + 1),
        Node::Start => i == 0 && k(i),
        Node::End => i == t.len() && k(i),
        Node::Group(alts) => alts.iter().any(|a| seq(a, 0, t, i, k)),
    }
}

fn rep(p: &Piece, n: usize, t: &[char], i: usize, k: &mut dyn FnMut(usize) -> bool) -> bool {
    // Greedy: one more first, then stop.
    if n < p.max
        && one(&p.node, t, i, &mut |j| {
            if j == i && n >= p.min {
                return false;
            }
            rep(p, n + 1, t, j, k)
        })
    {
        return true;
    }
    n >= p.min && k(i)
}

fn seq(ps: &[Piece], at: usize, t: &[char], i: usize, k: &mut dyn FnMut(usize) -> bool) -> bool {
    match ps.get(at) {
        None => k(i),
        Some(p) => rep(p, 0, t, i, &mut |j| seq(ps, at + 1, t, j, k)),
    }
}

impl Regex {
    pub fn new(p: &str) -> Result<Regex, String> {
        let c: Vec<char> = p.chars().collect();
        let mut q = P { c: &c, i: 0 };
        let alts = q.alts()?;
        if q.i != c.len() {
            return Err("2201B:invalid regular expression: parentheses () not balanced".into());
        }
        Ok(Regex { alts })
    }

    /// Whether the pattern matches somewhere in `t`.
    pub fn find(&self, t: &str) -> bool {
        let t: Vec<char> = t.chars().collect();
        (0..=t.len()).any(|s| self.alts.iter().any(|a| seq(a, 0, &t, s, &mut |_| true)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_of_catalog_queries() {
        let m = |p: &str, t: &str| Regex::new(p).unwrap().find(t);
        assert!(m("^(acct)$", "acct"));
        assert!(!m("^(acct)$", "acct2"));
        assert!(m("^(ac.*)$", "acct"));
        assert!(m("^pg_toast", "pg_toast_1"));
        assert!(!m("^pg_toast", "udb1"));
        assert!(m("^(cust|acct)$", "cust"));
        assert!(m("a[0-9]+b", "xa12b"));
        assert!(!m("a[^0-9]b", "a1b"));
        assert!(m("^(udb1)$", "udb1"));
        assert!(m("x?y", "y"));
    }
}
