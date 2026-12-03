// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Import of DBDs and PSBs from the records of an IMS catalog database: the catalog's
//! segments, in hierarchic sequence, as (segment name, data) pairs, laid out as Database
//! Administration, SC19-4214-02, chapter 11 "Format of records in the IMS catalog
//! database" (p.55-103) gives them. Each DBD or PSB record becomes DBDGEN or PSBGEN source,
//! which [`crate::System::define_dbd`] / [`crate::System::define_psb`] then read as any other.
//!
//! Offsets below are the chapter's: 1 is the first byte of the segment (its tables start
//! the LEN field at offset 1). Character fields (type C) are in the catalog's character
//! set (`cs`), binary fields (type X) big-endian.
//!
//! What the chapter leaves open is refused with an error naming it, never guessed: the
//! encoding of XDFLD NULLVAL (5 bytes of type X; any non-zero value is refused), a field
//! placed by STARTAFT instead of START, and the segment types this import does not read
//! (Fast Path AREA and LCH2IDX, the Data Capture CAPXDBD and CAPXSEGM, the alternative
//! field maps MAP, CASE, CFLD, MAR, CMAR, the properties PROP and CPROP, the vendor
//! segments). Remarks (`*RMK`), the PSB's DBD intent list (DBDXREF) and external alias
//! names are not part of DBDGEN or PSBGEN semantics OliviaDB uses and are skipped. The
//! XML documents of the catalog's GUR call are not read (their schemas are not public).

use crate::ebcdic::Charset;

/// One catalog segment: its name and its data as stored.
#[derive(Debug, Clone)]
pub struct CatSegment {
    pub name: String,
    pub data: Vec<u8>,
}

/// A definition read from a catalog record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    /// "DBD" or "PSB".
    pub kind: String,
    pub name: String,
    /// DBDGEN or PSBGEN source.
    pub source: String,
}

struct Rec<'a> {
    seg: &'a CatSegment,
    cs: Charset,
}

impl Rec<'_> {
    fn c(&self, off: usize, len: usize) -> Result<String, String> {
        let b = self.seg.data.get(off - 1..off - 1 + len).ok_or_else(|| format!("catalog segment {}: shorter than offset {off}+{len}", self.seg.name))?;
        Ok(String::from_utf8_lossy(&self.cs.decode(b)).trim_matches(|c| c == ' ' || c == '\0').to_string())
    }

    fn x(&self, off: usize, len: usize) -> Result<u64, String> {
        let b = self.seg.data.get(off - 1..off - 1 + len).ok_or_else(|| format!("catalog segment {}: shorter than offset {off}+{len}", self.seg.name))?;
        Ok(b.iter().fold(0u64, |a, &v| (a << 8) | v as u64))
    }
}

/// An assembler statement of `op` with `operands`, continued (non-blank column 72, next
/// line from column 16) where it does not fit in column 71.
fn stmt(out: &mut String, op: &str, operands: &[String]) {
    let mut line = format!("{:<15}", format!("{:<9}{op} ", ""));
    let mut first = true;
    for (i, o) in operands.iter().enumerate() {
        let piece = if i + 1 < operands.len() { format!("{o},") } else { o.clone() };
        if !first && line.len() + piece.len() > 71 {
            out.push_str(&format!("{line:<71}X\n"));
            line = format!("{:<15}", "");
        }
        line.push_str(&piece);
        first = false;
    }
    out.push_str(&line);
    out.push('\n');
}

const SKIPPED: &[&str] = &["DBDRMK", "DSETRMK", "SEGMRMK", "FLDRMK", "LCHRMK", "XDFLDRMK", "PSBRMK", "PCBRMK", "SSRMK", "SFRMK", "DBDXREF"];

/// Read every DBD and PSB record of `segs` (catalog segments in hierarchic sequence, each
/// record starting with its HEADER).
pub fn import(segs: &[CatSegment], cs: Charset) -> Result<Vec<Imported>, String> {
    let mut out = vec![];
    let mut i = 0;
    while i < segs.len() {
        if segs[i].name != "HEADER" {
            return Err(format!("catalog segment {} where a HEADER (the root of a record) was expected", segs[i].name));
        }
        let mut j = i + 1;
        while j < segs.len() && segs[j].name != "HEADER" {
            j += 1;
        }
        let h = Rec { seg: &segs[i], cs };
        let kind = h.c(9, 8)?;
        let name = h.c(17, 8)?;
        let body: Vec<&CatSegment> = segs[i + 1..j].iter().filter(|s| !SKIPPED.contains(&s.name.as_str())).collect();
        let source = match kind.as_str() {
            "DBD" => dbd(&name, &body, cs)?,
            "PSB" => psb(&name, &body, cs)?,
            k => return Err(format!("catalog record {name}: resource type {k:?}, not DBD or PSB")),
        };
        out.push(Imported { kind, name, source });
        i = j;
    }
    Ok(out)
}

