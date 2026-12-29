// SPDX-License-Identifier: Apache-2.0
//! DBDGEN and PSBGEN definitions in the schema IR (`spec/schema.md` 5), and back.
//!
//! A DBD becomes an aggregate: its segments node types (the sequence field a format-1
//! key, SEQ,U/M/none the twin rule), its FIELD statements fields numbered in order (with
//! a logical type from TYPE=: C string, X bytes, P and Z decimal, F and H binary),
//! LCHILD/XDFLD indexes, a logical parent a ref whose delete rule is named after the
//! RULES= letter (P restrict, L keep, V cascade). A PSB becomes a profile of a program:
//! one grant set per database PCB from SENSEG and PROCOPT (G get and list, I insert, R
//! update, D delete, A all of them), fields from SENFLD, `lookup` from PROCSEQ. Whatever
//! else the definitions hold is kept in the `ims` members verbatim, so that the IR gives
//! the same [`Dbd`] and [`Psb`] back ([`to_dbd`], [`to_psb`]).

use crate::dbd::{Access, Dbd, Field, InsertRule, LParent, MsdbRel, NullVal, Rmname, Segment, Source, Xdfld};
use crate::psb::{PcbDef, PcbKind, Psb, Senfld, Senseg};
use oliviadb_core::json::Json;
use oliviadb_schema::ir::{
    self, Aggregate, Grant, Index, IndexCond, IndexOp, IndexPart, KeyPart, NodeType, OnDelete, Partition, Placement, PrincipalKind, Profile, Twins, Type, Verb,
};
use std::collections::BTreeMap;

type Obj = BTreeMap<String, Json>;

fn s(x: &str) -> Json {
    Json::Str(x.to_string())
}

fn int(n: usize) -> Json {
    Json::Int(n as i64)
}

fn obj(v: Vec<(&str, Json)>) -> Json {
    Json::Obj(v.into_iter().map(|(k, x)| (k.to_string(), x)).collect())
}

fn opt_s(o: &mut Obj, k: &str, v: &Option<String>) {
    if let Some(x) = v {
        o.insert(k.into(), s(x));
    }
}

pub fn access_word(a: &Access) -> String {
    match a {
        Access::Hidam => "HIDAM",
        Access::Hdam => "HDAM",
        Access::Hisam => "HISAM",
        Access::Shisam => "SHISAM",
        Access::Hsam => "HSAM",
        Access::Shsam => "SHSAM",
        Access::Index => "INDEX",
        Access::Phidam => "PHIDAM",
        Access::Phdam => "PHDAM",
        Access::Psindex => "PSINDEX",
        Access::Gsam => "GSAM",
        Access::Logical => "LOGICAL",
        Access::Dedb => "DEDB",
        Access::Msdb => "MSDB",
        Access::Other(o) => o,
    }
    .to_string()
}

