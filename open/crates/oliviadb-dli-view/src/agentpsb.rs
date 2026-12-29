// SPDX-License-Identifier: Apache-2.0
//! Agent PSBs: what an agent may read of the replica's databases.
//!
//! An agent PSB is PSBGEN source (PCB, SENSEG, SENFLD as in IMS System Utilities,
//! "PSBGEN") with three OliviaDB statements in the same format:
//!
//! ```text
//!          ROWS  DBDNAME=CUSTDB,SEGMENT=CUST,FIELD=BRANCH,OP=EQ,VALUE=$USER.BRANCH
//!          ROWS  DBDNAME=AUDITDB,ALL=YES
//!          MASK  DBDNAME=CUSTDB,SEGMENT=CUST,FIELD=TAXID,HOW=REDACT
//!          MASK  DBDNAME=CUSTDB,SEGMENT=CUST,FIELD=PHONE,HOW=(PARTIAL,4)
//!          PDATA DBDNAME=CUSTDB
//! ```
//!
//! * SENSEG gives the segment types the agent sees; SENFLD the fields (by their bytes:
//!   a field of the segment's layout is visible when its bytes lie within sensitive
//!   fields); PROCOPT=K on a SENSEG shows only its key. In IMS, SENFLD only includes or
//!   excludes a field; masking is OliviaDB's extension.
//! * ROWS: row predicates (ABAC) on fields of a segment with a unique sequence field (the
//!   root, typically), guarding it and everything below it,
//!   OP=EQ, NE or IN, VALUE= a value, a list, or `$USER.<attribute>` of the acting user.
//!   Several ROWS statements of one database must all hold. A database without ROWS is
//!   refused unless it says ALL=YES.
//! * MASK: REDACT, TOKEN (a stable pseudonym), (PARTIAL,n) (the last n characters).
//! * PDATA: text fields pass through the personal-data masker.
//!
//! Only reading is possible: the PCB's PROCOPT may hold G, O, P (and K on SENSEG); any
//! update option is refused. The statements compile to the open part's policy model
//! ([`oliviadb_memory::Policy`], one per database): type names `SEG`, field names `SEG.FIELD`.

use crate::layout::{Enc, FieldLayout, SegLayout};
use oliviadb_dli::asm::{Value, statements};
use oliviadb_dli::dbd::{Access, Dbd};
use oliviadb_dli::psb::{PcbKind, Psb};
use oliviadb_memory::{MaskHow, Op, Policy, Predicate};
use std::collections::HashMap;

const EXT: [&str; 3] = ["ROWS", "MASK", "PDATA"];

#[derive(Debug, Clone, PartialEq)]
pub struct AgentPsb {
    pub psb: Psb,
    rows: Vec<(String, Option<Predicate>)>,
    masks: Vec<(String, String, MaskHow)>,
    pdata: Vec<String>,
}

fn op_of(text: &str) -> Option<String> {
    if text.trim().is_empty() || text.starts_with('*') {
        return None;
    }
    let mut it = text.split_whitespace();
    if !text.starts_with(' ') {
        it.next();
    }
    it.next().map(|s| s.to_ascii_uppercase())
}

impl AgentPsb {
    /// Parse an agent PSB: PSBGEN source with ROWS, MASK and PDATA statements.
    pub fn parse(src: &str) -> Result<AgentPsb, String> {
        // A line of 72 columns or more joins the next statement to it, and the error then names an
        // operand of that statement: say which line continues (OliviaDB/oliviadb#913).
        let a = AgentPsb::parse_statements(src).map_err(|e| {
            let hint = if e.contains("column 72") { String::new() } else { oliviadb_dli::asm::continuation_hint(src) };
            format!("{e}{hint}")
        })?;
        // This is an access profile: a rule cut short, or swallowed by the line before it,
        // is not the rule that was written, however well what is left parses.
        match oliviadb_dli::asm::cut_lines(src).first() {
            Some((_, why)) => Err(format!("PSB {}: {why}", a.psb.name)),
            None => Ok(a),
        }
    }

