// SPDX-License-Identifier: Apache-2.0
//! Translator of `EXEC DLI` commands in a fixed-format COBOL program into DL/I calls.
//!
//! Each command between `EXEC DLI` and `END-EXEC` is replaced by COBOL statements that
//! build the segment search arguments (SSAs) from the command's SEGMENT, WHERE, KEYS and
//! command-code options, call `CBLTDLI` with the I/O area, and fill the DL/I interface block
//! (DIB) from the PCB mask afterwards. The commands are those of IMS Application Programming
//! APIs, "EXEC DLI commands" (GU, GN, GNP, GHU, GHN, GHNP, ISRT, REPL, DLET, CHKP, DEQ). Every
//! option or command it does not translate is an error that names it; nothing is skipped.
//!
//! Rules the translation follows, each from IBM's public documentation:
//!
//! * The keyword to command code table: IBM CICS TS, "EXEC DLI keywords and corresponding
//!   DL/I CALL command codes" (KEYS is C, INTO or FROM on a level of a path D, FIRST F, LAST L,
//!   SETPARENT P, LOCKED and LOCKCLASS Q, CURRENT V). Options of a command follow the SEGMENT
//!   they belong to (IMS Application Programming APIs, ISRT command, syntax diagram).
//! * LOCKED is the Q command code, with class A unless LOCKCLASS gives another letter (EXEC DLI
//!   Commands for CICS and IMS, chapter 4).
//! * KEYS gives the concatenated key; each segment of the path from the root is qualified by
//!   its sequence field equal to its part of the key (the DBD gives the fields).
//! * The Get commands GU, GN and GNP are issued as the Get Hold calls GHU, GHN and GHNP: IMS 9
//!   Application Programming: EXEC DLI Commands for CICS and IMS (SC18-7811), "Comparison of
//!   EXEC DLI commands and DL/I calls", note 1: "Get commands are just like Get Hold calls".
//! * REPL and DLET act on the segment the preceding Get Hold command retrieved: their call has
//!   the I/O area and no SSAs.
//! * The DIB: DIBVER X(2), DIBSTAT X(2), DIBSEGM X(8), DIBSEGLV X(2), DIBKFBL S9(4) COMP,
//!   DIBDBDNM X(8), DIBDBORG X(8) (EXEC DLI Commands for CICS and IMS, chapter 2, "Specifying
//!   the DL/I Interface Block (DIB)"). DIBVER and DIBDBORG are not filled (the manual does not
//!   say what DIBVER holds; the organization of the database is not in the PCB mask). DIBSTAT
//!   holds only the exceptional conditions the manual lists (blank, BA, BC, FH, FW, GA, GB, GD,
//!   GE, GG, GK, II, LB, NI, TG); any other status ends the program abnormally (chapter 2: the
//!   transaction or batch program abnormally terminates, a batch program with abend 1041): the
//!   translation backs out with ROLL and returns with return code 1041.
//! * The DB PCB mask: database name 8, segment level 2, status 2, processing options 4,
//!   reserved 4, segment name 8, key feedback length 4 (binary), sensitive segments 4, key
//!   feedback (Application Programming APIs, "DB PCB mask"). The I/O PCB has its status code
//!   at the same offset (10).
//! * `PCB(n)` is the n-th item of the program's `PROCEDURE DIVISION USING` list: in a BMP the
//!   I/O PCB is number 1 and the first database PCB number 2. A program without a PCB list
//!   (no `USING`, or only a test harness's own names) can have it from the library instead
//!   ([`Options::pcb_from_library`]): `CALL 'oliviadb_program_pcb'` gives the address.
//!
//! Not translated (error naming it): SCHD and TERM (a batch region schedules the PSB; they are
//! CICS commands), every other command, the DEDB subset pointer options (MOVENEXT, GETFIRST,
//! SET, SETCOND, SETZERO), OFFSET, and free-format source.

use oliviadb_dli::dbd::Dbd;
use std::path::PathBuf;

/// An error with the source line (1-based) of the command it concerns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub line: usize,
    pub message: String,
}

type R<T> = Result<T, Error>;

fn err<T>(line: usize, m: impl Into<String>) -> R<T> {
    Err(Error { line, message: m.into() })
}

/// What the translator needs besides the source: the DBDs, for KEYS and for field lengths
/// the command does not give (FIELDLENGTH).
#[derive(Default)]
pub struct Options {
    pub dbds: Vec<Dbd>,
    /// Ask the library for `PCB(n)` in a program whose `PROCEDURE DIVISION` has no PCB list
    /// (`oliviadb_program_pcb`); a program with a list keeps its list.
    pub pcb_from_library: bool,
    /// With `pcb_from_library`: names in the `USING` list that begin with one of these (a test
    /// harness's own items, such as `CBLT-`) are not PCBs.
    pub not_pcb: Vec<String>,
}

impl Options {
    /// Parse every `*.dbd` file of the directories.
    pub fn from_dirs(dirs: &[PathBuf]) -> Result<Options, String> {
        let mut o = Options::default();
        for d in dirs {
            let rd = std::fs::read_dir(d).map_err(|e| format!("{}: {e}", d.display()))?;
            let mut files: Vec<PathBuf> =
                rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("dbd"))).collect();
            files.sort();
            for f in files {
                let text = std::fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
                o.dbds.push(Dbd::parse(&text).map_err(|e| format!("{}: {e:?}", f.display()))?);
            }
        }
        Ok(o)
    }

    fn segment(&self, name: &str, line: usize) -> R<Option<(&Dbd, usize)>> {
        let mut found = None;
        for d in &self.dbds {
            if let Some(i) = d.segment(name) {
                if found.is_some() {
                    return err(line, format!("segment {name} is in more than one DBD; give only the DBD that holds it"));
                }
                found = Some((d, i));
            }
        }
        Ok(found)
    }
}

// ---------- lexer ----------

#[derive(Debug, Clone, PartialEq)]
enum T {
    Word(String),
    Num(String),
    /// A literal as written, with its quotes.
    Str(String),
    Lp,
    Rp,
    Comma,
    Colon,
    Op(String),
}