fn access_of(w: &str) -> Access {
    match w {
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

/// The logical type of a DBD field from its TYPE= and length.
pub fn field_type(ftype: u8, len: usize) -> Type {
    let n = len as u32;
    match (ftype, len) {
        (b'C', _) => Type::String { len: n, collation: None, chars: false },
        (b'P', 1..=32) => Type::Decimal { precision: (2 * len - 1) as u8, scale: 0 },
        (b'Z', 1..=63) => Type::Decimal { precision: len as u8, scale: 0 },
        (b'H', 2) => Type::Int { bits: 16, signed: true },
        (b'F', 4) => Type::Int { bits: 32, signed: true },
        (b'F', 8) => Type::Int { bits: 64, signed: true },
        _ => Type::Bytes(n),
    }
}

// ---- DBD -----------------------------------------------------------------------------

/// Where other definitions are: the type path of a segment of another DBD (for logical
/// relationships), when that DBD is known.
pub type SegPath<'a> = &'a dyn Fn(&str, &str) -> Option<String>;

/// The type path of a segment within its own DBD (`DBD/ROOT/.../SEG`; the root is the
/// aggregate itself).
pub fn seg_path(d: &Dbd, seg: usize) -> String {
    let mut p = d.name.clone();
    for &i in d.path(seg).iter().skip(1) {
        p.push('/');
        p.push_str(&d.segments[i].name);
    }
    p
}

fn delete_rule(r: u8) -> OnDelete {
    match r {
        b'P' => OnDelete::Restrict,
        b'L' => OnDelete::Keep,
        _ => OnDelete::Cascade,
    }
}

fn node(d: &Dbd, si: usize, other: SegPath) -> NodeType {
    let sg = &d.segments[si];
    let mut n = NodeType::new(&sg.name);
    // The data set group of the type (spec/schema.md 4.10): written where it differs from the
    // parent's (the type's descendants inherit it); the primary group is `primary`.
    if let Some(p) = sg.parent
        && d.segments[p].group != sg.group
    {
        n.group = Some(if sg.group == 0 { "primary".to_string() } else { d.groups.get(sg.group).cloned().unwrap_or_else(|| format!("GROUP{}", sg.group + 1)) });
    }
    for (i, f) in sg.fields.iter().chain(&sg.sys_fields).enumerate() {
        let mut im = Obj::new();
        im.insert("start".into(), int(f.start + 1));
        im.insert("bytes".into(), int(f.len));
        im.insert("type".into(), s(&(f.ftype as char).to_string()));
        if let Some(u) = f.seq {
            im.insert("seq".into(), s(if u { "U" } else { "M" }));
        }
        n.fields.push(ir::Field {
            pin: Default::default(),
            renamed_from: vec![],
            former: vec![],
            number: i as u32 + 1,
            name: f.name.clone(),
            ty: field_type(f.ftype, f.len),
            optional: false,
            backfill: None,
            auto_time: false,
            acyclic: false,
            pii: None,
            label: None,
            description: None,
            ims: Some(Json::Obj(im)),
        });
    }
    if let Some(f) = sg.seq_field() {
        n.key = vec![KeyPart { name: f.name.clone(), ty: Type::Bytes(f.len as u32), desc: false, auto: false }];
        n.twins = if f.seq == Some(true) { Twins::Unique } else { Twins::Duplicate };
    }
    let mut im = Obj::new();
    im.insert("bytes".into(), int(sg.bytes));
    if let Some(m) = sg.min_bytes {
        im.insert("min_bytes".into(), int(m));
    }
    im.insert(
        "insert".into(),
        s(match sg.insert_rule {
            InsertRule::First => "FIRST",
            InsertRule::Last => "LAST",
            InsertRule::Here => "HERE",
        }),
    );
    im.insert("rules".into(), s(std::str::from_utf8(&sg.lrules).unwrap_or("LLL")));
    if !sg.lchilds.is_empty() {
        im.insert(
            "lchild".into(),
            Json::Arr(sg.lchilds.iter().map(|(a, b, x)| Json::Arr(vec![s(a), s(b), x.as_deref().map(s).unwrap_or(Json::Null)])).collect()),
        );
    }
    if !sg.pairs.is_empty() {
        im.insert("pair".into(), Json::Arr(sg.pairs.iter().map(|(a, b, c)| Json::Arr(vec![s(a), s(b), s(c)])).collect()));
    }
    if !sg.source.is_empty() {
        im.insert(
            "source".into(),
            Json::Arr(sg.source.iter().map(|x| obj(vec![("seg", s(&x.seg)), ("key_only", Json::Bool(x.key_only)), ("dbd", s(&x.dbd))])).collect()),
        );
    }
    if sg.sequential {
        im.insert("sequential".into(), Json::Bool(true));
    }
    if sg.ssptr > 0 {
        im.insert("ssptr".into(), int(sg.ssptr as usize));
    }
    if let Some(c) = &sg.comprtn {
        im.insert("comprtn".into(), s(c));
    }
    if !sg.exits.is_empty() {
        im.insert("exits".into(), Json::Arr(sg.exits.iter().map(|x| s(x)).collect()));
    }
    if let Some(lp) = &sg.lparent {
        im.insert("lparent".into(), obj(vec![("seg", s(&lp.seg)), ("dbd", s(&lp.dbd))]));
        let target = if lp.dbd == d.name { d.segment(&lp.seg).map(|i| seg_path(d, i)) } else { other(&lp.dbd, &lp.seg) };
        n.refs.push(ir::Ref {
            name: "lparent".into(),
            target: target.unwrap_or_else(|| format!("{}/{}", lp.dbd, lp.seg)),
            on_delete: delete_rule(sg.lrules[1]),
            ims: Some(obj(vec![("rules", s(std::str::from_utf8(&sg.lrules).unwrap_or("LLL")))])),
        });
    }
    n.ims = Some(Json::Obj(im));
    for (ci, c) in d.segments.iter().enumerate() {
        if c.parent == Some(si) {
            n.children.push(node(d, ci, other));
        }
    }
    n
}

/// A DBD as an aggregate and the secondary indexes defined in it (XDFLD), in the order of
/// their definition. `other` finds segments of other DBDs for logical relationships; a
/// relationship to a DBD it does not know keeps the path `DBD/SEGMENT`.
pub fn from_dbd(d: &Dbd, other: SegPath) -> (Aggregate, Vec<Index>) {
    let mut im = Obj::new();
    im.insert("access".into(), s(&access_word(&d.access)));
    if let Some(r) = &d.rmname {
        im.insert(
            "rmname".into(),
            obj(vec![("module", s(&r.module)), ("anchors", int(r.anchors as usize)), ("blocks", int(r.blocks as usize)), ("bytes", int(r.bytes as usize))]),
        );
    }
    opt_s(&mut im, "dd1", &d.dd1);
    opt_s(&mut im, "dd2", &d.dd2);
    if let Some(r) = d.record {
        im.insert("record".into(), int(r));
    }
    opt_s(&mut im, "recfm", &d.recfm);
    if let Some(m) = d.msdb {
        im.insert(
            "msdb".into(),
            s(match m {
                MsdbRel::NonRelated => "NO",
                MsdbRel::TermKeys => "TERM",
                MsdbRel::Fixed => "FIXED",
                MsdbRel::Dynamic => "DYNAMIC",
            }),
        );
    }
    opt_s(&mut im, "psname", &d.psname);
    let root = if d.segments.is_empty() {
        // A GSAM database has records, no segments (its DBD has no SEGM statement: System
        // Utilities, SC19-3662-04, "DBD statement", ACCESS= GSAM, PDF p.52): an unkeyed root
        // stands for them.
        let mut r = NodeType::new(&d.name);
        r.ims = Some(obj(vec![("records", Json::Bool(true))]));
        r
    } else {
        node(d, 0, other)
    };
    let root_key: Vec<String> = root.key.iter().map(|k| k.name.clone()).collect();
    let placement = match (&d.rmname, root_key.is_empty()) {
        (Some(r), false) => Some(Placement { on: root_key.clone(), buckets: (r.anchors as u64).max(1) * (r.blocks as u64).max(1) }),
        _ => None,
    };
    let partition = (d.access.is_haldb() && !root_key.is_empty()).then(|| Partition { on: root_key.clone() });
    let agg = Aggregate { name: d.name.clone(), root, placement, partition, residency: None, history: None, subject: None, ims: Some(Json::Obj(im)) };
    let mut idx = vec![];
    for (si, sg) in d.segments.iter().enumerate() {
        for x in &sg.xdflds {
            let nullval = match x.nullval {
                None => Json::Null,
                Some(NullVal::Char(c)) => obj(vec![("char", int(c as usize))]),
                Some(NullVal::Byte(b)) => obj(vec![("byte", int(b as usize))]),
            };
            let ims = obj(vec![
                ("dbd", s(&d.name)),
                ("segment", s(&sg.name)),
                ("xdfld", s(&x.name)),
                ("index_dbd", s(&x.index_dbd)),
                ("source", s(&x.source)),
                ("srch", Json::Arr(x.srch.iter().map(|y| s(y)).collect())),
                ("subseq", Json::Arr(x.subseq.iter().map(|y| s(y)).collect())),
                ("nullval", nullval),
                ("extrtn", x.extrtn.as_deref().map_or(Json::Null, s)),
            ]);
            idx.push(Index {
                name: x.name.clone(),
                on: seg_path(d, si),
                parts: x.srch.iter().map(|f| IndexPart { field: f.clone(), desc: false, func: None }).collect(),
                unique: false,
                asynchronous: false,
                vector: None,
                text: None,
                ims: Some(ims),
                cond: nullval_condition(d, si, x),
            });
        }
    }
    (agg, idx)
}

/// The partial-index condition that NULLVAL stands for, when the schema language can say it.
///
/// A source segment whose search fields all hold the NULLVAL character is not indexed (System
/// Utilities, SC19-4228-02, XDFLD statement, NULLVAL=; Database Administration, SC19-4214-02,
/// "Sparse indexing"). With one search field of TYPE=C in the indexed segment itself, "not all
/// bytes are the character" is `where FIELD != "cc...c"` (the field's length in that character).
/// Not mapped, and left to the `ims` member the DL/I engine reads: several search fields (the
/// manual suppresses only when all are null, which a single `where` cannot say), a field of
/// another type or segment, a raw byte value (`NULLVAL=ZERO`, `X'..'`), a character outside
/// ASCII (the store converts it to the database's character set).
pub fn nullval_condition(d: &Dbd, si: usize, x: &Xdfld) -> Option<IndexCond> {
    let NullVal::Char(c) = x.nullval? else { return None };
    if !c.is_ascii() || x.srch.len() != 1 || d.segments[si].name != x.source {
        return None;
    }
    let f = d.segments[si].fields.iter().find(|f| f.name == x.srch[0])?;
    if f.ftype != b'C' || f.len == 0 {
        return None;
    }
    Some(IndexCond { field: f.name.clone(), op: IndexOp::Ne, values: vec![String::from(c as char).repeat(f.len)] })
}

/// Refuses what a native index cannot do for an index that came from a DBD: an index
/// maintenance exit routine (XDFLD `EXTRTN=`, Exit Routines, SC19-4217-02, "Secondary Index
/// Database Maintenance exit routine") runs only in the DL/I engine, which the host registers
/// it with; a native index would keep the entries the routine suppresses, so the index is not
/// built. A NULLVAL the schema language cannot say (see `nullval_condition`) is refused the
/// same way, as it would index the segments NULLVAL suppresses.
pub fn native_index_refusal(ix: &Index) -> Result<(), String> {
    let Some(im) = ix.ims.as_ref() else { return Ok(()) };
    if let Some(e) = gs(im, "extrtn") {
        return Err(format!(
            "index {}: XDFLD EXTRTN={e}: an index maintenance exit routine runs only in the DL/I engine; a native index cannot apply it",
            ix.name
        ));
    }
    if get(im, "nullval").is_some() && ix.cond.is_none() {
        return Err(format!(
            "index {}: XDFLD NULLVAL is not expressible as a where condition (one search field of TYPE=C in the indexed segment, a character value); a native index would index the segments it suppresses",
            ix.name
        ));
    }
    Ok(())
}

// ---- reading the ims members back ------------------------------------------------------

fn get<'a>(j: &'a Json, k: &str) -> Option<&'a Json> {
    j.get(k).filter(|v| **v != Json::Null)
}

