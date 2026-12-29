// SPDX-License-Identifier: Apache-2.0
//! Program specification blocks (PSB) imported from PSBGEN macro source (statements PCB,
//! SENSEG, SENFLD, PSBGEN, END as described in the IMS "System Utilities" manual).

use crate::asm::statements;
use crate::dbd::{GenError, fnv, num};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PcbKind {
    Db,
    Tp,
    Gsam,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Senfld {
    pub name: String,
    /// Offset in the user's view of the segment (0-based).
    pub start: usize,
    pub replace: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Senseg {
    pub name: String,
    pub parent: Option<String>,
    pub procopt: Option<String>,
    pub senflds: Vec<Senfld>,
    /// SSPTR=((n,U|R),...): the DEDB subset pointers the program uses (number, may set).
    pub ssptrs: Vec<(u8, bool)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcbDef {
    pub kind: PcbKind,
    /// DBDNAME= (or NAME= of a GSAM/TP PCB).
    pub dbd: String,
    pub procopt: String,
    pub keylen: usize,
    /// POS=M (multiple positioning).
    pub pos_multiple: bool,
    /// VIEW=MSDB: a DEDB PCB with the MSDB commit view (Application Programming, "DEDBs
    /// with MSDB commit view").
    pub view_msdb: bool,
    pub procseq: Option<String>,
    /// PCBNAME= or the statement label (for AIB calls).
    pub name: Option<String>,
    pub sensegs: Vec<Senseg>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Psb {
    pub name: String,
    pub lang: String,
    pub cmpat: bool,
    /// MAXQ=: the most calls with Q command codes between sync points; 0 when not coded
    /// (System Utilities, "Program Specification Block (PSB) Generation utility").
    pub maxq: u32,
    pub pcbs: Vec<PcbDef>,
    pub source_hash: u64,
}

impl Psb {
    pub fn parse(src: &str) -> Result<Psb, GenError> {
        let what = "PSB";
        let st = statements(src).map_err(|e| GenError { what: what.into(), line: e.line, msg: e.msg })?;
        let mut pcbs: Vec<PcbDef> = vec![];
        let mut psbgen: Option<(String, String, bool, u32)> = None;
        for s in &st {
            let e = |msg: String| GenError { what: what.into(), line: s.line, msg };
            match s.op.as_str() {
                "PCB" => {
                    let kind = match s.word("TYPE").map(|t| t.to_ascii_uppercase()).as_deref() {
                        Some("DB") | None => PcbKind::Db,
                        Some("TP") => PcbKind::Tp,
                        Some("GSAM") => PcbKind::Gsam,
                        Some(o) => return Err(e(format!("PCB TYPE={o}"))),
                    };
                    let dbd = s.word("DBDNAME").or_else(|| s.word("NAME")).or_else(|| s.positional(0).and_then(|v| v.word())).unwrap_or("").to_string();
                    let procopt = s.word("PROCOPT").unwrap_or("A").to_ascii_uppercase();
                    let keylen = if kind == PcbKind::Db { num(s.word("KEYLEN"), s.line, what, "KEYLEN")? } else { 0 };
                    // POS=S|SINGLE or M|MULTIPLE (IMS Application Programming APIs, IMS 15.5,
                    // "DB PCB statement", POS=, p.678); anything else is refused. Where multiple
                    // positioning is not built is refused when the program is scheduled
                    // (program/multipos.rs).
                    let pos_multiple = match s.word("POS").map(|p| p.to_ascii_uppercase()).as_deref() {
                        None | Some("S") | Some("SINGLE") => false,
                        Some("M") | Some("MULTIPLE") => true,
                        Some(o) => return Err(e(format!("PCB POS={o}: give S, SINGLE, M or MULTIPLE"))),
                    };
                    pcbs.push(PcbDef {
                        kind,
                        dbd,
                        procopt,
                        keylen,
                        view_msdb: s.word("VIEW").is_some_and(|v| v.eq_ignore_ascii_case("MSDB")),
                        pos_multiple,
                        procseq: s.word("PROCSEQ").map(String::from),
                        name: s.word("PCBNAME").map(String::from).or_else(|| s.label.clone()),
                        sensegs: vec![],
                    });
                }
                "SENSEG" => {
                    let p = pcbs.last_mut().ok_or_else(|| e("SENSEG before PCB".into()))?;
                    let name = s.word("NAME").ok_or_else(|| e("SENSEG NAME= missing".into()))?.to_string();
                    let parent = s.word("PARENT").filter(|x| *x != "0").map(String::from);
                    let mut ssptrs = vec![];
                    if let Some(crate::asm::Value::List(items)) = s.get("SSPTR") {
                        for it in items {
                            if let Some(n) = it.item_word(0).and_then(|w| w.parse::<u8>().ok()) {
                                ssptrs.push((n, it.item_word(1).is_none_or(|u| u.eq_ignore_ascii_case("U"))));
                            }
                        }
                    }
                    p.sensegs.push(Senseg { name, parent, procopt: s.word("PROCOPT").map(|x| x.to_ascii_uppercase()), senflds: vec![], ssptrs });
                }
                "SENFLD" => {
                    let p = pcbs.last_mut().ok_or_else(|| e("SENFLD before PCB".into()))?;
                    let sg = p.sensegs.last_mut().ok_or_else(|| e("SENFLD before SENSEG".into()))?;
                    let name = s.word("NAME").ok_or_else(|| e("SENFLD NAME= missing".into()))?.to_string();
                    let start = num(s.word("START"), s.line, what, "START")?;
                    let replace = !s.word("REPLACE").is_some_and(|r| r.eq_ignore_ascii_case("NO"));
                    sg.senflds.push(Senfld { name, start: start.saturating_sub(1), replace });
                }
                "PSBGEN" => {
                    let name = s.word("PSBNAME").ok_or_else(|| e("PSBGEN PSBNAME= missing".into()))?.to_string();
                    let lang = s.word("LANG").unwrap_or("COBOL").to_ascii_uppercase();
                    let cmpat = s.word("CMPAT").is_some_and(|c| c.eq_ignore_ascii_case("YES"));
                    // "The maximum number is 32,767. The default value is zero."
                    let maxq = match s.word("MAXQ") {
                        None => 0,
                        v => match num(v, s.line, what, "MAXQ")? {
                            n @ 0..=32767 => n as u32,
                            n => return Err(e(format!("PSBGEN MAXQ={n}: the maximum is 32767"))),
                        },
                    };
                    psbgen = Some((name, lang, cmpat, maxq));
                }
                "END" | "PRINT" | "TITLE" | "SPACE" | "EJECT" => {}
                other @ ("ROWS" | "MASK" | "PDATA") => {
                    return Err(e(format!(
                        "unknown statement {other}: it belongs in an agent (view) PSB, which is kept out of the DL/I library (`dli.views` of the server)"
                    )));
                }
                other => return Err(e(format!("unknown statement {other}"))),
            }
        }
        let (name, lang, cmpat, maxq) = psbgen.ok_or_else(|| GenError {
            what: what.into(),
            line: crate::asm::suspect_continuations(src).first().copied().unwrap_or(0),
            msg: format!("no PSBGEN statement{}", crate::asm::continuation_hint(src)),
        })?;
        Ok(Psb { name, lang, cmpat, maxq, pcbs, source_hash: fnv(src) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue 149: a statement of 72 columns has a non-blank column 72, which continues it on the
    /// next line (HLASM Language Reference, continuation-indicator field) and swallows PSBGEN; the
    /// error names the line.
    #[test]
    fn a_column_72_continuation_that_swallows_psbgen_is_named() {
        let src = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=4\n         SENSEG NAME=PART,PARENT=0\n         SENFLD NAME=ACCTNO,START=1,REPLACE=NO                         X\n         PSBGEN LANG=COBOL,PSBNAME=P1\n         END\n";
        assert_eq!(src.lines().nth(2).unwrap().chars().count(), 72);
        let e = Psb::parse(src).unwrap_err();
        assert_eq!(e.line, 3, "{e:?}");
        assert!(e.msg.contains("no PSBGEN statement") && e.msg.contains("column 72 of line 3"), "{e:?}");
    }

    #[test]
    fn a_statement_of_an_agent_psb_says_where_it_belongs() {
        for st in ["ROWS", "MASK", "PDATA"] {
            let src =
                format!("         PCB   TYPE=DB,DBDNAME=D,PROCOPT=G,KEYLEN=4\n         {st:5} DBDNAME=D\n         PSBGEN LANG=COBOL,PSBNAME=P\n         END\n");
            let e = Psb::parse(&src).unwrap_err();
            assert!(e.msg.contains(&format!("unknown statement {st}")) && e.msg.contains("dli.views"), "{e:?}");
        }
    }

    #[test]
    fn parse_psb() {
        let src = "         PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT=A,KEYLEN=26\n         SENSEG NAME=CUST,PARENT=0\n         SENSEG NAME=ACCT,PARENT=CUST,PROCOPT=G\n         SENFLD NAME=ACCTNO,START=1\n         SENFLD NAME=BAL,START=11,REPLACE=NO\nGSPCB    PCB   TYPE=GSAM,DBDNAME=GSDB,PROCOPT=GS\n         PSBGEN LANG=COBOL,PSBNAME=BANKPSB,CMPAT=YES\n         END\n";
        let p = Psb::parse(src).unwrap();
        assert_eq!(p.name, "BANKPSB");
        assert!(p.cmpat);
        assert_eq!(p.pcbs.len(), 2);
        assert!(!p.pcbs[0].pos_multiple);
        // POS=M or MULTIPLE asks for multiple positioning; other values are refused.
        for pos in ["M", "MULTIPLE", "m"] {
            assert!(Psb::parse(&src.replace("KEYLEN=26", &format!("KEYLEN=26,POS={pos}"))).unwrap().pcbs[0].pos_multiple);
        }
        let e = Psb::parse(&src.replace("KEYLEN=26", "KEYLEN=26,POS=X")).unwrap_err();
        assert!(e.msg.contains("POS=X"), "{e:?}");
        assert!(!Psb::parse(&src.replace("KEYLEN=26", "KEYLEN=26,POS=S")).unwrap().pcbs[0].pos_multiple);
        assert_eq!(p.pcbs[0].sensegs[1].senflds[1].start, 10);
        assert!(!p.pcbs[0].sensegs[1].senflds[1].replace);
        assert_eq!(p.pcbs[1].kind, PcbKind::Gsam);
        assert_eq!(p.pcbs[1].name.as_deref(), Some("GSPCB"));
    }

    #[test]
    fn parse_subset_pointer_sensitivity() {
        let src = "         PCB   TYPE=DB,DBDNAME=FPDB,PROCOPT=A,KEYLEN=10\n         SENSEG NAME=ROOT,PARENT=0\n         SENSEG NAME=TRAN,PARENT=ROOT,SSPTR=((1,U),(3,R))\n         PSBGEN LANG=COBOL,PSBNAME=FPPSB\n         END\n";
        let p = Psb::parse(src).unwrap();
        assert_eq!(p.pcbs[0].sensegs[1].ssptrs, vec![(1, true), (3, false)]);
    }
}
