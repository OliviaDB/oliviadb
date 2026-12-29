// SPDX-License-Identifier: Apache-2.0
//! Database descriptions (DBD) imported from DBDGEN macro source. The statements and
//! their parameters follow the IMS "Database Utilities" manual (DBDGEN utility): DBD,
//! DATASET, SEGM, FIELD, LCHILD, XDFLD, DBDGEN, FINISH, END.

use crate::asm::{Statement, Value, statements};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    Hidam,
    Hdam,
    Hisam,
    Shisam,
    Hsam,
    Shsam,
    Index,
    Phidam,
    Phdam,
    Psindex,
    Gsam,
    Logical,
    Dedb,
    Msdb,
    Other(String),
}

impl Access {
    fn parse(s: &str) -> Access {
        match s.to_ascii_uppercase().as_str() {
            "HIDAM" => Access::Hidam,
            "HDAM" => Access::Hdam,
            "HISAM" => Access::Hisam,
            "SHISAM" => Access::Shisam,
            "HSAM" => Access::Hsam,
            "SHSAM" => Access::Shsam,
            "INDEX" => Access::Index,
            "PHIDAM" => Access::Phidam,
            "PHDAM" => Access::Phdam,
            "PSINDEX" => Access::Psindex,
            "GSAM" => Access::Gsam,
            "LOGICAL" => Access::Logical,
            "DEDB" => Access::Dedb,
            "MSDB" => Access::Msdb,
            o => Access::Other(o.to_string()),
        }
    }

    /// Whether OliviaDB stores databases of this kind as hierarchic trees in phase 0.
    pub fn is_hierarchic(&self) -> bool {
        matches!(
            self,
            Access::Hidam
                | Access::Hdam
                | Access::Hisam
                | Access::Shisam
                | Access::Phidam
                | Access::Phdam
                | Access::Hsam
                | Access::Shsam
                | Access::Dedb
                | Access::Msdb
        )
    }

    /// HSAM and SHSAM: the database is a sequential data set (read, or written by a load).
    /// HALDB: partitioned databases and partitioned secondary indexes.
    pub fn is_haldb(&self) -> bool {
        matches!(self, Access::Phidam | Access::Phdam | Access::Psindex)
    }

    pub fn is_sequential(&self) -> bool {
        matches!(self, Access::Hsam | Access::Shsam)
    }
}

/// Randomizing module parameters (RMNAME=(module, anchors, blocks, bytes)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rmname {
    pub module: String,
    /// Root anchor points per block.
    pub anchors: u32,
    /// Relative blocks in the root addressable area.
    pub blocks: u32,
    /// Maximum bytes of a database record inserted in the root addressable area.
    pub bytes: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertRule {
    First,
    Last,
    Here,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    /// Offset in the segment (0-based; START= is 1-based).
    pub start: usize,
    pub len: usize,
    /// TYPE= (C, X, P, Z, F, H, ...).
    pub ftype: u8,
    /// Sequence field: `Some(true)` unique (U), `Some(false)` multiple (M).
    pub seq: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub name: String,
    pub parent: Option<usize>,
    pub level: u8,
    /// BYTES= (maximum for variable-length segments).
    pub bytes: usize,
    /// Minimum length of a variable-length segment (BYTES=(max,min)).
    pub min_bytes: Option<usize>,
    pub fields: Vec<Field>,
    /// The system-related fields (/CK, /SX) of an index source segment: named by XDFLD
    /// statements, never by a program (System Utilities, DBDGEN "FIELD statements",
    /// systrelfldname, <https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_System_Utilities.pdf> p.119-120).
    pub sys_fields: Vec<Field>,
    /// Index of the sequence field in `fields`.
    pub seq: Option<usize>,
    pub insert_rule: InsertRule,
    /// Indexed fields (XDFLD) defined on this segment (it is their index target).
    pub xdflds: Vec<Xdfld>,
    /// LCHILD statements: (index segment name, index DBD name, INDEX= field).
    pub lchilds: Vec<(String, String, Option<String>)>,
    /// LCHILD ...,PAIR= of a logical parent: (logical child, its DBD, the segment paired
    /// with it, physically or virtually).
    pub pairs: Vec<(String, String, String)>,
    /// A logical child: its logical parent (PARENT=(..,(lparent,PHYSICAL|VIRTUAL,dbd))).
    pub lparent: Option<LParent>,
    /// Logical relationship rules (RULES=, first operand): insert, delete, replace, each
    /// b'P' (physical), b'L' (logical) or b'V' (virtual); default L, L, L.
    pub lrules: [u8; 3],
    /// SOURCE= of a virtual logical child (in a physical DBD) or of a logical DBD's
    /// segment: (segment, KEY only, DBD), one or two entries.
    pub source: Vec<Source>,
    /// DEDB: a sequential dependent (TYPE=SEQ) rather than a direct one.
    pub sequential: bool,
    /// DEDB: SSPTR=n, the number of subset pointers its parent keeps for this type.
    pub ssptr: u8,
    /// COMPRTN=: the segment edit/compression exit routine (System Utilities, SC19-4228-02,
    /// SEGM statement, COMPRTN=).
    pub comprtn: Option<String>,
    /// EXIT=: the Data Capture exit routines of the segment (its own EXIT=, else the DBD
    /// statement's); `*` is logging only (System Utilities, SC19-4228-02, DBD statement,
    /// EXIT=, p.42).
    pub exits: Vec<String>,
    /// The data set group the segment type is stored in: 0 is the primary group, where a
    /// database record is stored clustered; a type of group g > 0 is stored apart from its
    /// parent and dependents (see `docs/storage-layout.md`). From the DATASET statement that
    /// precedes the SEGM statement (System Utilities, SC19-3662-04, "DATASET statements").
    pub group: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LParent {
    pub seg: String,
    pub dbd: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub seg: String,
    pub key_only: bool,
    pub dbd: String,
}

/// An indexed field of a secondary index (XDFLD), defined under its target segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Xdfld {
    pub name: String,
    /// The index database (from the LCHILD statement before the XDFLD).
    pub index_dbd: String,
    /// The source segment (SEGMENT=; the target itself when omitted).
    pub source: String,
    pub srch: Vec<String>,
    pub subseq: Vec<String>,
    /// NULLVAL: a source whose search fields are all this byte is not indexed
    /// (`Some(b' ')` for BLANK, `Some(0)` for ZERO). The byte is ISO-8859-1 for
    /// characters; the store converts it to the database's character set.
    pub nullval: Option<NullVal>,
    /// EXTRTN=: the index maintenance exit routine that may suppress entries (System
    /// Utilities, SC19-4228-02, XDFLD statement, EXTRTN=, p.123; Exit Routines, SC19-4217-02,
    /// "Secondary Index Database Maintenance exit routine", p.107-110).
    pub extrtn: Option<String>,
}