fn gs(j: &Json, k: &str) -> Option<String> {
    get(j, k).and_then(|v| v.as_str()).map(String::from)
}

fn gi(j: &Json, k: &str) -> Option<usize> {
    get(j, k).and_then(|v| v.as_int()).map(|i| i.max(0) as usize)
}

fn gb(j: &Json, k: &str) -> bool {
    get(j, k).and_then(|v| v.as_bool()).unwrap_or(false)
}

fn need<'a>(j: Option<&'a Json>, what: &str) -> Result<&'a Json, String> {
    j.ok_or_else(|| format!("{what}: the IMS definition (ims member) is missing"))
}

/// The DBD an aggregate imported from DBDGEN source came from (its `ims` members), with
/// its secondary indexes from `indexes` (those whose `ims.dbd` names it).
pub fn to_dbd(a: &Aggregate, indexes: &[Index]) -> Result<Dbd, String> {
    let aim = need(a.ims.as_ref(), &a.name)?;
    let rmname = get(aim, "rmname").map(|r| Rmname {
        module: gs(r, "module").unwrap_or_default(),
        anchors: gi(r, "anchors").unwrap_or(1) as u32,
        blocks: gi(r, "blocks").unwrap_or(1) as u32,
        bytes: gi(r, "bytes").unwrap_or(0) as u32,
    });
    let msdb = gs(aim, "msdb").map(|m| match m.as_str() {
        "TERM" => MsdbRel::TermKeys,
        "FIXED" => MsdbRel::Fixed,
        "DYNAMIC" => MsdbRel::Dynamic,
        _ => MsdbRel::NonRelated,
    });
    let mut d = Dbd {
        name: a.name.clone(),
        access: access_of(&gs(aim, "access").unwrap_or_default()),
        rmname,
        segments: vec![],
        dd1: gs(aim, "dd1"),
        dd2: gs(aim, "dd2"),
        record: gi(aim, "record"),
        recfm: gs(aim, "recfm"),
        msdb,
        psname: gs(aim, "psname"),
        groups: vec![],
        default_type: vec![],
        source_hash: 0,
    };
    if a.root.ims.as_ref().is_some_and(|j| gb(j, "records")) {
        return Ok(d);
    }
    fn walk(d: &mut Dbd, n: &NodeType, parent: Option<usize>, inherited: &str, names: &mut Vec<String>) -> Result<(), String> {
        let gname = n.group.clone().unwrap_or_else(|| inherited.to_string());
        let group = if gname.eq_ignore_ascii_case("primary") {
            0
        } else {
            let key = gname.to_ascii_uppercase();
            1 + match names.iter().position(|x| *x == key) {
                Some(p) => p,
                None => {
                    if names.len() >= 9 {
                        return Err(format!("{}: more than 9 secondary storage groups (an HDAM or HIDAM database has at most 10 data set groups)", n.name));
                    }
                    names.push(key);
                    names.len() - 1
                }
            }
        };
        if parent.is_none() && group != 0 {
            return Err(format!("{}: the root type is stored in the primary group", n.name));
        }
        let im = need(n.ims.as_ref(), &n.name)?;
        let mut fields = vec![];
        let mut seq = None;
        let mut sys_fields = vec![];
        for f in &n.fields {
            let fi = need(f.ims.as_ref(), &format!("{}.{}", n.name, f.name))?;
            let sq = gs(fi, "seq").map(|u| u == "U");
            if sq.is_some() {
                seq = Some(fields.len());
            }
            let to = if f.name.starts_with('/') { &mut sys_fields } else { &mut fields };
            to.push(Field {
                name: f.name.clone(),
                start: gi(fi, "start").unwrap_or(1).saturating_sub(1),
                len: gi(fi, "bytes").unwrap_or(0),
                ftype: gs(fi, "type").and_then(|t| t.bytes().next()).unwrap_or(b'C'),
                seq: sq,
            });
        }
        let rules = gs(im, "rules").unwrap_or_else(|| "LLL".into());
        let rb = rules.as_bytes();
        let pairs3 = |k: &str| -> Vec<Vec<Option<String>>> {
            get(im, k)
                .and_then(|v| v.as_arr())
                .unwrap_or(&[])
                .iter()
                .map(|t| t.as_arr().unwrap_or(&[]).iter().map(|x| x.as_str().map(String::from)).collect())
                .collect()
        };
        let me = d.segments.len();
        d.segments.push(Segment {
            name: n.name.clone(),
            parent,
            level: parent.map_or(1, |p| d.segments[p].level + 1),
            bytes: gi(im, "bytes").unwrap_or(0),
            min_bytes: gi(im, "min_bytes"),
            fields,
            sys_fields,
            seq,
            insert_rule: match gs(im, "insert").as_deref() {
                Some("FIRST") => InsertRule::First,
                Some("HERE") => InsertRule::Here,
                _ => InsertRule::Last,
            },
            xdflds: vec![],
            lchilds: pairs3("lchild")
                .into_iter()
                .map(|v| (v[0].clone().unwrap_or_default(), v[1].clone().unwrap_or_default(), v.get(2).cloned().flatten()))
                .collect(),
            pairs: pairs3("pair")
                .into_iter()
                .map(|v| (v[0].clone().unwrap_or_default(), v[1].clone().unwrap_or_default(), v[2].clone().unwrap_or_default()))
                .collect(),
            lparent: get(im, "lparent").map(|l| LParent { seg: gs(l, "seg").unwrap_or_default(), dbd: gs(l, "dbd").unwrap_or_default() }),
            lrules: [rb.first().copied().unwrap_or(b'L'), rb.get(1).copied().unwrap_or(b'L'), rb.get(2).copied().unwrap_or(b'L')],
            source: get(im, "source")
                .and_then(|v| v.as_arr())
                .unwrap_or(&[])
                .iter()
                .map(|x| Source { seg: gs(x, "seg").unwrap_or_default(), key_only: gb(x, "key_only"), dbd: gs(x, "dbd").unwrap_or_default() })
                .collect(),
            sequential: gb(im, "sequential"),
            ssptr: gi(im, "ssptr").unwrap_or(0) as u8,
            comprtn: gs(im, "comprtn"),
            group,
            exits: get(im, "exits").and_then(|v| v.as_arr()).unwrap_or(&[]).iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        });
        for c in &n.children {
            walk(d, c, Some(me), &gname, names)?;
        }
        Ok(())
    }
    let mut names = vec![];
    walk(&mut d, &a.root, None, "primary", &mut names)?;
    if !names.is_empty() {
        d.groups = std::iter::once("PRIMARY".to_string()).chain(names).collect();
    }
    for ix in indexes {
        let Some(im) = ix.ims.as_ref() else { continue };
        if gs(im, "dbd").as_deref() != Some(&a.name) {
            continue;
        }
        let seg = gs(im, "segment").unwrap_or_default();
        let si = d.segment(&seg).ok_or_else(|| format!("index {}: segment {seg} not in {}", ix.name, a.name))?;
        let list =
            |k: &str| -> Vec<String> { get(im, k).and_then(|v| v.as_arr()).unwrap_or(&[]).iter().filter_map(|x| x.as_str().map(String::from)).collect() };
        let nullval = get(im, "nullval").map(|n| match (gi(n, "char"), gi(n, "byte")) {
            (Some(c), _) => NullVal::Char(c as u8),
            (_, b) => NullVal::Byte(b.unwrap_or(0) as u8),
        });
        d.segments[si].xdflds.push(Xdfld {
            name: gs(im, "xdfld").unwrap_or_else(|| ix.name.clone()),
            index_dbd: gs(im, "index_dbd").unwrap_or_default(),
            source: gs(im, "source").unwrap_or_default(),
            srch: list("srch"),
            subseq: list("subseq"),
            nullval,
            extrtn: gs(im, "extrtn"),
        });
    }
    d.check_index_keys()?;
    Ok(d)
}