fn opt(v: &str) -> Option<String> {
    (!v.is_empty()).then(|| v.to_string())
}

fn list(items: Vec<String>) -> String {
    let items: Vec<String> = items.into_iter().filter(|x| !x.is_empty()).collect();
    if items.len() == 1 { items[0].clone() } else { format!("({})", items.join(",")) }
}

fn dbd(name: &str, body: &[&CatSegment], cs: Charset) -> Result<String, String> {
    let mut src = String::new();
    let mut seen_dbd = false;
    for seg in body {
        let r = Rec { seg, cs };
        let ctx = |e: String| format!("DBD {name}: {e}");
        match seg.name.as_str() {
            "DBD" => {
                // Database Administration, SC19-4214-02, Table 16: ACCESS 29(7), OSACC 36(4), PSNAME 53(8), RMNAME 61(8), RMRBN
                // 69(4), RMBYTES 73(4), RMANCH 77(2).
                if seen_dbd {
                    return Err(ctx("two DBD segments in one record (more than one version)".into()));
                }
                seen_dbd = true;
                let mut ops = vec![format!("NAME={name}"), format!("ACCESS={}", list(vec![r.c(29, 7)?, r.c(36, 4)?]))];
                let rm = r.c(61, 8)?;
                if !rm.is_empty() {
                    let mut p = vec![rm, r.x(77, 2)?.to_string(), r.x(69, 4)?.to_string()];
                    let bytes = r.x(73, 4)?;
                    if bytes > 0 {
                        p.push(bytes.to_string());
                    }
                    ops.push(format!("RMNAME=({})", p.join(",")));
                }
                if let Some(ps) = opt(&r.c(53, 8)?) {
                    ops.push(format!("PSNAME={ps}"));
                }
                stmt(&mut src, "DBD", &ops);
            }
            "DSET" => {
                // Database Administration, SC19-4214-02, Table 19: DD1 9(8), DD2 17(8).
                let mut ops = vec![];
                if let Some(d) = opt(&r.c(9, 8)?) {
                    ops.push(format!("DD1={d}"));
                }
                if let Some(d) = opt(&r.c(17, 8)?) {
                    ops.push(format!("DD2={d}"));
                }
                if !ops.is_empty() {
                    stmt(&mut src, "DATASET", &ops);
                }
            }
            "SEGM" => {
                // Database Administration, SC19-4214-02, Table 31: IMSNAME 9(8), PARPHY 17(8) (the physical parent: the field's
                // name; the table's description says "logical parent"), PARTYPE 25(4),
                // PARLOG 29(8), PARCHK 37(8), DBNAME 45(8), BYTE1 53(4), BYTE2 57(4), RULE1
                // 69(3), RULE2 72(5), SRCSEG1 77(8), SRCFBK1 85(4), SRCDBN1 89(8), SRCSEG2
                // 97(8), SRCFBK2 105(4), SRCDBN2 109(8), COMPRTN 117(8), SSPTR 171(2),
                // TYPE 173(3).
                let seg_name = r.c(9, 8)?;
                let phys = opt(&r.c(17, 8)?).unwrap_or_else(|| "0".into());
                let lparent = r.c(29, 8)?;
                let parent = if lparent.is_empty() {
                    phys
                } else {
                    format!("(({}),({}))", list(vec![phys, r.c(25, 4)?]), [lparent, r.c(37, 8)?, r.c(45, 8)?].join(","))
                };
                let (b1, b2) = (r.x(53, 4)?, r.x(57, 4)?);
                let mut ops = vec![format!("NAME={seg_name}"), format!("PARENT={parent}")];
                ops.push(if b2 > 0 { format!("BYTES=({b1},{b2})") } else { format!("BYTES={b1}") });
                let (r1, r2) = (r.c(69, 3)?, r.c(72, 5)?);
                if !r1.is_empty() || !r2.is_empty() {
                    ops.push(format!("RULES=({r1},{r2})"));
                }
                let mut source = vec![];
                for (s, f, d) in [(77, 85, 89), (97, 105, 109)] {
                    if let Some(sg) = opt(&r.c(s, 8)?) {
                        source.push(format!("({sg},{},{})", r.c(f, 4)?, r.c(d, 8)?));
                    }
                }
                if !source.is_empty() {
                    ops.push(format!("SOURCE=({})", source.join(",")));
                }
                if let Some(c) = opt(&r.c(117, 8)?) {
                    ops.push(format!("COMPRTN={c}"));
                }
                let ssptr = r.x(171, 2)?;
                if ssptr > 0 {
                    ops.push(format!("SSPTR={ssptr}"));
                }
                if let Some(t) = opt(&r.c(173, 3)?) {
                    ops.push(format!("TYPE={t}"));
                }
                stmt(&mut src, "SEGM", &ops);
            }
            "FLD" => {
                // Database Administration, SC19-4214-02, Table 21: IMSNAME 9(8), NAMESEQ 17(3), SEQUM 20(1), BYTES 21(2), START
                // 23(2), TYPE 25(1), STARTAFT 713(128).
                let f = r.c(9, 8)?;
                let start = r.x(23, 2)?;
                if start == 0 {
                    let after = r.c(713, 128).unwrap_or_default();
                    return Err(ctx(format!("field {f}: placed after {after:?} (STARTAFT) rather than by START, which this import does not read")));
                }
                let nm = if r.c(17, 3)? == "SEQ" { format!("NAME=({f},SEQ,{})", opt(&r.c(20, 1)?).unwrap_or_else(|| "U".into())) } else { format!("NAME={f}") };
                let mut ops = vec![nm, format!("BYTES={}", r.x(21, 2)?), format!("START={start}")];
                if let Some(t) = opt(&r.c(25, 1)?) {
                    ops.push(format!("TYPE={t}"));
                }
                stmt(&mut src, "FIELD", &ops);
            }
            "LCHILD" => {
                // Database Administration, SC19-4214-02, Table 24: IMSNAME 9(8), DBNAME 17(8), PTR 25(4), PAIR 29(8), INDEX 37(8),
                // RULES 45(5).
                let mut ops = vec![format!("NAME=({},{})", r.c(9, 8)?, r.c(17, 8)?)];
                for (k, off, len) in [("PTR", 25, 4), ("PAIR", 29, 8), ("INDEX", 37, 8), ("RULES", 45, 5)] {
                    if let Some(v) = opt(&r.c(off, len)?) {
                        ops.push(format!("{k}={v}"));
                    }
                }
                stmt(&mut src, "LCHILD", &ops);
            }
            "XDFLD" => {
                // Database Administration, SC19-4214-02, Table 33: NAME 9(8), SEGMENT 17(8), SRCH1-5 25.., SUBSEQ1-5 65..,
                // DDATA1-5 105.., EXITRTN 145(8), CONSTANT 165(5), NULLVAL 170(5, X).
                let x = r.c(9, 8)?;
                let fields = |base: usize| -> Result<Vec<String>, String> { (0..5).map(|k| r.c(base + 8 * k, 8)).collect() };
                if r.x(170, 5)? != 0 {
                    return Err(ctx(format!("XDFLD {x}: NULLVAL is set, and the chapter does not give the encoding of its 5 bytes")));
                }
                if let Some(c) = opt(&r.c(165, 5)?) {
                    return Err(ctx(format!("XDFLD {x}: CONSTANT={c} (shared secondary indexes) is not supported")));
                }
                let mut ops = vec![format!("NAME={x}")];
                if let Some(s) = opt(&r.c(17, 8)?) {
                    ops.push(format!("SEGMENT={s}"));
                }
                ops.push(format!("SRCH={}", list(fields(25)?)));
                for (k, base) in [("SUBSEQ", 65), ("DDATA", 105)] {
                    let v: Vec<String> = fields(base)?.into_iter().filter(|s| !s.is_empty()).collect();
                    if !v.is_empty() {
                        ops.push(format!("{k}={}", list(v)));
                    }
                }
                if let Some(e) = opt(&r.c(145, 8)?) {
                    ops.push(format!("EXTRTN={e}"));
                }
                stmt(&mut src, "XDFLD", &ops);
            }
            other => return Err(ctx(format!("catalog segment type {other} is not imported (docs/limits.md)"))),
        }
    }
    if !seen_dbd {
        return Err(format!("DBD {name}: the record has no DBD segment"));
    }
    src.push_str(&format!("{:<9}DBDGEN\n{:<9}FINISH\n{:<9}END\n", "", "", ""));
    Ok(src)
}