/// NULLVAL of an XDFLD statement. IMS Version 13 System Utilities (SC19-3662), "Database
/// Description (DBD) Generation utility", XDFLD statement, NULLVAL=: a 1-byte self-defining term
/// (`X'10'`, `C'Z'`, a decimal number such as `5`, or `B'00101101'`) or the words BLANK (`C' '` or
/// `X'40'`) or ZERO (`X'00'` or 0, not `C'0'`). A number is the byte's value.
pub fn parse_nullval(v: &str) -> Result<NullVal, String> {
    let u = v.to_ascii_uppercase();
    match u.as_str() {
        "BLANK" => return Ok(NullVal::Char(b' ')),
        "ZERO" => return Ok(NullVal::Byte(0)),
        _ => {}
    }
    let quoted = |p: &str| -> Option<String> {
        let b = v.get(p.len()..)?;
        let inner = b.strip_prefix('\'')?.strip_suffix('\'')?;
        Some(inner.replace("''", "'"))
    };
    if u.starts_with("X'") {
        let h = quoted("X").ok_or("an unclosed quote")?;
        if h.len() != 2 || !h.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err("X'hh' takes two hexadecimal digits (a 1-byte value)".into());
        }
        return Ok(NullVal::Byte(u8::from_str_radix(&h, 16).unwrap()));
    }
    if u.starts_with("C'") {
        let c = quoted("C").ok_or("an unclosed quote")?;
        let mut it = c.chars();
        return match (it.next(), it.next()) {
            (Some(ch), None) if ch.is_ascii() => Ok(NullVal::Char(ch as u8)),
            _ => Err("C'c' takes one character".into()),
        };
    }
    if u.starts_with("B'") {
        let b = quoted("B").ok_or("an unclosed quote")?;
        if b.is_empty() || b.len() > 8 || !b.bytes().all(|c| c == b'0' || c == b'1') {
            return Err("B'bbbbbbbb' takes up to eight binary digits (a 1-byte value)".into());
        }
        return Ok(NullVal::Byte(u8::from_str_radix(&b, 2).unwrap()));
    }
    if !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit()) {
        return v.parse::<u8>().map(NullVal::Byte).map_err(|_| "a decimal value must fit in one byte (0 to 255)".into());
    }
    Err("a 1-byte self-defining term (X'hh', C'c', a decimal number, B'bbbbbbbb') or BLANK or ZERO".into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NullVal {
    /// A character (converted to the program's character set).
    Char(u8),
    /// A raw byte value.
    Byte(u8),
}

impl Segment {
    pub fn seq_field(&self) -> Option<&Field> {
        self.seq.map(|i| &self.fields[i])
    }

    pub fn key_len(&self) -> usize {
        self.seq_field().map_or(0, |f| f.len)
    }

    pub fn unique_key(&self) -> bool {
        self.seq_field().is_some_and(|f| f.seq == Some(true))
    }

    pub fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == name)
    }

    pub fn is_variable(&self) -> bool {
        self.min_bytes.is_some()
    }
}