// ---- PSB -----------------------------------------------------------------------------

/// The grants of a database PCB's processing options on one sensitive segment.
pub(crate) fn verbs(procopt: &str) -> Vec<Verb> {
    let mut v = vec![];
    let all = procopt.contains('A');
    if all || procopt.contains('G') || procopt.contains('K') {
        v.push(Verb::Get);
        v.push(Verb::List);
    }
    if all || procopt.contains('I') {
        v.push(Verb::Insert);
    }
    if all || procopt.contains('R') {
        v.push(Verb::Update);
    }
    if all || procopt.contains('D') {
        v.push(Verb::Delete);
    }
    v
}

/// The grant path of a segment: `DBD/{K1}/SEG2/{K2}/...` (key variables named after the
/// segments' sequence fields, or the segment for an unkeyed one).
pub(crate) fn grant_path(d: &Dbd, seg: usize, end_with_key: bool) -> String {
    let chain = d.path(seg);
    let var = |i: usize| -> String {
        let s = &d.segments[i];
        format!("{{{}}}", s.seq_field().map_or(s.name.as_str(), |f| f.name.as_str()))
    };
    let mut p = d.name.clone();
    for (k, &i) in chain.iter().enumerate() {
        if k > 0 {
            p.push('/');
            p.push_str(&d.segments[i].name);
        }
        if k + 1 < chain.len() || end_with_key {
            p.push('/');
            p.push_str(&var(i));
        }
    }
    p
}