fn psb(name: &str, body: &[&CatSegment], cs: Charset) -> Result<String, String> {
    let mut src = String::new();
    let mut psbgen: Option<Vec<String>> = None;
    for seg in body {
        let r = Rec { seg, cs };
        let ctx = |e: String| format!("PSB {name}: {e}");
        match seg.name.as_str() {
            "PSB" => {
                // Database Administration, SC19-4214-02, Table 38: LANG 37(6), CMPAT 53(1).
                let mut ops = vec![];
                if let Some(l) = opt(&r.c(37, 6)?) {
                    ops.push(format!("LANG={l}"));
                }
                ops.push(format!("PSBNAME={name}"));
                if r.c(53, 1)? == "Y" {
                    ops.push("CMPAT=YES".into());
                }
                psbgen = Some(ops);
            }
            "PCB" => {
                // Database Administration, SC19-4214-02, Table 36: IMSNAME 9(8), PCBNAME 17(8), LABEL 25(8), TYPE 33(4), PROCOPT
                // 37(4), PROCSEQ 41(8), KEYLEN 57(2), POS 70(1).
                let t = r.c(33, 4)?;
                if t != "DB" {
                    return Err(ctx(format!("PCB TYPE={t} is not imported (only database PCBs)")));
                }
                let label = r.c(25, 8)?;
                let mut ops = vec!["TYPE=DB".to_string(), format!("DBDNAME={}", r.c(9, 8)?)];
                if let Some(p) = opt(&r.c(37, 4)?) {
                    ops.push(format!("PROCOPT={p}"));
                }
                ops.push(format!("KEYLEN={}", r.x(57, 2)?));
                if let Some(p) = opt(&r.c(41, 8)?) {
                    ops.push(format!("PROCSEQ={p}"));
                }
                if let Some(p) = opt(&r.c(17, 8)?) {
                    ops.push(format!("PCBNAME={p}"));
                }
                if let Some(p) = opt(&r.c(70, 1)?) {
                    ops.push(format!("POS={p}"));
                }
                let mut line = String::new();
                stmt(&mut line, "PCB", &ops);
                if !label.is_empty() {
                    line.replace_range(..label.len().min(8), &label);
                }
                src.push_str(&line);
            }
            "SS" => {
                // Database Administration, SC19-4214-02, Table 43: IMSNAME 9(8), PARENT 17(8) ("0" for a root), PROCOPT 25(4),
                // SSPTRCNT 31(2), SSPNUMnn/SSPSENnn from 289, 4 bytes apart.
                let mut ops = vec![format!("NAME={}", r.c(9, 8)?), format!("PARENT={}", opt(&r.c(17, 8)?).unwrap_or_else(|| "0".into()))];
                if let Some(p) = opt(&r.c(25, 4)?) {
                    ops.push(format!("PROCOPT={p}"));
                }
                let n = r.x(31, 2)? as usize;
                if n > 8 {
                    return Err(ctx(format!("SENSEG {}: {n} subset pointers, the record has room for 8", r.c(9, 8)?)));
                }
                if n > 0 {
                    let ptrs: Vec<String> =
                        (0..n).map(|k| Ok(format!("({},{})", r.x(289 + 4 * k, 2)?, r.c(291 + 4 * k, 1)?))).collect::<Result<_, String>>()?;
                    ops.push(format!("SSPTR=({})", ptrs.join(",")));
                }
                stmt(&mut src, "SENSEG", &ops);
            }
            "SF" => {
                // Database Administration, SC19-4214-02, Table 41: IMSNAME 9(8), START 17(2), REPL 19(1).
                let mut ops = vec![format!("NAME={}", r.c(9, 8)?), format!("START={}", r.x(17, 2)?)];
                if r.c(19, 1)? == "N" {
                    ops.push("REPLACE=NO".into());
                }
                stmt(&mut src, "SENFLD", &ops);
            }
            other => return Err(ctx(format!("catalog segment type {other} is not imported (docs/limits.md)"))),
        }
    }
    let Some(g) = psbgen else { return Err(format!("PSB {name}: the record has no PSB segment")) };
    stmt(&mut src, "PSBGEN", &g);
    src.push_str(&format!("{:<9}END\n", ""));
    Ok(src)
}

#[cfg(test)]
mod tests {
    use super::stmt;

    #[test]
    fn long_statements_continue_in_column_72() {
        let mut src = String::new();
        stmt(&mut src, "DBD", &["NAME=LONGDB".into(), "ACCESS=(HIDAM,VSAM)".into()]);
        let ops: Vec<String> = ["NAME=KIDLONG1", "PARENT=0", "BYTES=(30000,10000)", "RULES=(LLL,FIRST)", "COMPRTN=MYCOMPR1", "SSPTR=3", "TYPE=DIR"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        stmt(&mut src, "SEGM", &ops);
        assert!(src.lines().all(|l| l.len() <= 72) && src.lines().count() == 3, "{src}");
        assert_eq!(src.lines().nth(1).unwrap().as_bytes()[71], b'X');
        let d = crate::dbd::Dbd::parse(&src).unwrap();
        let g = &d.segments[0];
        assert_eq!((g.name.as_str(), g.bytes, g.min_bytes, g.comprtn.as_deref(), g.ssptr), ("KIDLONG1", 30000, Some(10000), Some("MYCOMPR1"), 3));
    }
}