/// The four kinds of main storage database (DATASET REL= of an MSDB DBD; IMS Database
/// Utilities, "MSDB database DATASET statement"; Database Administration, "Main storage
/// databases (MSDBs)").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MsdbRel {
    /// REL=NO: non-terminal-related, the key is the sequence field in the segment.
    NonRelated,
    /// REL=TERM: non-terminal-related with terminal keys (an LTERM name, not stored in
    /// the segment).
    TermKeys,
    /// REL=(FIXED,..): terminal-related fixed.
    Fixed,
    /// REL=(DYNAMIC,..): terminal-related dynamic.
    Dynamic,
}

impl MsdbRel {
    /// Whether the key is an LTERM name kept outside the segment data.
    pub fn lterm_key(self) -> bool {
        self != MsdbRel::NonRelated
    }

    /// The MSDBINIT record type byte (Database Administration, "MSDBINIT record format").
    pub fn init_type(self) -> u8 {
        match self {
            MsdbRel::NonRelated => 0x11,
            MsdbRel::TermKeys => 0x31,
            MsdbRel::Fixed => 0x33,
            MsdbRel::Dynamic => 0x37,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dbd {
    pub name: String,
    pub access: Access,
    pub rmname: Option<Rmname>,
    pub segments: Vec<Segment>,
    /// DATASET DD1= / DD2= (GSAM and HSAM: the input and the output DD names) and the
    /// record length (RECORD=, first value).
    pub dd1: Option<String>,
    pub dd2: Option<String>,
    pub record: Option<usize>,
    /// GSAM: the record format (DATASET RECFM=, e.g. `F`, `FB`, `V`, `VB`, `U`).
    pub recfm: Option<String>,
    /// MSDB: the kind (DATASET REL=).
    pub msdb: Option<MsdbRel>,
    /// HALDB: the partition selection exit named on the DBD statement (PSNAME=), used
    /// when the partition definitions name neither HIKEY nor PARTSEL.
    pub psname: Option<String>,
    /// The data set groups: the DD1= name (or the label) of each DATASET statement that
    /// opened one, the primary group first. One entry for a database without secondary
    /// groups.
    pub groups: Vec<String>,
    /// (segment, field) of the `FIELD` statements without `TYPE=`: their `C` is the default.
    pub default_type: Vec<(String, String)>,
    /// The source text the definition was imported from (kept for the catalog hash).
    pub source_hash: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenError {
    pub what: String,
    pub line: usize,
    pub msg: String,
}

impl fmt::Display for GenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} line {}: {}", self.what, self.line, self.msg)
    }
}

impl std::error::Error for GenError {}

pub(crate) fn num(v: Option<&str>, line: usize, what: &str, name: &str) -> Result<usize, GenError> {
    let s = v.ok_or_else(|| GenError { what: what.into(), line, msg: format!("{name}= missing") })?;
    s.parse().map_err(|_| GenError { what: what.into(), line, msg: format!("{name}={s} is not a number") })
}

/// The routine names of an EXIT= operand: `EXIT=(name,options...)`, or a list of such
/// lists for several routines; `NONE` names none (System Utilities, SC19-4228-02, DBD
/// statement, EXIT=, p.42).
fn exit_names(v: &Value) -> Vec<String> {
    let one = |v: &Value| v.item_word(0).map(|w| w.to_ascii_uppercase());
    let names: Vec<String> = match v {
        Value::Word(w) => vec![w.to_ascii_uppercase()],
        Value::List(items) if items.first().is_some_and(|x| matches!(x, Value::List(_))) => items.iter().filter_map(one).collect(),
        l => one(l).into_iter().collect(),
    };
    names.into_iter().filter(|n| n != "NONE").collect()
}

pub(crate) fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

impl Dbd {
    pub fn parse(src: &str) -> Result<Dbd, GenError> {
        let what = "DBD";
        let st = statements(src).map_err(|e| GenError { what: what.into(), line: e.line, msg: e.msg })?;
        let e = |s: &Statement, msg: String| GenError { what: what.into(), line: s.line, msg };
        let mut dbd: Option<Dbd> = None;
        // EXIT= of the DBD statement: the Data Capture exits of segments without their own.
        let mut dbd_exits: Vec<String> = vec![];
        // The data set group the SEGM statements that follow belong to, and the labels of
        // DATASET statements (a labelled DATASET without operands names an earlier group).
        let mut cur_group = 0usize;
        // The lines of the DBD statement and of each SEGM, for what is checked after all are read.
        let (mut dbd_line, mut seg_lines) = (0, vec![]);
        let mut labels: Vec<(String, usize)> = vec![];
        for s in &st {
            match s.op.as_str() {
                "DBD" => {
                    dbd_line = s.line;
                    let name = s.word("NAME").ok_or_else(|| e(s, "DBD NAME= missing".into()))?.to_string();
                    let access = s.get("ACCESS").and_then(|v| v.item_word(0)).map(Access::parse).unwrap_or(Access::Hdam);
                    let rmname = s.get("RMNAME").map(|v| Rmname {
                        module: v.item_word(0).unwrap_or("").to_string(),
                        anchors: v.item_word(1).and_then(|x| x.parse().ok()).unwrap_or(1),
                        blocks: v.item_word(2).and_then(|x| x.parse().ok()).unwrap_or(1),
                        bytes: v.item_word(3).and_then(|x| x.parse().ok()).unwrap_or(0),
                    });
                    let psname = s.word("PSNAME").map(|w| w.to_ascii_uppercase());
                    dbd_exits = s.get("EXIT").map(exit_names).unwrap_or_default();
                    dbd = Some(Dbd {
                        name,
                        access,
                        rmname,
                        segments: vec![],
                        dd1: None,
                        dd2: None,
                        record: None,
                        recfm: None,
                        msdb: None,
                        psname,
                        groups: vec![],
                        default_type: vec![],
                        source_hash: fnv(src),
                    });
                }
                "SEGM" => {
                    seg_lines.push(s.line);
                    let d = dbd.as_mut().ok_or_else(|| e(s, "SEGM before DBD".into()))?;
                    let name = s.word("NAME").ok_or_else(|| e(s, "SEGM NAME= missing".into()))?.to_string();
                    let parent_name = match s.get("PARENT") {
                        None => None,
                        Some(Value::Word(w)) => Some(w.clone()),
                        // PARENT=((name,SNGL),(lparent,...)) or PARENT=(name,...)
                        Some(v @ Value::List(_)) => match v.item(0) {
                            Some(Value::List(inner)) => inner.first().and_then(|x| x.word()).map(String::from),
                            Some(Value::Word(w)) => Some(w.clone()),
                            None => None,
                        },
                    };
                    // The logical parent of a logical child: the second PARENT item.
                    let lparent = match s.get("PARENT") {
                        Some(v @ Value::List(_)) => match v.item(1) {
                            Some(Value::List(inner)) => {
                                let w = |k: usize| inner.get(k).and_then(|x| x.word()).map(String::from);
                                w(0).map(|seg| LParent { seg, dbd: w(2).unwrap_or_else(|| d.name.clone()) })
                            }
                            _ => None,
                        },
                        _ => None,
                    };
                    let source: Vec<Source> = match s.get("SOURCE") {
                        Some(Value::List(items)) => {
                            let one = |v: &Value| -> Option<Source> {
                                match v {
                                    Value::List(x) => Some(Source {
                                        seg: x.first()?.word()?.to_string(),
                                        key_only: x.get(1).and_then(|y| y.word()).is_some_and(|w| w.eq_ignore_ascii_case("KEY")),
                                        dbd: x.get(2).and_then(|y| y.word()).unwrap_or("").to_string(),
                                    }),
                                    _ => None,
                                }
                            };
                            if items.iter().all(|x| matches!(x, Value::List(_))) {
                                items.iter().filter_map(one).collect()
                            } else {
                                one(&Value::List(items.clone())).into_iter().collect()
                            }
                        }
                        _ => vec![],
                    };
                    let parent = match parent_name.as_deref() {
                        None | Some("0") | Some("") => None,
                        Some(p) => Some(d.segments.iter().position(|x| x.name == p).ok_or_else(|| e(s, format!("parent {p} not defined before {name}")))?),
                    };
                    if parent.is_none() && !d.segments.is_empty() {
                        return Err(e(s, format!("{name}: a second root segment")));
                    }
                    let level = parent.map_or(1, |p| d.segments[p].level + 1);
                    let (bytes, min_bytes) = match s.get("BYTES") {
                        Some(v @ Value::List(_)) => (num(v.item_word(0), s.line, what, "BYTES")?, Some(num(v.item_word(1), s.line, what, "BYTES min")?)),
                        Some(v) => (num(v.word(), s.line, what, "BYTES")?, None),
                        // Virtual and logical-DBD segments take their length from the source.
                        None if !source.is_empty() || d.access == Access::Logical => (0, None),
                        None => return Err(e(s, format!("{name}: BYTES= missing"))),
                    };
                    let mut lrules = *b"LLL";
                    let mut insert_rule = InsertRule::Last;
                    if let Some(Value::List(items)) = s.get("RULES") {
                        for it in items {
                            match it.word().map(|w| w.to_ascii_uppercase()).as_deref() {
                                Some("FIRST") => insert_rule = InsertRule::First,
                                Some("LAST") => insert_rule = InsertRule::Last,
                                Some("HERE") => insert_rule = InsertRule::Here,
                                Some(w) if !w.is_empty() && w.len() <= 3 && w.bytes().all(|c| matches!(c, b'P' | b'L' | b'V' | b'B')) => {
                                    let b = w.as_bytes();
                                    lrules = if b.len() == 1 { [b[0]; 3] } else { [b[0], b[1], *b.get(2).unwrap_or(&b[1])] };
                                }
                                _ => {}
                            }
                        }
                    }
                    if s.get("DSGROUP").is_some() {
                        return Err(e(s, "SEGM DSGROUP= (HALDB data set groups) is not supported; HDAM and HIDAM use DATASET statements".into()));
                    }
                    d.segments.push(Segment {
                        name,
                        parent,
                        level,
                        bytes,
                        min_bytes,
                        fields: vec![],
                        seq: None,
                        sys_fields: vec![],
                        insert_rule,
                        xdflds: vec![],
                        lchilds: vec![],
                        pairs: vec![],
                        sequential: s.word("TYPE").is_some_and(|t| t.eq_ignore_ascii_case("SEQ")),
                        ssptr: s.word("SSPTR").and_then(|n| n.parse().ok()).unwrap_or(0),
                        comprtn: s.get("COMPRTN").and_then(|v| v.item_word(0)).map(|w| w.to_ascii_uppercase()),
                        exits: s.get("EXIT").map(exit_names).unwrap_or_else(|| dbd_exits.clone()),
                        group: cur_group,
                        lparent,
                        lrules,
                        source,
                    });
                }
                "FIELD" => {
                    let d = dbd.as_mut().ok_or_else(|| e(s, "FIELD before DBD".into()))?;
                    let seg = d.segments.last_mut().ok_or_else(|| e(s, "FIELD before SEGM".into()))?;
                    let nv = s.get("NAME").ok_or_else(|| e(s, "FIELD NAME= missing".into()))?;
                    let name = nv.item_word(0).ok_or_else(|| e(s, "FIELD NAME= empty".into()))?.to_string();
                    let seq = match nv.item_word(1).map(|w| w.to_ascii_uppercase()).as_deref() {
                        Some("SEQ") => Some(nv.item_word(2).map(|w| w.eq_ignore_ascii_case("U")).unwrap_or(true)),
                        _ => None,
                    };
                    // System-related fields, for secondary indexing only (IMS 15.5 System
                    // Utilities, DBDGEN, "FIELD statements": systrelfldname, BYTES=, START=,
                    // https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_System_Utilities.pdf
                    // p.119-120): /CK.. is a part of the segment's concatenated key, /SX.. a
                    // value IMS generates. They are kept apart from the fields a program sees.
                    if name.starts_with('/') {
                        let system = name.get(..3).map(str::to_ascii_uppercase);
                        let sx = system.as_deref() == Some("/SX");
                        if !sx && system.as_deref() != Some("/CK") {
                            return Err(e(s, format!("field {name}: a system-related field's name begins with /CK or /SX")));
                        }
                        if seq.is_some() {
                            return Err(e(s, format!("field {name}: a system-related field is used only for secondary indexing and is no sequence field")));
                        }
                        if sx && matches!(d.access, Access::Dedb | Access::Msdb) {
                            return Err(e(s, format!("field {name}: /SX is not valid for Fast Path")));
                        }
                        // "For HD databases" (IMS 15.5 Database Administration, "Using the /SX
                        // operand", https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_Database_Administration.pdf p.327-328).
                        if sx && !matches!(d.access, Access::Hdam | Access::Hidam | Access::Phdam | Access::Phidam) {
                            return Err(e(s, format!("field {name}: /SX is for HDAM, HIDAM, PHDAM and PHIDAM databases")));
                        }
                        // "BYTES parameter is disregarded" and so is START for /SX (4 bytes).
                        let (start, len) = if sx {
                            (0, 4)
                        } else {
                            let need =
                                |k: &str| s.word(k).ok_or_else(|| e(s, format!("field {name}: {k}= missing (the manual gives no default for a /CK field)")));
                            let len = num(Some(need("BYTES")?), s.line, what, "BYTES")?;
                            let start = num(Some(need("START")?), s.line, what, "START")?;
                            if start == 0 || len == 0 {
                                return Err(e(s, format!("field {name}: START= and BYTES= begin at 1")));
                            }
                            (start - 1, len)
                        };
                        seg.sys_fields.push(Field { name, start, len, ftype: b'C', seq: None });
                        continue;
                    }
                    let len = num(s.word("BYTES"), s.line, what, "BYTES")?;
                    let start = num(s.word("START"), s.line, what, "START")?;
                    if start == 0 || (start - 1 + len > seg.bytes && seg.source.is_empty()) {
                        return Err(e(s, format!("field {name} outside segment {}", seg.name)));
                    }
                    if s.word("TYPE").is_none() {
                        d.default_type.push((seg.name.clone(), name.clone()));
                    }
                    let ftype = s.word("TYPE").and_then(|t| t.bytes().next()).unwrap_or(b'C').to_ascii_uppercase();
                    if seq.is_some() {
                        // A sequence field becomes the key part of the segment's path-key
                        // component, whose length is a u16 (spec/path-keys.md,
                        // docs/limits.md); refuse a longer one here rather than store a
                        // wrapped length.
                        if len > u16::MAX as usize {
                            return Err(e(
                                s,
                                format!("{}: sequence field {name} is {len} bytes, OliviaDB keys allow at most {} bytes per level", seg.name, u16::MAX),
                            ));
                        }
                        if seg.seq.is_some() {
                            return Err(e(s, format!("{}: a second sequence field", seg.name)));
                        }
                        seg.seq = Some(seg.fields.len());
                    }
                    seg.fields.push(Field { name, start: start - 1, len, ftype, seq });
                }
                "LCHILD" => {
                    let d = dbd.as_mut().ok_or_else(|| e(s, "LCHILD before DBD".into()))?;
                    let dname = d.name.clone();
                    let seg = d.segments.last_mut().ok_or_else(|| e(s, "LCHILD before SEGM".into()))?;
                    let nv = s.get("NAME").ok_or_else(|| e(s, "LCHILD NAME= missing".into()))?;
                    let a = nv.item_word(0).unwrap_or("").to_string();
                    let b = nv.item_word(1).unwrap_or("").to_string();
                    if let Some(p) = s.word("PAIR") {
                        seg.pairs.push((a.clone(), if b.is_empty() { dname } else { b.clone() }, p.to_string()));
                    }
                    seg.lchilds.push((a, b, s.word("INDEX").map(String::from)));
                }
                "XDFLD" => {
                    let d = dbd.as_mut().ok_or_else(|| e(s, "XDFLD before DBD".into()))?;
                    let seg = d.segments.last_mut().ok_or_else(|| e(s, "XDFLD before SEGM".into()))?;
                    let name = s.word("NAME").ok_or_else(|| e(s, "XDFLD NAME= missing".into()))?.to_string();
                    let index_dbd = seg.lchilds.last().map(|l| l.1.clone()).ok_or_else(|| e(s, format!("XDFLD {name} without an LCHILD")))?;
                    let list = |kw: &str| -> Vec<String> {
                        match s.get(kw) {
                            Some(Value::List(v)) => v.iter().filter_map(|x| x.word()).map(String::from).collect(),
                            Some(Value::Word(w)) => vec![w.clone()],
                            None => vec![],
                        }
                    };
                    // A list inside a list is Fast Path's `(/CK,start,length)` (System Utilities,
                    // DBDGEN "XDFLD statements", SRCH= and SUBSEQ=,
                    // <https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_System_Utilities.pdf>):
                    // refused, not dropped.
                    for kw in ["SRCH", "SUBSEQ", "DDATA"] {
                        if let Some(Value::List(v)) = s.get(kw)
                            && v.iter().any(|x| x.word().is_none())
                        {
                            return Err(e(
                                s,
                                format!("XDFLD {name}: {kw}= with a list in parentheses ((/CK,start,length)) is not supported; name a /CK FIELD"),
                            ));
                        }
                    }
                    // /SX may stand in SUBSEQ= only (the same pages), and OliviaDB does not
                    // generate its value: an IMS /SX holds the source segment's address.
                    for (kw, why) in [
                        ("SRCH", "only SUBSEQ= may name a /SX field"),
                        ("DDATA", "only SUBSEQ= may name a /SX field"),
                        ("SUBSEQ", "a /SX field is not supported; name a /CK field or a field of the source segment"),
                    ] {
                        if let Some(n) = list(kw).iter().find(|n| n.to_ascii_uppercase().starts_with("/SX")) {
                            return Err(e(s, format!("XDFLD {name}: {kw}={n}: {why}")));
                        }
                    }
                    let srch = list("SRCH");
                    if srch.is_empty() {
                        return Err(e(s, format!("XDFLD {name}: SRCH= missing")));
                    }
                    let nullval = match s.raw("NULLVAL") {
                        Some(v) => Some(parse_nullval(&v).map_err(|m| e(s, format!("XDFLD {name}: NULLVAL={v}: {m}")))?),
                        None => None,
                    };
                    let source = s.word("SEGMENT").map(String::from).unwrap_or_else(|| seg.name.clone());
                    let extrtn = s.word("EXTRTN").map(String::from);
                    seg.xdflds.push(Xdfld { name, index_dbd, source, srch, subseq: list("SUBSEQ"), nullval, extrtn });
                }
                "DATASET" => {
                    let d = dbd.as_mut().ok_or_else(|| e(s, "DATASET before DBD".into()))?;
                    // Data set groups (System Utilities, SC19-3662-04, "DATASET statements" and
                    // "Rules for dividing a database into multiple data set groups", PDF p.50-52):
                    // the first DATASET defines the primary group, each later one with operands a
                    // secondary group (HDAM and HIDAM: at most 10 in all); a label shared by
                    // DATASET statements puts the segments after them in the group of the first
                    // one, which alone has operands. The page does not say what a labelled
                    // statement without operands that names no earlier label does: refused here.
                    let label = s.label.as_ref().map(|l| l.to_ascii_uppercase());
                    let known = label.as_ref().and_then(|l| labels.iter().find(|(n, _)| n == l)).map(|(_, g)| *g);
                    if s.operands.is_empty() {
                        match known {
                            Some(g) => cur_group = g,
                            None => return Err(e(s, "DATASET without operands must carry the label of an earlier DATASET statement".into())),
                        }
                    } else {
                        if known.is_some() {
                            return Err(e(s, "a label used on a DATASET statement with operands cannot be used on another one with operands".into()));
                        }
                        if d.groups.is_empty() {
                            cur_group = 0;
                        } else {
                            if !matches!(d.access, Access::Hdam | Access::Hidam) {
                                return Err(e(
                                    s,
                                    format!("a second DATASET statement (data set group) is only allowed for HDAM and HIDAM, not {:?}", d.access),
                                ));
                            }
                            if d.groups.len() >= 10 {
                                return Err(e(s, "an HDAM or HIDAM database has at most 10 data set groups".into()));
                            }
                            cur_group = d.groups.len();
                        }
                        d.groups.push(s.word("DD1").map(String::from).or_else(|| label.clone()).unwrap_or_else(|| format!("GROUP{}", cur_group + 1)));
                        if let Some(l) = label {
                            labels.push((l, cur_group));
                        }
                    }
                    if d.dd1.is_none() {
                        d.dd1 = s.word("DD1").map(String::from);
                        d.dd2 = s.word("DD2").map(String::from);
                        d.record = s.get("RECORD").and_then(|v| v.word().or_else(|| v.item_word(0))).and_then(|x| x.parse().ok());
                    }
                    if d.recfm.is_none() {
                        d.recfm = s.word("RECFM").map(|f| f.to_ascii_uppercase());
                    }
                    if d.access == Access::Msdb {
                        let rel = s.get("REL").and_then(|v| v.word().or_else(|| v.item_word(0))).unwrap_or("NO").to_ascii_uppercase();
                        d.msdb = Some(match rel.as_str() {
                            "TERM" => MsdbRel::TermKeys,
                            "FIXED" => MsdbRel::Fixed,
                            "DYNAMIC" => MsdbRel::Dynamic,
                            _ => MsdbRel::NonRelated,
                        });
                    }
                }
                "AREA" | "DBDGEN" | "FINISH" | "END" | "PRINT" | "TITLE" | "SPACE" | "EJECT" => {}
                other => return Err(e(s, format!("unknown statement {other}"))),
            }
        }
        let d = dbd.ok_or_else(|| GenError { what: what.into(), line: 0, msg: "no DBD statement".into() })?;
        d.check_system_fields().map_err(|(seg, msg)| GenError { what: what.into(), line: seg_lines.get(seg).copied().unwrap_or(dbd_line), msg })?;
        let root_line = seg_lines.first().copied().unwrap_or(dbd_line);
        d.check_index_keys().map_err(|msg| GenError { what: what.into(), line: root_line, msg })?;
        Ok(d)
    }