/// A PSB as the profile of a program. `dbd_of` gives the DBDs its PCBs name (a PCB of
/// an unknown DBD keeps its definition in `ims` and gets no grants); `index_of` the name
/// of the IR index an index DBD (PROCSEQ=) serves.
pub fn from_psb(p: &Psb, dbd_of: &dyn Fn(&str) -> Option<std::sync::Arc<Dbd>>, index_of: &dyn Fn(&str) -> Option<(String, String)>) -> Profile {
    let mut pr = Profile::new(&p.name, PrincipalKind::Program, &p.name);
    // A DL/I program's sync point commits everything it changed since the last one,
    // whatever the database records.
    pr.cross_aggregate = true;
    let mut pcbs = vec![];
    for pcb in &p.pcbs {
        let mut o = Obj::new();
        o.insert(
            "kind".into(),
            s(match pcb.kind {
                PcbKind::Db => "DB",
                PcbKind::Tp => "TP",
                PcbKind::Gsam => "GSAM",
            }),
        );
        o.insert("dbd".into(), s(&pcb.dbd));
        o.insert("procopt".into(), s(&pcb.procopt));
        o.insert("keylen".into(), int(pcb.keylen));
        if pcb.pos_multiple {
            o.insert("pos".into(), s("M"));
        }
        if pcb.view_msdb {
            o.insert("view".into(), s("MSDB"));
        }
        opt_s(&mut o, "procseq", &pcb.procseq);
        opt_s(&mut o, "name", &pcb.name);
        o.insert(
            "senseg".into(),
            Json::Arr(
                pcb.sensegs
                    .iter()
                    .map(|sg| {
                        let mut x = Obj::new();
                        x.insert("name".into(), s(&sg.name));
                        opt_s(&mut x, "parent", &sg.parent);
                        opt_s(&mut x, "procopt", &sg.procopt);
                        if !sg.ssptrs.is_empty() {
                            x.insert(
                                "ssptr".into(),
                                Json::Arr(sg.ssptrs.iter().map(|(n, u)| Json::Arr(vec![int(*n as usize), s(if *u { "U" } else { "R" })])).collect()),
                            );
                        }
                        if !sg.senflds.is_empty() {
                            x.insert(
                                "senfld".into(),
                                Json::Arr(
                                    sg.senflds
                                        .iter()
                                        .map(|f| obj(vec![("name", s(&f.name)), ("start", int(f.start + 1)), ("replace", Json::Bool(f.replace))]))
                                        .collect(),
                                ),
                            );
                        }
                        Json::Obj(x)
                    })
                    .collect(),
            ),
        );
        pcbs.push(Json::Obj(o));
        if pcb.kind != PcbKind::Db {
            continue;
        }
        let Some(d) = dbd_of(&pcb.dbd) else { continue };
        if let Some(ix) = pcb.procseq.as_deref().and_then(index_of) {
            let mut g = Grant::new(Verb::Lookup, &ix.0);
            g.target = Some(ix.1);
            if !pr.grants.contains(&g) {
                pr.grants.push(g);
            }
        }
        for sg in &pcb.sensegs {
            let Some(si) = d.segment(&sg.name) else { continue };
            let opt = sg.procopt.as_deref().unwrap_or(&pcb.procopt);
            let fields: Option<Vec<String>> = (!sg.senflds.is_empty()).then(|| sg.senflds.iter().map(|f| f.name.clone()).collect());
            for v in verbs(opt) {
                let ends_key = matches!(v, Verb::Get | Verb::Update | Verb::Delete);
                let mut g = Grant::new(v, &grant_path(&d, si, ends_key));
                // A PCB reads every database record from the first: listing the root is a scan, and
                // the grant says so (`oliviadb schema check` refuses an undeclared one).
                g.scan = v == Verb::List && d.path(si).len() == 1;
                if matches!(v, Verb::Get | Verb::List | Verb::Update) {
                    g.fields = fields.clone().filter(|f| f.iter().all(|x| d.segments[si].field(x).is_some()));
                }
                if !pr.grants.contains(&g) {
                    pr.grants.push(g);
                }
            }
        }
    }
    let mut ims = vec![("lang", s(&p.lang)), ("cmpat", Json::Bool(p.cmpat))];
    if p.maxq != 0 {
        ims.push(("maxq", int(p.maxq as usize)));
    }
    ims.push(("pcb", Json::Arr(pcbs)));
    pr.ims = Some(obj(ims));
    pr
}

