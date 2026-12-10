// SPDX-License-Identifier: Apache-2.0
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
    prog: Vec<Inst>,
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

/// The longest pattern accepted (characters); longer ones are refused by name.
pub const MAX_PATTERN: usize = 2000;
/// The most steps one `find` may take (text length times program length); a text and
/// pattern that need more are refused instead of being matched slowly.
const MAX_STEPS: usize = 200_000_000;

#[derive(Debug, Clone)]
enum Inst {
    Char(char),
    Any,
    Class(Vec<(char, char)>, bool),
    Start,
    End,
    Split(usize, usize),
    Jmp(usize),
    Match,
}

fn emit_seq(ps: &[Piece], prog: &mut Vec<Inst>) {
    for p in ps {
        match (p.min, p.max) {
            (1, 1) => emit_node(&p.node, prog),
            (0, 1) => {
                let split = prog.len();
                prog.push(Inst::Split(0, 0));
                emit_node(&p.node, prog);
                prog[split] = Inst::Split(split + 1, prog.len());
            }
            (0, _) => {
                let split = prog.len();
                prog.push(Inst::Split(0, 0));
                emit_node(&p.node, prog);
                prog.push(Inst::Jmp(split));
                prog[split] = Inst::Split(split + 1, prog.len());
            }
            _ => {
                let top = prog.len();
                emit_node(&p.node, prog);
                prog.push(Inst::Split(top, prog.len() + 1));
            }
        }
    }
}

fn emit_node(n: &Node, prog: &mut Vec<Inst>) {
    match n {
        Node::Char(c) => prog.push(Inst::Char(*c)),
        Node::Any => prog.push(Inst::Any),
        Node::Class(r, neg) => prog.push(Inst::Class(r.clone(), *neg)),
        Node::Start => prog.push(Inst::Start),
        Node::End => prog.push(Inst::End),
        Node::Group(alts) => emit_alts(alts, prog),
    }
}

fn emit_alts(alts: &[Vec<Piece>], prog: &mut Vec<Inst>) {
    let mut jumps = vec![];
    for (k, a) in alts.iter().enumerate() {
        if k + 1 < alts.len() {
            let split = prog.len();
            prog.push(Inst::Split(0, 0));
            emit_seq(a, prog);
            jumps.push(prog.len());
            prog.push(Inst::Jmp(0));
            prog[split] = Inst::Split(split + 1, prog.len());
        } else {
            emit_seq(a, prog);
        }
    }
    let end = prog.len();
    for j in jumps {
        prog[j] = Inst::Jmp(end);
    }
}

impl Regex {
    pub fn new(p: &str) -> Result<Regex, String> {
        let c: Vec<char> = p.chars().collect();
        if c.len() > MAX_PATTERN {
            return Err(format!("54000:regular expression is too long (more than {MAX_PATTERN} characters)"));
        }
        let mut q = P { c: &c, i: 0 };
        let alts = q.alts()?;
        if q.i != c.len() {
            return Err("2201B:invalid regular expression: parentheses () not balanced".into());
        }
        let mut prog = vec![];
        emit_alts(&alts, &mut prog);
        prog.push(Inst::Match);
        Ok(Regex { prog })
    }

    /// Follow the jumps from `pc` at text position `i` and add the threads that wait for a
    /// character (or the match) to `list`.
    fn add(&self, list: &mut Vec<usize>, seen: &mut [usize], mark: usize, pc: usize, i: usize, len: usize) {
        let mut stack = vec![pc];
        while let Some(pc) = stack.pop() {
            if seen[pc] == mark {
                continue;
            }
            seen[pc] = mark;
            match &self.prog[pc] {
                Inst::Jmp(t) => stack.push(*t),
                Inst::Split(a, b) => {
                    stack.push(*b);
                    stack.push(*a);
                }
                Inst::Start => {
                    if i == 0 {
                        stack.push(pc + 1);
                    }
                }
                Inst::End => {
                    if i == len {
                        stack.push(pc + 1);
                    }
                }
                _ => list.push(pc),
            }
        }
    }

    /// Whether the pattern matches somewhere in `t`. Linear in the text length times the
    /// pattern length (a simulation of all threads at once, no backtracking); a pair that
    /// would need more than `MAX_STEPS` steps is refused.
    pub fn find(&self, t: &str) -> Result<bool, String> {
        let t: Vec<char> = t.chars().collect();
        if t.len().saturating_add(1).saturating_mul(self.prog.len()) > MAX_STEPS {
            return Err("54000:the text is too long for this regular expression".into());
        }
        let mut seen = vec![usize::MAX; self.prog.len()];
        let mut mark = 0;
        let mut cur: Vec<usize> = vec![];
        let mut next: Vec<usize> = vec![];
        for i in 0..=t.len() {
            // A new thread starts at every position: the match may begin anywhere.
            mark += 1;
            // Threads carried over were added under the previous mark; re-adding them under
            // this one is a no-op for them, so only the new start needs the fresh mark.
            let carried = std::mem::take(&mut cur);
            seen.iter_mut().for_each(|s| *s = usize::MAX);
            for &pc in &carried {
                seen[pc] = mark;
            }
            cur = carried;
            self.add(&mut cur, &mut seen, mark, 0, i, t.len());
            if cur.iter().any(|&pc| matches!(self.prog[pc], Inst::Match)) {
                return Ok(true);
            }
            let Some(&c) = t.get(i) else { break };
            next.clear();
            mark += 1;
            seen.iter_mut().for_each(|s| *s = usize::MAX);
            for &pc in &cur {
                let ok = match &self.prog[pc] {
                    Inst::Char(x) => *x == c,
                    Inst::Any => true,
                    Inst::Class(r, neg) => r.iter().any(|&(a, b)| a <= c && c <= b) != *neg,
                    _ => false,
                };
                if ok {
                    self.add(&mut next, &mut seen, mark, pc + 1, i + 1, t.len());
                }
            }
            std::mem::swap(&mut cur, &mut next);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_of_catalog_queries() {
        let m = |p: &str, t: &str| Regex::new(p).unwrap().find(t).unwrap();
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

    #[test]
    fn nested_quantifiers_do_not_backtrack() {
        let t = format!("{}!", "a".repeat(5000));
        let start = std::time::Instant::now();
        assert!(!Regex::new("(a+)+$").unwrap().find(&t).unwrap());
        assert!(!Regex::new("(a*)*b").unwrap().find(&t).unwrap());
        assert!(Regex::new("(a|aa)+!").unwrap().find(&t).unwrap());
        assert!(start.elapsed().as_secs() < 5);
        assert!(Regex::new(&"a".repeat(MAX_PATTERN + 1)).is_err());
        assert!(Regex::new("()+x").unwrap().find("x").unwrap());
        assert!(Regex::new("^$").unwrap().find("").unwrap());
        assert!(Regex::new("(a|b)*c$").unwrap().find("abac").unwrap());
        assert!(!Regex::new("^a$").unwrap().find("ba").unwrap());
    }
}