    fn parse_statements(src: &str) -> Result<AgentPsb, String> {
        // Split the OliviaDB statements (with their continuation lines) from the PSBGEN source.
        let (mut psb_src, mut ext_src) = (String::new(), String::new());
        let mut in_ext = false;
        let mut cont = false;
        for line in src.lines() {
            if !cont {
                in_ext = op_of(line).is_some_and(|o| EXT.contains(&o.as_str()));
            }
            // Each source gets a blank line for the other's lines, so that the line numbers
            // of both are those of the file.
            let (target, other) = if in_ext { (&mut ext_src, &mut psb_src) } else { (&mut psb_src, &mut ext_src) };
            target.push_str(line);
            target.push('\n');
            other.push('\n');
            cont = !line.starts_with('*') && line.chars().nth(71).is_some_and(|c| c != ' ');
        }
        // The split hides a PSBGEN that a column-72 continuation of a ROWS, MASK or PDATA line swallowed:
        // the hint of `parse` is made from the whole source (#149).
        let psb = Psb::parse(&psb_src).map_err(|e| e.to_string())?;
        let mut a = AgentPsb { psb, rows: vec![], masks: vec![], pdata: vec![] };
        for s in statements(&ext_src).map_err(|e| e.to_string())? {
            let psb_name = a.psb.name.clone();
            let err = |m: &str| format!("PSB {psb_name} (line {}): {}: {m}", s.line, s.op);
            let known: &[&str] = match s.op.as_str() {
                "ROWS" => &["DBDNAME", "ALL", "SEGMENT", "FIELD", "OP", "VALUE"],
                "MASK" => &["DBDNAME", "SEGMENT", "FIELD", "HOW"],
                _ => &["DBDNAME"],
            };
            if let Some(k) = s.operands.iter().find_map(|(k, _)| k.as_deref().filter(|k| !known.contains(k))) {
                return Err(err(&format!("unknown operand {k} (known: {})", known.join(", "))));
            }
            if let Some((None, _)) = s.operands.iter().find(|(k, _)| k.is_none()) {
                return Err(err("positional operands are not accepted; write KEYWORD=value"));
            }
            let dbd = s.word("DBDNAME").ok_or_else(|| err("DBDNAME= missing"))?.to_string();
            match s.op.as_str() {
                "ROWS" => {
                    if s.word("ALL").is_some_and(|x| x.eq_ignore_ascii_case("YES")) {
                        a.rows.push((dbd, None));
                        continue;
                    }
                    let seg = s.word("SEGMENT").ok_or_else(|| err("SEGMENT= missing"))?;
                    let field = s.word("FIELD").ok_or_else(|| err("FIELD= missing"))?;
                    let op = match s.word("OP").unwrap_or("EQ").to_ascii_uppercase().as_str() {
                        "EQ" => Op::Eq,
                        "NE" => Op::Ne,
                        "IN" => Op::In,
                        o => return Err(err(&format!("OP={o}"))),
                    };
                    let values: Vec<String> = match s.get("VALUE").ok_or_else(|| err("VALUE= missing"))? {
                        Value::Word(w) => vec![w.clone()],
                        Value::List(l) => l.iter().filter_map(|v| v.word().map(String::from)).collect(),
                    };
                    let values = values.into_iter().map(|v| match v.strip_prefix("$USER.").or_else(|| v.strip_prefix("$user.")) {
                        Some(u) => format!("$user.{}", u.to_ascii_lowercase()),
                        None => v,
                    });
                    a.rows.push((dbd, Some(Predicate { attr: format!("{seg}.{field}"), op, values: values.collect() })));
                }
                "MASK" => {
                    let seg = s.word("SEGMENT").ok_or_else(|| err("SEGMENT= missing"))?;
                    let field = s.word("FIELD").ok_or_else(|| err("FIELD= missing"))?;
                    let how = s.get("HOW").ok_or_else(|| err("HOW= missing"))?;
                    let how = match how.item_word(0).map(|w| w.to_ascii_uppercase()).as_deref() {
                        Some("REDACT") => MaskHow::Redact,
                        Some("TOKEN") => MaskHow::Token,
                        Some("PARTIAL") => MaskHow::Partial(how.item_word(1).and_then(|n| n.parse().ok()).ok_or_else(|| err("HOW=(PARTIAL,n) needs n"))?),
                        o => {
                            let got = o.unwrap_or("<empty>");
                            return Err(err(&format!("unknown HOW={got} (expected REDACT, TOKEN or (PARTIAL,n))")));
                        }
                    };
                    a.masks.push((dbd, format!("{seg}.{field}"), how));
                }
                "PDATA" => a.pdata.push(dbd),
                _ => unreachable!(),
            }
        }
        Ok(a)
    }