    /// A system-related field stands in an index source segment, and a /CK field inside that
    /// segment's concatenated key (System Utilities, DBDGEN "FIELD statements", START=,
    /// <https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_System_Utilities.pdf> p.119-120).
    fn check_system_fields(&self) -> std::result::Result<(), (usize, String)> {
        for (i, seg) in self.segments.iter().enumerate() {
            let Some(first) = seg.sys_fields.first() else { continue };
            if !self.segments.iter().flat_map(|s| &s.xdflds).any(|x| x.source == seg.name) {
                return Err((i, format!("field {}: segment {} is no index source segment (no XDFLD takes its entries from it)", first.name, seg.name)));
            }
            let ck: usize = self.path(i).iter().filter_map(|&a| self.segments[a].seq_field().map(|f| f.len)).sum();
            if let Some(f) = seg.sys_fields.iter().find(|f| f.name.to_ascii_uppercase().starts_with("/CK") && f.start + f.len > ck) {
                return Err((i, format!("field {} outside the concatenated key of segment {} ({ck} bytes)", f.name, seg.name)));
            }
        }
        Ok(())
    }

    /// A partitioned secondary index holds unique keys only (IMS Version 15.3 Database
    /// Administration, the HALDB PSINDEX summary: "Requires that the secondary index record
    /// segments have unique keys"): `(name,SEQ,M)` on its segment is refused.
    pub(crate) fn check_index_keys(&self) -> std::result::Result<(), String> {
        match self.segments.first().and_then(|s| s.seq_field().map(|f| (&s.name, f))) {
            Some((seg, f)) if self.access == Access::Psindex && f.seq == Some(false) => Err(format!(
                "DBD {}: ACCESS=PSINDEX needs unique keys, and field {} of segment {seg} is (SEQ,M): make it (SEQ,U), with SUBSEQ= on the XDFLD if the search fields repeat",
                self.name, f.name
            )),
            _ => Ok(()),
        }
    }