fn lex(text: &str, line: usize) -> R<Vec<T>> {
    let ch: Vec<char> = text.chars().collect();
    let mut out = vec![];
    let mut i = 0;
    while i < ch.len() {
        let c = ch[i];
        if c.is_whitespace() || c == ';' {
            i += 1;
        } else if c == '\'' || c == '"' {
            let mut s = String::from(c);
            i += 1;
            loop {
                match ch.get(i) {
                    None => return err(line, "unterminated literal in EXEC DLI"),
                    Some(&x) if x == c => {
                        s.push(c);
                        i += 1;
                        if ch.get(i) == Some(&c) {
                            s.push(c);
                            i += 1;
                        } else {
                            break;
                        }
                    }
                    Some(&x) => {
                        s.push(x);
                        i += 1;
                    }
                }
            }
            out.push(T::Str(s));
        } else if c == '(' {
            out.push(T::Lp);
            i += 1;
        } else if c == ')' {
            out.push(T::Rp);
            i += 1;
        } else if c == ',' {
            out.push(T::Comma);
            i += 1;
        } else if c == ':' {
            out.push(T::Colon);
            i += 1;
        } else if "=<>^&|".contains(c) {
            let mut s = c.to_string();
            while let Some(&n) = ch.get(i + 1) {
                if "=<>".contains(n) && s.len() < 2 {
                    s.push(n);
                    i += 1;
                } else {
                    break;
                }
            }
            i += 1;
            out.push(T::Op(s));
        } else if c.is_ascii_digit() {
            let mut s = String::new();
            while i < ch.len() && ch[i].is_ascii_digit() {
                s.push(ch[i]);
                i += 1;
            }
            // A word that starts with digits (a data name such as 1ABC) is not an EXEC DLI form.
            out.push(T::Num(s));
        } else if c.is_alphanumeric() || "-_#@$".contains(c) || c == '.' {
            let mut s = String::new();
            while i < ch.len() && (ch[i].is_alphanumeric() || "-_#@$.".contains(ch[i])) {
                s.push(ch[i]);
                i += 1;
            }
            out.push(T::Word(s));
        } else {
            return err(line, format!("EXEC DLI: unexpected character {c:?}"));
        }
    }
    Ok(out)
}

/// Source text of a run of tokens (an operand).
fn render(toks: &[T]) -> String {
    let mut s = String::new();
    for (k, t) in toks.iter().enumerate() {
        let (txt, tight) = match t {
            T::Word(w) | T::Num(w) | T::Str(w) | T::Op(w) => (w.as_str(), false),
            T::Lp => ("(", true),
            T::Rp => (")", true),
            T::Comma => (",", true),
            T::Colon => (":", true),
        };
        let prev_open = k > 0 && matches!(toks[k - 1], T::Lp | T::Colon);
        let prev_name = k > 0 && matches!(toks[k - 1], T::Word(_) | T::Rp);
        if k > 0 && !prev_open && !(tight && !matches!(t, T::Lp)) && !(matches!(t, T::Lp) && prev_name) {
            s.push(' ');
        }
        if matches!(t, T::Comma) {
            s.push_str(", ");
            continue;
        }
        s.push_str(txt);
    }
    s
}

#[derive(Debug, Clone)]
enum Opd {
    Data(String),
    Lit(String),
    Num(String),
}

impl Opd {
    fn text(&self) -> &str {
        match self {
            Opd::Data(s) | Opd::Lit(s) | Opd::Num(s) => s,
        }
    }
}

fn operand(toks: &[T], line: usize, what: &str) -> R<Opd> {
    match toks {
        [] => err(line, format!("EXEC DLI: empty argument of {what}")),
        [T::Num(n)] => Ok(Opd::Num(n.clone())),
        [T::Str(s)] => Ok(Opd::Lit(s.clone())),
        [T::Word(_), ..] => Ok(Opd::Data(render(toks))),
        _ => err(line, format!("EXEC DLI: {what}: not a data name, number or literal: {}", render(toks))),
    }
}

// ---------- commands ----------

struct Opt {
    name: String,
    arg: Option<Vec<T>>,
}

struct Cmd {
    verb: &'static str,
    opts: Vec<Opt>,
    line: usize,
}

fn verb_of(words: &[String], line: usize) -> R<&'static str> {
    let j = words.join(" ").to_ascii_uppercase();
    Ok(match j.as_str() {
        "GU" | "GET UNIQUE" => "GU",
        "GN" | "GET NEXT" => "GN",
        "GNP" | "GET NEXT IN PARENT" => "GNP",
        "GHU" | "GET HOLD UNIQUE" => "GHU",
        "GHN" | "GET HOLD NEXT" => "GHN",
        "GHNP" | "GET HOLD NEXT IN PARENT" => "GHNP",
        "ISRT" | "INSERT" => "ISRT",
        "DLET" | "DELETE" => "DLET",
        "REPL" | "REPLACE" => "REPL",
        "CHKP" | "CHECKPOINT" => "CHKP",
        "DEQ" | "DEQUEUE" => "DEQ",
        "SCHD" | "SCHEDULE" | "TERM" | "TERMINATE" => {
            return err(line, format!("EXEC DLI {j}: not translated: SCHD and TERM are CICS commands; a batch region schedules the PSB"));
        }
        _ => return err(line, format!("EXEC DLI {j}: command not translated")),
    })
}

const FLAGS: &[&str] = &["FIRST", "LAST", "CURRENT", "VARIABLE", "SETPARENT", "LOCKED"];

fn parse_cmd(text: &str, line: usize) -> R<Cmd> {
    let toks = lex(text, line)?;
    let mut i = 0;
    let mut vw = vec![];
    while let Some(T::Word(w)) = toks.get(i) {
        let u = w.to_ascii_uppercase();
        if u == "USING" || matches!(toks.get(i + 1), Some(T::Lp)) || FLAGS.contains(&u.as_str()) {
            break;
        }
        vw.push(w.clone());
        i += 1;
    }
    let verb = verb_of(&vw, line)?;
    let mut opts = vec![];
    while i < toks.len() {
        let T::Word(name) = &toks[i] else {
            return err(line, format!("EXEC DLI {verb}: unexpected {:?}", toks[i]));
        };
        let name = name.to_ascii_uppercase();
        i += 1;
        if name == "USING" {
            continue;
        }
        if !matches!(toks.get(i), Some(T::Lp)) {
            opts.push(Opt { name, arg: None });
            continue;
        }
        let start = i + 1;
        let mut depth = 1;
        let mut e = start;
        while e < toks.len() && depth > 0 {
            match toks[e] {
                T::Lp => depth += 1,
                T::Rp => depth -= 1,
                _ => {}
            }
            e += 1;
        }
        if depth != 0 {
            return err(line, format!("EXEC DLI {verb}: unbalanced parentheses"));
        }
        opts.push(Opt { name, arg: Some(toks[start..e - 1].to_vec()) });
        i = e;
    }
    Ok(Cmd { verb, opts, line })
}

// ---------- the call ----------

enum Nm {
    Lit(String),
    Dyn(String),
}