    /// Check the agent PSB against the database definitions and layouts and compile it:
    /// one policy per database (the collection name is the DBD name).
    pub fn compile(
        &self,
        dbd_of: &dyn Fn(&str) -> Option<std::sync::Arc<Dbd>>,
        layout_of: &dyn Fn(&str, &str) -> Option<SegLayout>,
    ) -> Result<HashMap<String, Policy>, String> {
        self.compile_for(dbd_of, layout_of, false)
    }

    /// [`AgentPsb::compile`] for a reader that may also write when `writes` (the SQL
    /// projection's writes as DL/I calls, docs/sql.md): PROCOPT may then also hold I, R, D
    /// and A (IMS 13 Application Programming, "Preventing a program from updating data:
    /// processing options": I insert, R read and replace, D read and delete, A all of them,
    /// <https://www.ibm.com/docs/SSEPH2_13.1.0/com.ibm.ims13.doc.apg/ims_processingoptions.htm>).
    pub fn compile_for(
        &self,
        dbd_of: &dyn Fn(&str) -> Option<std::sync::Arc<Dbd>>,
        layout_of: &dyn Fn(&str, &str) -> Option<SegLayout>,
        writes: bool,
    ) -> Result<HashMap<String, Policy>, String> {
        let (pcb_ok, seg_ok) = if writes { ("GOPIRDA", "GOPKIRDA") } else { ("GOP", "GOPK") };
        let mut out: HashMap<String, Policy> = HashMap::new();
        for pcb in &self.psb.pcbs {
            if pcb.kind != PcbKind::Db {
                return Err(format!("agent PSB {}: only database PCBs", self.psb.name));
            }
            if let Some(bad) = pcb.procopt.chars().find(|c| !pcb_ok.contains(*c)) {
                return Err(format!("agent PSB {}: PCB for {} has PROCOPT={} ({bad}: agents only read)", self.psb.name, pcb.dbd, pcb.procopt));
            }
            if pcb.procseq.is_some() {
                return Err(format!("agent PSB {}: PROCSEQ is not supported for agents", self.psb.name));
            }
            let dbd = dbd_of(&pcb.dbd).ok_or_else(|| format!("agent PSB {}: DBD {} not defined", self.psb.name, pcb.dbd))?;
            if !matches!(dbd.access, Access::Hidam | Access::Hdam | Access::Hisam | Access::Shisam | Access::Phidam | Access::Phdam) {
                return Err(format!("agent PSB {}: {} ({:?}) is not a physical HD or HISAM database", self.psb.name, dbd.name, dbd.access));
            }
            if out.contains_key(&dbd.name) {
                return Err(format!("agent PSB {}: two PCBs for {}", self.psb.name, dbd.name));
            }
            let mut attrs = vec![];
            for ss in &pcb.sensegs {
                let si = dbd.segment(&ss.name).ok_or_else(|| format!("agent PSB {}: SENSEG {} not in {}", self.psb.name, ss.name, dbd.name))?;
                let sg = &dbd.segments[si];
                // The parent must be sensitive too, as of every PSB (Application
                // Programming, SC19-3646-04, "Providing data security", SENSEG, PDF p.107:
                // https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_Application_Programming.pdf).
                if let Some(p) = sg.parent
                    && !pcb.sensegs.iter().any(|x| x.name == dbd.segments[p].name)
                {
                    return Err(format!("agent PSB {}: SENSEG {} without its parent", self.psb.name, ss.name));
                }
                if let Some(o) = &ss.procopt
                    && let Some(bad) = o.chars().find(|c| !seg_ok.contains(*c))
                {
                    return Err(format!("agent PSB {}: SENSEG {} PROCOPT={o} ({bad}: agents only read)", self.psb.name, ss.name));
                }
                attrs.push(ss.name.clone());
                let lay = layout_of(&dbd.name, &ss.name).unwrap_or_else(|| SegLayout::from_dbd(sg));
                // Visible bytes: the key only (K), the sensitive fields, or everything.
                let ranges: Vec<(usize, usize)> = if ss.procopt.as_deref().is_some_and(|o| o.contains('K')) {
                    sg.seq_field().map(|f| vec![(f.start, f.start + f.len)]).unwrap_or_default()
                } else if !ss.senflds.is_empty() {
                    let mut r = vec![];
                    for sf in &ss.senflds {
                        // A field of the DBD, or (a store with a copybook mapping) of the
                        // layout: the DBD declares few fields, the copybook all of them.
                        if let Some(f) = sg.field(&sf.name) {
                            r.push((f.start, f.start + f.len));
                        } else if let Some(f) = lay.field(&sf.name) {
                            r.push((f.offset, f.offset + f.len));
                        } else {
                            return Err(format!("agent PSB {}: SENFLD {} not a field of {}", self.psb.name, sf.name, ss.name));
                        }
                    }
                    r
                } else {
                    vec![(0, usize::MAX)]
                };
                let inside = |a: usize, b: usize| ranges.iter().any(|&(x, y)| x <= a && b <= y);
                for f in &lay.fields {
                    if inside(f.offset, f.offset + f.len) {
                        attrs.push(format!("{}.{}", ss.name, f.name));
                    }
                }
                for d in &lay.derived {
                    attrs.push(format!("{}.{}", ss.name, d.name));
                }
            }
            let known = |attr: &str| -> bool {
                let Some((seg, field)) = attr.split_once('.') else { return false };
                dbd.segment(seg).is_some_and(|si| {
                    let lay = layout_of(&dbd.name, seg).unwrap_or_else(|| SegLayout::from_dbd(&dbd.segments[si]));
                    lay.field(field).is_some() || lay.derived.iter().any(|d| d.name == field)
                })
            };
            let mut preds = vec![];
            let mut all = false;
            for (d, p) in self.rows.iter().filter(|(d, _)| *d == dbd.name) {
                match p {
                    None => all = true,
                    Some(p) => {
                        if !known(&p.attr) {
                            return Err(format!("agent PSB {}: ROWS on {} in {d}: no such field", self.psb.name, p.attr));
                        }
                        // The predicate's segment must be on the path of what it guards:
                        // a sensitive segment.
                        let seg = p.attr.split_once('.').map(|x| x.0).unwrap_or("");
                        if !pcb.sensegs.iter().any(|x| x.name == seg) {
                            return Err(format!("agent PSB {}: ROWS on {} in {d}: segment not sensitive", self.psb.name, p.attr));
                        }
                        // Twins without a unique key are addressed by position: hiding
                        // some of them would show gaps (how many are hidden).
                        if !dbd.segment(seg).is_some_and(|i| dbd.segments[i].unique_key()) {
                            return Err(format!("agent PSB {}: ROWS on {} in {d}: the segment needs a unique sequence field", self.psb.name, p.attr));
                        }
                        preds.push(p.clone());
                    }
                }
            }
            let mut masks: Vec<(String, MaskHow)> = vec![];
            for (d, attr, how) in self.masks.iter().filter(|(d, _, _)| *d == dbd.name) {
                if !known(attr) {
                    return Err(format!("agent PSB {}: MASK on {attr} in {d}: no such field", self.psb.name));
                }
                masks.push((attr.clone(), how.clone()));
                // The same bytes under other names (REDEFINES, overlapping fields) are
                // masked the same way: a mask hides bytes, not a name.
                let (seg, field) = attr.split_once('.').unwrap_or_default();
                if let Some(si) = dbd.segment(seg) {
                    let lay = layout_of(&dbd.name, seg).unwrap_or_else(|| SegLayout::from_dbd(&dbd.segments[si]));
                    if let Some(f) = lay.field(field) {
                        if let MaskHow::Partial(n) | MaskHow::PartialFixed(n) = how {
                            let max = max_display_len(f);
                            if *n >= max {
                                return Err(format!(
                                    "agent PSB {}: MASK on {attr} in {d}: HOW=(PARTIAL,{n}) leaves nothing masked (field length is {max})",
                                    self.psb.name
                                ));
                            }
                        }
                        let (a, b) = (f.offset, f.offset + f.len);
                        for g in lay.fields.iter().filter(|g| g.name != f.name && g.offset < b && a < g.offset + g.len) {
                            let other = format!("{seg}.{}", g.name);
                            if !masks.iter().any(|(x, _)| *x == other) {
                                masks.push((other, MaskHow::Redact));
                            }
                        }
                    }
                }
            }
            let policy = Policy {
                name: format!("{}/{}", self.psb.name, dbd.name),
                predicates: preds,
                all_entities: all,
                attributes: Some(attrs),
                masks,
                mask_personal_data: self.pdata.contains(&dbd.name),
            };
            policy.validate().map_err(|e| format!("agent PSB {}: {e} (add ROWS ... or ROWS DBDNAME={},ALL=YES)", self.psb.name, dbd.name))?;
            out.insert(dbd.name.clone(), policy);
        }
        for (d, _) in &self.rows {
            if !out.contains_key(d) {
                return Err(format!("agent PSB {}: ROWS for {d}, which no PCB names", self.psb.name));
            }
        }
        Ok(out)
    }
}