    /// Test switch `OLIVIADB_DLI_FORCE_GROUPS=1`: every HDAM or HIDAM database without
    /// data set groups of its own gets each dependent segment type spread over nine secondary
    /// groups, so that the DL/I test suites run on the grouped layout. Not a feature of the
    /// product: a database created under it cannot be opened without it.
    pub fn force_groups(mut self) -> Dbd {
        if std::env::var("OLIVIADB_DLI_FORCE_GROUPS").is_ok_and(|v| v == "1")
            && matches!(self.access, Access::Hdam | Access::Hidam)
            && self.groups.len() <= 1
            && self.segments.len() > 1
        {
            for (i, sg) in self.segments.iter_mut().enumerate().skip(1) {
                sg.group = 1 + (i - 1) % 9;
            }
            let top = self.segments.iter().map(|s| s.group).max().unwrap_or(0);
            self.groups = (0..=top).map(|g| format!("FORCED{}", g + 1)).collect();
        }
        self
    }

    pub fn segment(&self, name: &str) -> Option<usize> {
        self.segments.iter().position(|s| s.name == name)
    }

    /// The chain of segment indexes from the root to `seg`.
    pub fn path(&self, seg: usize) -> Vec<usize> {
        let mut v = vec![seg];
        let mut s = seg;
        while let Some(p) = self.segments[s].parent {
            v.push(p);
            s = p;
        }
        v.reverse();
        v
    }