struct Cond {
    join: Option<char>,
    field: String,
    op: &'static str,
    value: Opd,
    len: Option<usize>,
}

#[derive(Default)]
struct Level {
    name: Option<Nm>,
    codes: String,
    locked: bool,
    lockclass: Option<char>,
    conds: Vec<Cond>,
    keys: Option<(String, Option<String>)>,
    into: Option<String>,
    from: Option<String>,
    seglen: Option<Opd>,
    fieldlens: Vec<usize>,
    variable: bool,
}

struct Gen<'a> {
    opts: &'a Options,
    pcbs: Vec<String>,
    k: usize,
    ws: Vec<String>,
    need_io: bool,
    /// `PCB(n)` is asked of the library ([`Options::pcb_from_library`]).
    from_library: bool,
}

const OK_STATUS: &[&str] = &["BA", "BC", "FH", "FW", "GA", "GB", "GD", "GE", "GG", "GK", "II", "LB", "NI", "TG"];

fn relop(s: &str, line: usize) -> R<&'static str> {
    Ok(match s.to_ascii_uppercase().as_str() {
        "=" | "==" | "EQ" => "EQ",
        ">" | "GT" => "GT",
        "<" | "LT" => "LT",
        ">=" | "=>" | "GE" => "GE",
        "<=" | "=<" | "LE" => "LE",
        "^=" | "<>" | "NE" => "NE",
        o => return err(line, format!("EXEC DLI WHERE: relational operator {o}")),
    })
}

fn where_conds(arg: &[T], line: usize, first_join: bool) -> R<Vec<Cond>> {
    let mut out = vec![];
    let mut i = 0;
    let mut join = None;
    while i < arg.len() {
        if !out.is_empty() || first_join {
            join = Some(match &arg[i] {
                T::Word(w) if w.eq_ignore_ascii_case("AND") => '&',
                T::Word(w) if w.eq_ignore_ascii_case("OR") => '|',
                T::Op(o) if o == "&" => '&',
                T::Op(o) if o == "|" => '|',
                o => return err(line, format!("EXEC DLI WHERE: expected AND or OR, got {o:?}")),
            });
            i += 1;
        }
        let Some(T::Word(field)) = arg.get(i) else {
            return err(line, "EXEC DLI WHERE: field name expected");
        };
        i += 1;
        let op = match arg.get(i) {
            Some(T::Op(o)) | Some(T::Word(o)) => relop(o, line)?,
            _ => return err(line, "EXEC DLI WHERE: relational operator expected"),
        };
        i += 1;
        let vs = i;
        let mut depth = 0;
        while i < arg.len() {
            match &arg[i] {
                T::Lp => depth += 1,
                T::Rp => depth -= 1,
                T::Word(w) if depth == 0 && (w.eq_ignore_ascii_case("AND") || w.eq_ignore_ascii_case("OR")) => break,
                T::Op(o) if depth == 0 && (o == "&" || o == "|") => break,
                _ => {}
            }
            i += 1;
        }
        if vs == i {
            return err(line, "EXEC DLI WHERE: value expected");
        }
        out.push(Cond {
            join: if out.is_empty() { None } else { join },
            field: field.to_ascii_uppercase(),
            op,
            value: operand(&arg[vs..i], line, "WHERE")?,
            len: None,
        });
    }
    Ok(out)
}