impl AgentPsb {
    /// The agent PSB as an access profile of an agent (`spec/schema.md` 5): the PSB's
    /// grants and its definition in `ims` as [`oliviadb_dli::ir::from_psb`] gives them, the
    /// ROWS statements as `rows`, MASK as `mask`, PDATA as `pii masked`. An agent reads
    /// the replica: consistency follower, reads as of a time allowed. Field names are
    /// those of the segments' layouts (copybooks), checked by [`AgentPsb::compile`].
    pub fn to_profile(&self, dbd_of: &dyn Fn(&str) -> Option<std::sync::Arc<Dbd>>) -> oliviadb_schema::ir::Profile {
        use oliviadb_schema::ir::{Consistency, Level, Mask, MaskHow as M, PrincipalKind, RowCond, RowOp, Rows};
        let mut p = oliviadb_dli::ir::from_psb(&self.psb, dbd_of, &|_| None);
        p.kind = PrincipalKind::Agent;
        p.cross_aggregate = false;
        p.consistency = Consistency { level: Level::Follower { max_lag_ms: None }, as_of: true };
        let seg_path = |dbd: &str, seg: &str| -> String {
            dbd_of(dbd).and_then(|d| d.segment(seg).map(|i| oliviadb_dli::ir::seg_path(&d, i))).unwrap_or_else(|| format!("{dbd}/{seg}"))
        };
        for (dbd, pred) in &self.rows {
            p.rows.push(match pred {
                None => Rows { on: dbd.clone(), cond: None, via: None },
                Some(pr) => {
                    let (seg, field) = pr.attr.split_once('.').unwrap_or(("", &pr.attr));
                    let op = match pr.op {
                        Op::Eq => RowOp::Eq,
                        Op::Ne => RowOp::Ne,
                        Op::In => RowOp::In,
                    };
                    Rows { on: seg_path(dbd, seg), cond: Some(RowCond { field: field.to_string(), op, values: pr.values.clone() }), via: None }
                }
            });
        }
        for (dbd, attr, how) in &self.masks {
            let (seg, field) = attr.split_once('.').unwrap_or(("", attr));
            let how = match how {
                MaskHow::Redact => M::Redact,
                MaskHow::Token => M::Token,
                MaskHow::Partial(n) => M::Partial(*n as u32),
                MaskHow::PartialFixed(n) => M::PartialFixed(*n as u32),
            };
            p.masks.push(Mask { on: seg_path(dbd, seg), field: field.to_string(), how });
        }
        p.pii_masked = self.pdata.clone();
        p
    }