    /// Length of the concatenated key down to `seg`.
    pub fn concat_key_len(&self, seg: usize) -> usize {
        self.path(seg).iter().map(|&s| self.segments[s].key_len()).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "         DBD   NAME=BANKDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CUST,PARENT=0,BYTES=40
         FIELD NAME=(CUSTNO,SEQ,U),BYTES=8,START=1,TYPE=C
         FIELD NAME=CNAME,BYTES=20,START=9
         SEGM  NAME=ACCT,PARENT=CUST,BYTES=30
         FIELD NAME=(ACCTNO,SEQ,U),BYTES=10,START=1
         FIELD NAME=BAL,BYTES=6,START=11,TYPE=P
         SEGM  NAME=TXN,PARENT=ACCT,BYTES=20,RULES=(,HERE)
         FIELD NAME=(TDATE,SEQ,M),BYTES=8,START=1
         SEGM  NAME=NOTE,PARENT=CUST,BYTES=(60,10)
         DBDGEN
         FINISH
         END
";

    #[test]
    fn parse_bank() {
        let d = Dbd::parse(SRC).unwrap();
        assert_eq!(d.name, "BANKDB");
        assert_eq!(d.access, Access::Hidam);
        assert_eq!(d.segments.len(), 4);
        assert_eq!(d.segments[2].parent, Some(1));
        assert_eq!(d.segments[2].level, 3);
        assert_eq!(d.segments[2].insert_rule, InsertRule::Here);
        assert!(!d.segments[2].unique_key());
        assert_eq!(d.segments[3].min_bytes, Some(10));
        assert_eq!(d.segments[1].field("BAL").unwrap().ftype, b'P');
        assert_eq!(d.segments[1].field("BAL").unwrap().start, 10);
        assert_eq!(d.concat_key_len(2), 26);
    }

    #[test]
    fn errors_are_located() {
        let bad = "         DBD   NAME=X,ACCESS=HIDAM\n         SEGM  NAME=A,PARENT=0,BYTES=10\n         FIELD NAME=F,BYTES=8,START=5\n";
        let err = Dbd::parse(bad).unwrap_err();
        assert_eq!(err.line, 3);
    }

    #[test]
    fn sequence_field_longer_than_a_key_part_is_refused() {
        // Before: accepted, and the store cut the key length to 16 bits.
        let src = "         DBD   NAME=BIGKEY,ACCESS=HIDAM\n         SEGM  NAME=ROOT,PARENT=0,BYTES=70000\n         FIELD NAME=(LONGKEY,SEQ,U),BYTES=65536,START=1\n         DBDGEN\n         FINISH\n         END\n";
        let err = Dbd::parse(src).unwrap_err().to_string();
        assert!(err.contains("LONGKEY") && err.contains("65536"), "{err}");
        let ok = src.replace("BYTES=65536", "BYTES=65535");
        assert_eq!(Dbd::parse(&ok).unwrap().segments[0].key_len(), 65535);
    }

    #[test]
    fn parse_dedb_segment_kinds() {
        let src = "         DBD   NAME=FPDB,ACCESS=DEDB,RMNAME=OLVHASH1\n         AREA  DD1=FPAREA,SIZE=1024,ROOT=(10,5),UOW=(15,10)\n         SEGM  NAME=ROOT,PARENT=0,BYTES=(40,12)\n         FIELD NAME=(RKEY,SEQ,U),BYTES=8,START=3\n         SEGM  NAME=LOG,PARENT=ROOT,BYTES=20,TYPE=SEQ\n         SEGM  NAME=TRAN,PARENT=ROOT,BYTES=(30,10),TYPE=DIR,SSPTR=3\n         DBDGEN\n         FINISH\n         END\n";
        let d = Dbd::parse(src).unwrap();
        assert_eq!(d.access, Access::Dedb);
        assert!(d.segments[1].sequential && !d.segments[2].sequential);
        assert_eq!((d.segments[1].ssptr, d.segments[2].ssptr), (0, 3));
    }
}

#[cfg(test)]
mod late_check_lines {
    use super::Dbd;

    /// Issue 1176: what is checked after every statement is read still names a line.
    #[test]
    fn a_late_refusal_names_the_line_of_its_statement() {
        let src = "         DBD     NAME=D,ACCESS=HIDAM\n         SEGM    NAME=ROOT,PARENT=0,BYTES=20\n         FIELD   NAME=(K,SEQ,U),BYTES=4,START=1\n         FIELD   NAME=/CK1,BYTES=8,START=1\n         DBDGEN\n";
        let e = Dbd::parse(src).unwrap_err().to_string();
        assert!(e.starts_with("DBD line 2: ") && e.contains("index source segment"), "{e}");
    }
}