impl Gen<'_> {
    fn abort(&self, msg: &str) -> Vec<String> {
        // ROLL backs out to the last commit point and ends the unit of work abnormally, as the
        // abend does in IMS; a GOBACK alone is a normal end and commits.
        vec![format!("DISPLAY {msg} UPON SYSERR"), "CALL 'CBLTDLI' USING BY CONTENT 'ROLL'".into(), "MOVE 1041 TO RETURN-CODE".into(), "GOBACK".into()]
    }

    /// Statements that make DLI-PCB the PCB `n` of the program's list (1-based).
    fn set_pcb(&self, n: Option<&Opd>, line: usize, verb: &str) -> R<Vec<String>> {
        if self.from_library {
            let n = match n {
                None => "1".to_string(),
                Some(Opd::Num(v)) => v.clone(),
                Some(Opd::Data(d)) => d.clone(),
                Some(Opd::Lit(_)) => return err(line, format!("EXEC DLI {verb}: PCB needs a number or a data name")),
            };
            let mut v = vec![
                format!("MOVE {n} TO DLI-PCBNO"),
                "CALL 'oliviadb_program_pcb' USING DLI-PCBNO DLI-PCBPTR RETURNING DLI-RC".into(),
                "IF DLI-RC NOT = 0".into(),
            ];
            for s in self.abort(&format!("'EXEC DLI {verb}: PCB number ' DLI-PCBNO ' is not in the program PCB list'")) {
                v.push(format!("  {s}"));
            }
            v.push("END-IF".into());
            v.push("SET ADDRESS OF DLI-PCB TO DLI-PCBPTR".into());
            return Ok(v);
        }
        if self.pcbs.is_empty() {
            return err(
                line,
                format!(
                    "EXEC DLI {verb}: the PROCEDURE DIVISION has no USING list to take PCB(n) from; translate with --pcb-from-library, which asks the library for the address"
                ),
            );
        }
        let set = |name: &str| format!("SET ADDRESS OF DLI-PCB TO ADDRESS OF {name}");
        match n {
            None => Ok(vec![set(&self.pcbs[0])]),
            Some(Opd::Num(v)) => {
                let i: usize = v.parse().unwrap_or(0);
                match i.checked_sub(1).and_then(|i| self.pcbs.get(i)) {
                    Some(name) => Ok(vec![set(name)]),
                    None => err(line, format!("EXEC DLI {verb}: PCB({v}) is not in the USING list ({} items)", self.pcbs.len())),
                }
            }
            Some(Opd::Data(d)) => {
                let mut v = vec![format!("EVALUATE {d}")];
                for (i, p) in self.pcbs.iter().enumerate() {
                    v.push(format!("  WHEN {} {}", i + 1, set(p)));
                }
                v.push("  WHEN OTHER".into());
                for s in self.abort(&format!("'EXEC DLI {verb}: PCB number ' {d} ' is not in the program PCB list'")) {
                    v.push(format!("    {s}"));
                }
                v.push("END-EVALUATE".into());
                Ok(v)
            }
            Some(Opd::Lit(_)) => err(line, format!("EXEC DLI {verb}: PCB needs a number or a data name")),
        }
    }

    /// After the call: the DIB from the mask, the exceptional conditions, the errors.
    fn after_call(&self, verb: &str, full: bool) -> Vec<String> {
        let mut v: Vec<String> = vec!["IF DLI-RC < 0".into()];
        for s in self.abort(&format!("'EXEC DLI {verb}: the DL/I call failed, return ' DLI-RC")) {
            v.push(format!("  {s}"));
        }
        v.push("END-IF".into());
        v.push("MOVE DLI-PCB-STATUS TO DIBSTAT".into());
        if full {
            v.push("MOVE DLI-PCB-DBD TO DIBDBDNM".into());
            v.push("MOVE DLI-PCB-LEVEL TO DIBSEGLV".into());
            v.push("MOVE DLI-PCB-SEGNAME TO DIBSEGM".into());
            v.push("MOVE DLI-PCB-KFBLEN TO DIBKFBL".into());
        }
        v.push("EVALUATE DIBSTAT".into());
        v.push("  WHEN '  '".into());
        for s in OK_STATUS {
            v.push(format!("  WHEN '{s}'"));
        }
        v.push("    CONTINUE".into());
        v.push("  WHEN OTHER".into());
        for s in self.abort(&format!("'EXEC DLI {verb}: DL/I status ' DIBSTAT")) {
            v.push(format!("    {s}"));
        }
        v.push("END-EVALUATE".into());
        v
    }

    fn command(&mut self, c: &Cmd) -> R<Vec<String>> {
        self.k += 1;
        if c.verb == "CHKP" {
            return self.chkp(c);
        }
        if c.verb == "DEQ" {
            return self.deq(c);
        }
        let line = c.line;
        let verb = c.verb;
        let get = matches!(verb, "GU" | "GN" | "GNP" | "GHU" | "GHN" | "GHNP");
        let mut pcb: Option<Opd> = None;
        let mut levels: Vec<Level> = vec![];
        let mut feedback: Option<String> = None;
        let mut feedback_len: Option<Opd> = None;
        let mut pending_fieldlen: Vec<(usize, usize)> = vec![];
        for o in &c.opts {
            let name = o.name.as_str();
            let arg = o.arg.as_deref();
            let need = || arg.ok_or_else(|| Error { line, message: format!("EXEC DLI {verb}: {name} needs an argument") });
            match name {
                "PCB" => pcb = Some(operand(need()?, line, "PCB")?),
                "KEYFEEDBACK" => {
                    if !get {
                        return err(line, format!("EXEC DLI {verb}: KEYFEEDBACK is for retrieval commands"));
                    }
                    feedback = Some(render(need()?));
                }
                "FEEDBACKLEN" => feedback_len = Some(operand(need()?, line, "FEEDBACKLEN")?),
                "SEGMENT" => {
                    let a = need()?;
                    let nm = match a {
                        [T::Lp, inner @ .., T::Rp] => Nm::Dyn(render(inner)),
                        [T::Word(w)] | [T::Str(w)] => Nm::Lit(w.trim_matches(['\'', '"']).to_ascii_uppercase()),
                        _ => return err(line, format!("EXEC DLI {verb}: SEGMENT needs a segment name or ((area))")),
                    };
                    levels.push(Level { name: Some(nm), ..Default::default() });
                }
                "INTO" | "FROM" | "SEGLENGTH" | "KEYFEEDBACK_" if levels.is_empty() => {
                    levels.push(Level::default());
                    let l = levels.last_mut().unwrap();
                    Self::level_opt(l, name, arg, line, verb, get)?;
                }
                "INTO" | "FROM" | "SEGLENGTH" | "VARIABLE" | "FIRST" | "LAST" | "CURRENT" | "SETPARENT" | "LOCKED" | "LOCKCLASS" | "WHERE" | "KEYS"
                | "KEYLENGTH" | "FIELDLENGTH" => {
                    let Some(l) = levels.last_mut() else {
                        return err(line, format!("EXEC DLI {verb}: {name} before any SEGMENT"));
                    };
                    if name == "FIELDLENGTH" {
                        for part in need()?.split(|t| *t == T::Comma) {
                            match part {
                                [T::Num(n)] => pending_fieldlen.push((levels.len() - 1, n.parse().unwrap_or(0))),
                                _ => return err(line, format!("EXEC DLI {verb}: FIELDLENGTH must be numbers, got {}", render(part))),
                            }
                        }
                    } else {
                        Self::level_opt(l, name, arg, line, verb, get)?;
                    }
                }
                other => {
                    return err(line, format!("EXEC DLI {verb}: option {other} is not translated"));
                }
            }
        }
        for (li, n) in pending_fieldlen {
            levels[li].fieldlens.push(n);
        }
        // KEYS: the path from the root to the segment, each qualified by its sequence field.
        let mut expanded: Vec<Level> = vec![];
        for mut l in levels {
            let Some((area, keylen)) = l.keys.take() else {
                expanded.push(l);
                continue;
            };
            let Some(Nm::Lit(nm)) = &l.name else {
                return err(line, format!("EXEC DLI {verb}: KEYS needs a SEGMENT named in the command"));
            };
            let Some((dbd, si)) = self.opts.segment(nm, line)? else {
                return err(line, format!("EXEC DLI {verb}: KEYS needs the DBD of segment {nm} (give --dbd DIR)"));
            };
            let path = dbd.path(si);
            let total: usize = path.iter().map(|&p| dbd.segments[p].key_len()).sum();
            if let Some(kl) = &keylen
                && kl.parse::<usize>().ok() != Some(total)
            {
                return err(line, format!("EXEC DLI {verb}: KEYLENGTH({kl}) is not the concatenated key length {total} of {nm} in {}", dbd.name));
            }
            let mut off = 0;
            for (m, &p) in path.iter().enumerate() {
                let seg = &dbd.segments[p];
                let Some(f) = seg.seq_field() else {
                    return err(line, format!("EXEC DLI {verb}: segment {} has no sequence field for KEYS", seg.name));
                };
                let last = m + 1 == path.len();
                let mut lv = Level {
                    name: Some(Nm::Lit(seg.name.clone())),
                    conds: vec![Cond {
                        join: None,
                        field: f.name.clone(),
                        op: "EQ",
                        value: Opd::Data(format!("{area}({}:{})", off + 1, f.len)),
                        len: Some(f.len),
                    }],
                    ..Default::default()
                };
                off += f.len;
                if last {
                    lv.codes = std::mem::take(&mut l.codes);
                    lv.locked = l.locked;
                    lv.lockclass = l.lockclass;
                    lv.into = l.into.take();
                    lv.from = l.from.take();
                    lv.seglen = l.seglen.take();
                    lv.variable = l.variable;
                }
                expanded.push(lv);
            }
        }
        let levels = expanded;
        if levels.is_empty() {
            return err(line, format!("EXEC DLI {verb}: no SEGMENT, INTO or FROM"));
        }
        let mut st: Vec<String> = self.set_pcb(pcb.as_ref(), line, verb)?;
        let last = levels.len() - 1;
        let paths = levels.len() > 1;
        let has_area = |l: &Level| if get { l.into.is_some() } else { l.from.is_some() };

        // SSAs.
        let mut ssa_names: Vec<String> = vec![];
        if !matches!(verb, "REPL" | "DLET") {
            for (n, l) in levels.iter().enumerate() {
                let Some(nm) = &l.name else { continue };
                let base = format!("DLI-S{}-{}", self.k, n + 1);
                let mut codes = l.codes.clone();
                if l.locked || l.lockclass.is_some() {
                    codes.push('Q');
                    codes.push(l.lockclass.unwrap_or('A'));
                }
                if paths && n != last && has_area(l) {
                    codes.push('D');
                }
                self.ws.push(format!("       01 {base}."));
                match nm {
                    Nm::Lit(s) => self.ws.push(format!("           05 FILLER PIC X(8) VALUE '{:<8}'.", s.chars().take(8).collect::<String>())),
                    Nm::Dyn(a) => {
                        self.ws.push(format!("           05 {base}-N PIC X(8)."));
                        st.push(format!("MOVE {a}(1:8) TO {base}-N"));
                    }
                }
                if !codes.is_empty() {
                    self.ws.push("           05 FILLER PIC X VALUE '*'.".into());
                    self.ws.push(format!("           05 FILLER PIC X({}) VALUE '{codes}'.", codes.len()));
                }
                if l.conds.is_empty() {
                    self.ws.push("           05 FILLER PIC X VALUE ' '.".into());
                } else {
                    self.ws.push("           05 FILLER PIC X VALUE '('.".into());
                    for (m, c) in l.conds.iter().enumerate() {
                        if let Some(j) = c.join {
                            self.ws.push(format!("           05 FILLER PIC X VALUE '{j}'."));
                        }
                        let seg_field = match nm {
                            Nm::Lit(s) => self.opts.segment(s, line)?.and_then(|(d, i)| d.segments[i].field(&c.field).map(|f| f.len)),
                            Nm::Dyn(_) => None,
                        };
                        let len = c.len.or_else(|| l.fieldlens.get(m).copied()).or(seg_field).or(match &c.value {
                            Opd::Lit(s) => Some(s.len() - 2),
                            _ => None,
                        });
                        let Some(len) = len else {
                            return err(
                                line,
                                format!("EXEC DLI {verb}: the length of field {} is not known: give FIELDLENGTH or the DBD (--dbd DIR)", c.field),
                            );
                        };
                        self.ws.push(format!("           05 FILLER PIC X(8) VALUE '{:<8}'.", c.field));
                        self.ws.push(format!("           05 FILLER PIC X(2) VALUE '{}'.", c.op));
                        self.ws.push(format!("           05 {base}-V{} PIC X({len}).", m + 1));
                        let src = match &c.value {
                            Opd::Lit(s) => s.clone(),
                            Opd::Num(_) => {
                                return err(line, format!("EXEC DLI {verb}: WHERE value {} is a number; use a data name or a quoted literal", c.value.text()));
                            }
                            Opd::Data(d) if c.len.is_some() => d.clone(),
                            Opd::Data(d) => format!("{d}(1:{len})"),
                        };
                        st.push(format!("MOVE {src} TO {base}-V{}", m + 1));
                    }
                    self.ws.push("           05 FILLER PIC X VALUE ')'.".into());
                }
                ssa_names.push(base);
            }
        }

        // The I/O area.
        let areas: Vec<(usize, &Level)> = levels.iter().enumerate().filter(|(_, l)| has_area(l)).collect();
        if !get && areas.is_empty() {
            return err(line, format!("EXEC DLI {verb}: FROM is needed"));
        }
        if matches!(verb, "REPL" | "DLET") && areas.len() != levels.len() {
            return err(line, format!("EXEC DLI {verb}: every SEGMENT of a path needs a FROM"));
        }
        // A path insert inserts every segment from the first one with FROM down (the D command
        // code: IMS Application Programming APIs, "D command code", "Inserting a sequence of
        // segments"), each from the I/O area: a level below it without FROM would take the
        // next one's data.
        if verb == "ISRT"
            && let Some(&(first, _)) = areas.first()
            && levels[first..].iter().any(|l| !has_area(l))
        {
            return err(line, format!("EXEC DLI {verb}: every SEGMENT below the first one with FROM needs a FROM"));
        }
        let buffered = areas.len() > 1 || areas.iter().any(|(_, l)| l.seglen.is_some());
        if buffered && areas.iter().any(|(_, l)| l.variable) && areas.len() > 1 {
            return err(line, format!("EXEC DLI {verb}: VARIABLE in a path command is not translated"));
        }
        let seglen_stmt = |l: &Level, area: &str| -> String {
            match &l.seglen {
                Some(s) => format!("MOVE {} TO DLI-LEN", s.text()),
                None => format!("MOVE FUNCTION LENGTH({area}) TO DLI-LEN"),
            }
        };
        let io_arg: String;
        if !buffered && areas.len() == 1 {
            io_arg = if get { areas[0].1.into.clone().unwrap() } else { areas[0].1.from.clone().unwrap() };
        } else {
            self.need_io = true;
            io_arg = "DLI-IO".into();
            if !get {
                st.push("MOVE 1 TO DLI-OFF".into());
                for (_, l) in &areas {
                    let a = l.from.clone().unwrap();
                    st.push(seglen_stmt(l, &a));
                    st.push(format!("MOVE {a}(1:DLI-LEN) TO DLI-IO(DLI-OFF:DLI-LEN)"));
                    st.push("ADD DLI-LEN TO DLI-OFF".into());
                }
            }
        }
        // The Get commands of EXEC DLI hold the segment: "Get commands are just like Get Hold
        // calls" (IMS 9 Application Programming: EXEC DLI Commands for CICS and IMS,
        // "Comparison of EXEC DLI commands and DL/I calls", note 1, SC18-7811; CICS TS 5.5,
        // "Comparing EXEC DLI commands and DL/I calls", https://ibm.com/support/knowledgecenter/en/SSGMCP_5.5.0/applications/developing/database/dfht43t.html:
        // GU, GN, GNP correspond to GHU, GHN, GHNP). So a later REPL or DLET is valid.
        let func = match verb {
            "GU" => "GHU",
            "GN" => "GHN",
            "GNP" => "GHNP",
            v => v,
        };
        st.push(format!("MOVE '{func:<4}' TO DLI-FUNC"));
        let mut call = format!("CALL 'CBLTDLI' USING DLI-FUNC DLI-PCB {io_arg}");
        for s in &ssa_names {
            call.push(' ');
            call.push_str(s);
        }
        call.push_str(" RETURNING DLI-RC");
        st.push(call);
        st.extend(self.after_call(verb, true));
        // Retrieved segments to the INTO areas, then the key feedback.
        if get && buffered {
            st.push("IF DIBSTAT = '  ' OR 'GA' OR 'GK'".into());
            st.push("  MOVE 1 TO DLI-OFF".into());
            for (_, l) in &areas {
                let a = l.into.clone().unwrap();
                st.push(format!("  {}", seglen_stmt(l, &a)));
                st.push(format!("  MOVE DLI-IO(DLI-OFF:DLI-LEN) TO {a}(1:DLI-LEN)"));
                st.push("  ADD DLI-LEN TO DLI-OFF".into());
            }
            st.push("END-IF".into());
        }
        if let Some(fb) = feedback {
            let cap = match &feedback_len {
                Some(n) => n.text().to_string(),
                None => format!("FUNCTION LENGTH({fb})"),
            };
            st.push("IF DLI-PCB-KFBLEN > 0".into());
            st.push("  MOVE DLI-PCB-KFBLEN TO DLI-LEN".into());
            st.push(format!("  IF DLI-LEN > {cap} MOVE {cap} TO DLI-LEN END-IF"));
            st.push(format!("  MOVE DLI-PCB-KFB(1:DLI-LEN) TO {fb}(1:DLI-LEN)"));
            st.push("END-IF".into());
        }
        Ok(st)
    }

    fn level_opt(l: &mut Level, name: &str, arg: Option<&[T]>, line: usize, verb: &str, get: bool) -> R<()> {
        let need = || arg.ok_or_else(|| Error { line, message: format!("EXEC DLI {verb}: {name} needs an argument") });
        match name {
            "INTO" => {
                if !get {
                    return err(line, format!("EXEC DLI {verb}: INTO is for retrieval commands (use FROM)"));
                }
                l.into = Some(render(need()?));
            }
            "FROM" => {
                if get {
                    return err(line, format!("EXEC DLI {verb}: FROM is not for retrieval commands (use INTO)"));
                }
                l.from = Some(render(need()?));
            }
            "SEGLENGTH" => l.seglen = Some(operand(need()?, line, "SEGLENGTH")?),
            "KEYS" => l.keys = Some((render(need()?), None)),
            "KEYLENGTH" => match &mut l.keys {
                Some(k) => match need()? {
                    [T::Num(n)] => k.1 = Some(n.clone()),
                    _ => return err(line, format!("EXEC DLI {verb}: KEYLENGTH must be a number")),
                },
                None => return err(line, format!("EXEC DLI {verb}: KEYLENGTH without KEYS")),
            },
            "WHERE" => {
                if l.keys.is_some() {
                    return err(line, format!("EXEC DLI {verb}: WHERE and KEYS on one SEGMENT"));
                }
                if !l.conds.is_empty() {
                    return err(line, format!("EXEC DLI {verb}: WHERE twice on one SEGMENT"));
                }
                l.conds = where_conds(need()?, line, false)?;
            }
            "VARIABLE" => l.variable = true,
            "FIRST" => l.codes.push('F'),
            "LAST" => l.codes.push('L'),
            "CURRENT" => l.codes.push('V'),
            "SETPARENT" => l.codes.push('P'),
            "LOCKED" => l.locked = true,
            "LOCKCLASS" => match need()? {
                [T::Word(w)] | [T::Str(w)]
                    if w.trim_matches(['\'', '"']).len() == 1
                        && ('A'..='J').contains(&w.trim_matches(['\'', '"']).to_ascii_uppercase().chars().next().unwrap()) =>
                {
                    l.lockclass = w.trim_matches(['\'', '"']).to_ascii_uppercase().chars().next();
                }
                _ => return err(line, format!("EXEC DLI {verb}: LOCKCLASS is a class letter, A to J")),
            },
            _ => unreachable!("{name}"),
        }
        Ok(())
    }

    /// `EXEC DLI DEQ LOCKCLASS(data_value)`: the DEQ call on the I/O PCB with the class in a
    /// one-byte I/O area. "data_value is a 1-byte alphabetic character in the range of B to J
    /// ... If the option is not followed by a letter (B-J), EXECDLI sets a status code of GL
    /// and initiates an ABENDU1041" (IMS Application Programming APIs, IMS 15.5, "DEQ
    /// command"): another value is handed on as one the call refuses.
    fn deq(&mut self, c: &Cmd) -> R<Vec<String>> {
        let line = c.line;
        let mut class = None;
        for o in &c.opts {
            match (o.name.as_str(), &o.arg) {
                ("LOCKCLASS", Some(a)) => class = Some(render(a)),
                (n, _) => return err(line, format!("EXEC DLI DEQ: option {n} is not translated (only LOCKCLASS)")),
            }
        }
        let Some(class) = class else {
            return err(line, "EXEC DLI DEQ: LOCKCLASS is needed");
        };
        let area = format!("DLI-DEQ-{}", self.k);
        self.ws.push(format!("       01 {area} PIC X."));
        // The I/O PCB is the first PCB of the list.
        let mut st = self.set_pcb(None, line, "DEQ")?;
        st.push(format!("MOVE {class} TO {area}"));
        st.push(format!("IF {area} < 'B' OR {area} > 'J'"));
        st.push(format!("    MOVE '?' TO {area}"));
        st.push("END-IF".into());
        st.push("MOVE 'DEQ ' TO DLI-FUNC".into());
        st.push(format!("CALL 'CBLTDLI' USING DLI-FUNC DLI-PCB {area} RETURNING DLI-RC"));
        st.extend(self.after_call("DEQ", false));
        Ok(st)
    }

    fn chkp(&mut self, c: &Cmd) -> R<Vec<String>> {
        let line = c.line;
        let mut id = None;
        for o in &c.opts {
            match (o.name.as_str(), &o.arg) {
                ("ID", Some(a)) => id = Some(render(a)),
                (n, _) => return err(line, format!("EXEC DLI CHKP: option {n} is not translated (only ID)")),
            }
        }
        let Some(id) = id else {
            return err(line, "EXEC DLI CHKP: ID is needed");
        };
        // The I/O PCB is the first PCB of the list.
        let mut st = self.set_pcb(None, line, "CHKP")?;
        st.push("MOVE 'CHKP' TO DLI-FUNC".into());
        st.push(format!("CALL 'CBLTDLI' USING DLI-FUNC DLI-PCB {id} RETURNING DLI-RC"));
        st.extend(self.after_call("CHKP", false));
        Ok(st)
    }
}