    /// The agent PSB a profile of an imported agent PSB stands for.
    pub fn from_profile(p: &oliviadb_schema::ir::Profile) -> Result<AgentPsb, String> {
        use oliviadb_schema::ir::{MaskHow as M, RowOp};
        let psb = oliviadb_dli::ir::to_psb(p)?;
        // The segment of a type path: its last type (the root's for the aggregate alone).
        let split = |on: &str| -> (String, Option<String>) {
            let mut it = on.split('/');
            let dbd = it.next().unwrap_or("").to_string();
            (dbd, it.next_back().map(String::from))
        };
        let root_of = |dbd: &str| -> Option<String> {
            // The PCB's first sensitive segment of that database is its root.
            psb.pcbs.iter().find(|c| c.dbd == dbd).and_then(|c| c.sensegs.iter().find(|s| s.parent.is_none()).map(|s| s.name.clone()))
        };
        let mut a = AgentPsb { psb: psb.clone(), rows: vec![], masks: vec![], pdata: vec![] };
        for r in &p.rows {
            let (dbd, seg) = split(&r.on);
            a.rows.push(match &r.cond {
                None => (dbd, None),
                Some(c) => {
                    let seg = seg.or_else(|| root_of(&dbd)).ok_or_else(|| format!("profile {}: rows on {}: no segment", p.name, r.on))?;
                    let op = match c.op {
                        RowOp::Eq => Op::Eq,
                        RowOp::Ne => Op::Ne,
                        RowOp::In => Op::In,
                    };
                    (dbd, Some(Predicate { attr: format!("{seg}.{}", c.field), op, values: c.values.clone() }))
                }
            });
        }
        for m in &p.masks {
            let (dbd, seg) = split(&m.on);
            let seg = seg.or_else(|| root_of(&dbd)).ok_or_else(|| format!("profile {}: mask on {}: no segment", p.name, m.on))?;
            let how = match m.how {
                M::Redact => MaskHow::Redact,
                M::Token => MaskHow::Token,
                M::Partial(n) => MaskHow::Partial(n as usize),
                M::PartialFixed(n) => MaskHow::PartialFixed(n as usize),
            };
            a.masks.push((dbd, format!("{seg}.{}", m.field), how));
        }
        a.pdata = p.pii_masked.clone();
        Ok(a)
    }
}

/// Maximum number of characters a value of `f` can display as (used to reject `HOW=(PARTIAL,n)`
/// that would leave nothing masked, OliviaDB/oliviadb-enterprise#13).
fn max_display_len(f: &FieldLayout) -> usize {
    match f.enc {
        Enc::Char => f.len,
        Enc::Packed { scale, signed } => f.len.saturating_mul(2).saturating_sub(1) + usize::from(signed) + usize::from(scale > 0),
        Enc::Zoned { scale, signed, separate, .. } => f.len.saturating_sub(usize::from(separate)) + usize::from(signed) + usize::from(scale > 0),
        Enc::Binary { scale, signed, .. } => {
            let digits = match f.len {
                0 => 0,
                1 => 3,
                2 => 5,
                4 => 10,
                8 => 19,
                n => n * 3,
            };
            digits + usize::from(signed) + usize::from(scale > 0)
        }
        Enc::Hex => f.len * 2 + 2,
    }
}