/// The PSB a profile imported from PSBGEN source came from.
pub fn to_psb(p: &Profile) -> Result<Psb, String> {
    let im = need(p.ims.as_ref(), &p.name)?;
    let mut pcbs = vec![];
    for c in get(im, "pcb").and_then(|v| v.as_arr()).unwrap_or(&[]) {
        let sensegs = get(c, "senseg")
            .and_then(|v| v.as_arr())
            .unwrap_or(&[])
            .iter()
            .map(|x| Senseg {
                name: gs(x, "name").unwrap_or_default(),
                parent: gs(x, "parent"),
                procopt: gs(x, "procopt"),
                senflds: get(x, "senfld")
                    .and_then(|v| v.as_arr())
                    .unwrap_or(&[])
                    .iter()
                    .map(|f| Senfld {
                        name: gs(f, "name").unwrap_or_default(),
                        start: gi(f, "start").unwrap_or(1).saturating_sub(1),
                        replace: gb(f, "replace"),
                    })
                    .collect(),
                ssptrs: get(x, "ssptr")
                    .and_then(|v| v.as_arr())
                    .unwrap_or(&[])
                    .iter()
                    .filter_map(|t| {
                        let a = t.as_arr()?;
                        Some((a.first()?.as_int()? as u8, a.get(1)?.as_str()? == "U"))
                    })
                    .collect(),
            })
            .collect();
        // POS: S or M, as Psb::parse takes it.
        let pos_multiple = match gs(c, "pos").map(|v| v.to_ascii_uppercase()).as_deref() {
            None | Some("S") | Some("SINGLE") => false,
            Some("M") | Some("MULTIPLE") => true,
            Some(o) => return Err(format!("{}: PCB POS={o}: give S or M", p.name)),
        };
        pcbs.push(PcbDef {
            kind: match gs(c, "kind").as_deref() {
                Some("TP") => PcbKind::Tp,
                Some("GSAM") => PcbKind::Gsam,
                _ => PcbKind::Db,
            },
            dbd: gs(c, "dbd").unwrap_or_default(),
            procopt: gs(c, "procopt").unwrap_or_default(),
            keylen: gi(c, "keylen").unwrap_or(0),
            pos_multiple,
            view_msdb: gs(c, "view").is_some(),
            procseq: gs(c, "procseq"),
            name: gs(c, "name"),
            sensegs,
        });
    }
    Ok(Psb {
        name: p.name.clone(),
        lang: gs(im, "lang").unwrap_or_default(),
        cmpat: gb(im, "cmpat"),
        maxq: gi(im, "maxq").unwrap_or(0) as u32,
        pcbs,
        source_hash: 0,
    })
}