// ---------- the source ----------

fn is_comment(l: &str) -> bool {
    matches!(l.chars().nth(6), Some('*') | Some('/'))
}

/// Columns 8 to 72 of a fixed-format line.
fn code_of(l: &str) -> String {
    l.chars().skip(7).take(65).collect()
}

fn find_exec_dli(code: &str) -> Option<usize> {
    let up = code.to_ascii_uppercase();
    let b = up.as_bytes();
    let mut from = 0;
    while let Some(p) = up[from..].find("EXEC") {
        let s = from + p;
        let before_ok = s == 0 || !(b[s - 1].is_ascii_alphanumeric() || b[s - 1] == b'-');
        let rest = up[s + 4..].trim_start();
        if before_ok
            && rest.starts_with("DLI")
            && !rest[3..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '-')
            && up[s + 4..].starts_with(char::is_whitespace)
        {
            return Some(s);
        }
        from = s + 4;
    }
    None
}

/// Wrap a statement line at column 72: `indent` spaces first, breaks between tokens.
fn wrap(indent: usize, text: &str, out: &mut Vec<String>) {
    let mut cur = " ".repeat(indent);
    let mut first = true;
    let mut tokens: Vec<String> = vec![];
    let mut t = String::new();
    let mut q: Option<char> = None;
    for c in text.chars() {
        match q {
            Some(qc) => {
                t.push(c);
                if c == qc {
                    q = None;
                }
            }
            None if c == '\'' || c == '"' => {
                q = Some(c);
                t.push(c);
            }
            None if c == ' ' => {
                if !t.is_empty() {
                    tokens.push(std::mem::take(&mut t));
                }
            }
            None => t.push(c),
        }
    }
    if !t.is_empty() {
        tokens.push(t);
    }
    for tok in tokens {
        if !first && cur.len() + 1 + tok.len() > 72 {
            out.push(std::mem::replace(&mut cur, " ".repeat(indent + 4)));
            first = true;
        }
        if !first {
            cur.push(' ');
        }
        cur.push_str(&tok);
        first = false;
    }
    out.push(cur);
}

/// Translate the EXEC DLI commands of a fixed-format COBOL source.
pub fn translate(source: &str, opts: &Options) -> R<String> {
    translate_mapped(source, opts).map(|(t, _)| t)
}

/// Like [`translate`], and also the 1-based line of the original source each output line
/// comes from (a generated line carries the line of the command or section it belongs to), so
/// that messages of a later compiler can be pointed back at the original text.
pub fn translate_mapped(source: &str, opts: &Options) -> R<(String, Vec<usize>)> {
    let lines: Vec<&str> = source.lines().collect();
    if lines.iter().any(|l| l.trim_start().to_ascii_uppercase().starts_with(">>SOURCE") && l.to_ascii_uppercase().contains("FREE")) {
        return err(1, "free-format source is not translated (fixed format only)");
    }
    // The PROCEDURE DIVISION USING list, and where the data sections are.
    let mut pcbs: Vec<String> = vec![];
    let (mut ws_hdr, mut link_hdr, mut proc_line) = (None, None, None);
    let mut has_dib = false;
    for (i, l) in lines.iter().enumerate() {
        if is_comment(l) {
            continue;
        }
        let code = code_of(l).trim().to_ascii_uppercase();
        if code.starts_with("WORKING-STORAGE SECTION") {
            ws_hdr.get_or_insert(i);
        } else if code.starts_with("LINKAGE SECTION") {
            link_hdr.get_or_insert(i);
        } else if code.starts_with("PROCEDURE DIVISION") && proc_line.is_none() {
            proc_line = Some(i);
            let mut text = String::new();
            for l2 in &lines[i..] {
                if is_comment(l2) {
                    continue;
                }
                text.push(' ');
                text.push_str(code_of(l2).trim());
                if code_of(l2).trim_end().ends_with('.') {
                    break;
                }
            }
            let up = text.to_ascii_uppercase();
            if let Some(p) = up.find(" USING ") {
                let list = text[p + 7..].trim_end_matches('.');
                let list = list.split(" RETURNING ").next().unwrap_or(list);
                let list = list.split(" returning ").next().unwrap_or(list);
                pcbs = list
                    .split_whitespace()
                    .filter(|w| !matches!(w.to_ascii_uppercase().as_str(), "BY" | "REFERENCE" | "CONTENT" | "VALUE"))
                    .map(str::to_string)
                    .collect();
            }
        }
        if proc_line.is_none() && code.contains("DIBSTAT") {
            has_dib = true;
        }
    }

    let mut from_library = false;
    if opts.pcb_from_library {
        pcbs.retain(|name| {
            let name = name.to_ascii_uppercase();
            !opts.not_pcb.iter().any(|p| name.starts_with(&p.to_ascii_uppercase()))
        });
        from_library = pcbs.is_empty();
    }
    let mut g = Gen { opts, pcbs, k: 0, ws: vec![], need_io: false, from_library };
    let mut body: Vec<String> = vec![];
    let mut bsrc: Vec<usize> = vec![];
    let mut seen_cmd = false;
    let mut i = 0;
    // Output position of each source line, to place the section inserts.
    let mut out_index: Vec<usize> = vec![];
    while i < lines.len() {
        out_index.push(body.len());
        let l = lines[i];
        if is_comment(l) {
            body.push(l.to_string());
            bsrc.push(i + 1);
            i += 1;
            continue;
        }
        let code = code_of(l);
        let Some(p) = find_exec_dli(&code) else {
            body.push(l.to_string());
            bsrc.push(i + 1);
            i += 1;
            continue;
        };
        seen_cmd = true;
        let start_line = i + 1;
        let prefix: String = l.chars().take(7 + p).collect();
        let mut text = String::new();
        let mut cur = code.chars().skip(p).collect::<String>();
        cur = cur[4..].trim_start()[3..].to_string();
        // Columns 73 to 80 are ignored, so a command that runs past column 72 is cut there; a
        // line of the command whose text there is code (or an END-EXEC that crosses column 72) is
        // named (OliviaDB/oliviadb#985, #999). A sequence or identification field in those columns
        // is letters and digits and ends by column 80.
        let cut = |x: &str| {
            let past: String = x.chars().skip(72).collect();
            x.trim_end().chars().count() > 80
                || past.contains(['(', ')', '='])
                || (x.to_ascii_uppercase().contains("END-EXEC") && !code_of(x).to_ascii_uppercase().contains("END-EXEC"))
        };
        let past_in = |e: Error, end: usize| match (i..=end).find(|k| lines.get(*k).is_some_and(|x| !is_comment(x) && cut(x))) {
            Some(k) => Error { message: format!("{}; line {} runs past column 72, and columns 73-80 are ignored", e.message, k + 1), ..e },
            None => e,
        };
        let mut j = i;
        let trailing: String;
        loop {
            let up = cur.to_ascii_uppercase();
            if let Some(e) = up.find("END-EXEC") {
                text.push(' ');
                text.push_str(&cur[..e]);
                trailing = cur[e + 8..].trim().to_string();
                break;
            }
            text.push(' ');
            text.push_str(&cur);
            j += 1;
            loop {
                match lines.get(j) {
                    None => {
                        return Err(past_in(Error { line: start_line, message: "EXEC DLI without END-EXEC".into() }, lines.len().saturating_sub(1)));
                    }
                    Some(x) if is_comment(x) => j += 1,
                    Some(x) if x.chars().nth(6) == Some('-') => return err(j + 1, "a continuation line inside EXEC DLI is not translated"),
                    Some(_) => break,
                }
            }
            cur = code_of(lines[j]);
        }
        if find_exec_dli(&trailing).is_some() {
            return err(j + 1, "two EXEC DLI commands on one line are not translated");
        }
        let past = |e: Error| past_in(e, j);
        let cmd = parse_cmd(&text, start_line).map_err(past)?;
        let stmts = g.command(&cmd).map_err(past)?;
        if !prefix.trim().is_empty() {
            body.push(prefix.trim_end().to_string());
            bsrc.push(start_line);
        }
        let mut gl: Vec<String> = vec![];
        wrap_all(&stmts, &mut gl);
        if let Some(lastl) = gl.last_mut()
            && !trailing.is_empty()
        {
            lastl.push_str(&trailing);
        }
        body.extend(gl);
        bsrc.resize(body.len(), start_line);
        i = j + 1;
        // Lines swallowed by the command keep the position of its first.
        while out_index.len() < i {
            out_index.push(body.len());
        }
    }
    if !seen_cmd {
        return Ok((format!("{}\n", lines.join("\n")), (1..=lines.len()).collect()));
    }
    let Some(proc_line) = proc_line else {
        return err(1, "no PROCEDURE DIVISION");
    };

    // Section inserts.
    let mut ws: Vec<String> = vec![];
    if !has_dib {
        for s in [
            "       01 DLZDIB.",
            "           05 DIBVER   PIC X(2) VALUE SPACES.",
            "           05 DIBSTAT  PIC X(2) VALUE SPACES.",
            "           05 DIBSEGM  PIC X(8) VALUE SPACES.",
            "           05 DIBSEGLV PIC X(2) VALUE SPACES.",
            "           05 DIBKFBL  PIC S9(4) COMP VALUE 0.",
            "           05 DIBDBDNM PIC X(8) VALUE SPACES.",
            "           05 DIBDBORG PIC X(8) VALUE SPACES.",
        ] {
            ws.push(s.into());
        }
    }
    ws.extend(
        ["       01 DLI-FUNC PIC X(4).", "       01 DLI-RC PIC S9(9) COMP-5.", "       01 DLI-LEN PIC S9(9) COMP-5.", "       01 DLI-OFF PIC S9(9) COMP-5."]
            .map(String::from),
    );
    if g.need_io {
        ws.push("       01 DLI-IO PIC X(32000).".into());
    }
    if g.from_library {
        ws.push("       01 DLI-PCBNO PIC S9(9) COMP.".into());
        ws.push("       01 DLI-PCBPTR USAGE POINTER.".into());
    }
    ws.extend(g.ws.clone());
    let link = [
        "       01 DLI-PCB.",
        "           05 DLI-PCB-DBD PIC X(8).",
        "           05 DLI-PCB-LEVEL PIC X(2).",
        "           05 DLI-PCB-STATUS PIC X(2).",
        "           05 DLI-PCB-PROCOPT PIC X(4).",
        "           05 FILLER PIC X(4).",
        "           05 DLI-PCB-SEGNAME PIC X(8).",
        "           05 DLI-PCB-KFBLEN PIC S9(8) COMP.",
        "           05 DLI-PCB-NSEGS PIC S9(8) COMP.",
        "           05 DLI-PCB-KFB PIC X(256).",
    ]
    .map(String::from);

    let mut out: Vec<String> = vec![];
    let mut emitted = body.clone();
    let mut emitted_src = bsrc.clone();
    // Insert at output positions, last first so earlier positions stay valid.
    let pos = |src_line: usize| out_index.get(src_line).copied().unwrap_or(emitted.len());
    let mut ins: Vec<(usize, Vec<String>, usize)> = vec![];
    let hdr = |t: &str| format!("       {t}");
    match (ws_hdr, link_hdr) {
        (Some(w), Some(lk)) => {
            ins.push((pos(w + 1), ws, w + 1));
            ins.push((pos(lk + 1), link.to_vec(), lk + 1));
        }
        (Some(w), None) => {
            ins.push((pos(w + 1), ws, w + 1));
            let mut v = vec![hdr("LINKAGE SECTION.")];
            v.extend(link);
            ins.push((pos(proc_line), v, proc_line + 1));
        }
        (None, Some(lk)) => {
            let mut v = vec![hdr("WORKING-STORAGE SECTION.")];
            v.extend(ws);
            ins.push((pos(lk), v, lk + 1));
            ins.push((pos(lk + 1), link.to_vec(), lk + 1));
        }
        (None, None) => {
            let mut v = vec![hdr("WORKING-STORAGE SECTION.")];
            v.extend(ws);
            v.push(hdr("LINKAGE SECTION."));
            v.extend(link);
            ins.push((pos(proc_line), v, proc_line + 1));
        }
    }
    ins.sort_by_key(|x| std::cmp::Reverse(x.0));
    for (at, v, src) in ins {
        let tail = emitted.split_off(at);
        let tail_src = emitted_src.split_off(at);
        emitted_src.resize(emitted_src.len() + v.len(), src);
        emitted.extend(v);
        emitted.extend(tail);
        emitted_src.extend(tail_src);
    }
    out.extend(emitted);
    Ok((format!("{}\n", out.join("\n")), emitted_src))
}

fn wrap_all(stmts: &[String], out: &mut Vec<String>) {
    for s in stmts {
        let lead = s.len() - s.trim_start().len();
        wrap(11 + lead, s.trim_start(), out);
    }
}