// ---- a library -----------------------------------------------------------------------

/// The schema of a set of DBDs and PSBs (a DBD library): aggregates in the order given,
/// their indexes, and one profile per PSB.
pub fn library(name: &str, version: i64, dbds: &[std::sync::Arc<Dbd>], psbs: &[std::sync::Arc<Psb>]) -> oliviadb_schema::Schema {
    let find = |dn: &str| dbds.iter().find(|d| d.name == dn).cloned();
    let other = |dn: &str, seg: &str| -> Option<String> { find(dn).and_then(|d| d.segment(seg).map(|i| seg_path(&d, i))) };
    let mut sc = oliviadb_schema::Schema { name: name.into(), version, aggregates: vec![], indexes: vec![], profiles: vec![], views: vec![] };
    for d in dbds {
        let (a, ix) = from_dbd(d, &other);
        sc.aggregates.push(a);
        for mut i in ix {
            // Index names are unique in a schema; XDFLD names only within a DBD.
            if sc.index(&i.name).is_some() {
                i.name = format!("{}_{}", d.name, i.name);
            }
            sc.indexes.push(i);
        }
    }
    let index_of = |ixdbd: &str| -> Option<(String, String)> {
        sc.indexes
            .iter()
            .find(|i| i.ims.as_ref().and_then(|j| gs(j, "index_dbd")).as_deref() == Some(ixdbd))
            .map(|i| (i.name.clone(), i.on.split('/').next().unwrap_or("").to_string()))
    };
    let profiles: Vec<Profile> = psbs.iter().map(|p| from_psb(p, &find, &index_of)).collect();
    sc.profiles = profiles;
    sc
}
