// SPDX-License-Identifier: Apache-2.0
//! Agent PSBs as access profiles of agents (spec/schema.md 5): agent PSB -> profile ->
//! `.olv` text -> profile -> agent PSB gives the same agent PSB, and it compiles to the
//! same policies.

use oliviadb_dli::dbd::Dbd;
use oliviadb_dli_view::agentpsb::AgentPsb;
use std::sync::Arc;

const DBD: &str = "         DBD   NAME=CUSTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CUST,PARENT=0,BYTES=32
         FIELD NAME=(CNO,SEQ,U),BYTES=4,START=1,TYPE=C
         FIELD NAME=NAME,BYTES=10,START=5,TYPE=C
         FIELD NAME=BRANCH,BYTES=5,START=15,TYPE=C
         FIELD NAME=TAXID,BYTES=9,START=20,TYPE=C
         FIELD NAME=BAL,BYTES=4,START=29,TYPE=P
         SEGM  NAME=ACCT,PARENT=CUST,BYTES=8
         FIELD NAME=(ANO,SEQ,U),BYTES=4,START=1,TYPE=C
         FIELD NAME=ATYPE,BYTES=1,START=5,TYPE=C
         FIELD NAME=LIMIT,BYTES=3,START=6,TYPE=P
         SEGM  NAME=NOTE,PARENT=CUST,BYTES=20
         FIELD NAME=NTEXT,BYTES=20,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";

/// A know-your-customer agent: customers of the user's branch only, the tax id hidden,
/// names partly shown, the branch itself not visible.
fn kyc() -> String {
    format!(
        "         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=G,KEYLEN=8
         SENSEG NAME=CUST,PARENT=0
         SENFLD NAME=CNO,START=1
         SENFLD NAME=NAME,START=5
         SENFLD NAME=TAXID,START=15
         SENFLD NAME=BAL,START=24
         SENSEG NAME=ACCT,PARENT=CUST
         SENSEG NAME=NOTE,PARENT=CUST
         PSBGEN LANG=COBOL,PSBNAME=AGTKYC
{:<71}X
               VALUE=$USER.BRANCH
         MASK  DBDNAME=CUSTDB,SEGMENT=CUST,FIELD=TAXID,HOW=REDACT
         MASK  DBDNAME=CUSTDB,SEGMENT=CUST,FIELD=NAME,HOW=(PARTIAL,3)
         END
",
        "         ROWS  DBDNAME=CUSTDB,SEGMENT=CUST,FIELD=BRANCH,OP=EQ,"
    )
}

/// An operations agent: every customer, customer numbers pseudonymized (so customers are
/// addressed by opaque names), no notes.
const OPS: &str = "         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=GO,KEYLEN=8
         SENSEG NAME=CUST,PARENT=0
         SENSEG NAME=ACCT,PARENT=CUST
         PSBGEN LANG=COBOL,PSBNAME=AGTOPS
         ROWS  DBDNAME=CUSTDB,ALL=YES
         MASK  DBDNAME=CUSTDB,SEGMENT=CUST,FIELD=CNO,HOW=TOKEN
         MASK  DBDNAME=CUSTDB,SEGMENT=CUST,FIELD=TAXID,HOW=REDACT
         END
";

fn round_trip(src: &str) {
    let dbd = Arc::new(Dbd::parse(DBD).unwrap());
    let mut a = AgentPsb::parse(src).unwrap();
    a.psb.source_hash = 0;
    let d = dbd.clone();
    let dbd_of = move |n: &str| (n == d.name).then(|| d.clone());
    let p = a.to_profile(&dbd_of);
    let mut sc = oliviadb_dli::ir::library("agents", 1, std::slice::from_ref(&dbd), &[]);
    sc.profiles.push(p.clone());
    let text = oliviadb_schema::fmt::format(&sc);
    let back = oliviadb_schema::load(&text).unwrap_or_else(|e| panic!("{}\n{text}", oliviadb_schema::report("agents.olv", &e)));
    assert_eq!(back.profiles[0], p, "{text}");
    let again = AgentPsb::from_profile(&back.profiles[0]).unwrap();
    assert_eq!(again, a);
    let pol = |x: &AgentPsb| {
        format!("{:?}", {
            let mut v: Vec<_> = x.compile(&dbd_of, &|_, _| None).unwrap().into_iter().collect();
            v.sort_by(|a, b| a.0.cmp(&b.0));
            v
        })
    };
    assert_eq!(pol(&again), pol(&a));
}

#[test]
fn kyc_agent_psb_round_trips() {
    round_trip(&kyc());
    let p = AgentPsb::parse(&kyc()).unwrap().to_profile(&|_| Some(Arc::new(Dbd::parse(DBD).unwrap())));
    let t = oliviadb_schema::fmt::format(&oliviadb_schema::Schema {
        name: "x".into(),
        version: 1,
        aggregates: vec![],
        indexes: vec![],
        profiles: vec![p],
        views: vec![],
    });
    // The statements as the agent PSB says them.
    assert!(t.contains("profile AGTKYC for agent \"AGTKYC\" {"), "{t}");
    assert!(t.contains("consistency follower, as_of allowed"), "{t}");
    assert!(t.contains("rows CUSTDB where BRANCH = $user.branch"), "{t}");
    assert!(t.contains("mask CUSTDB.TAXID redact") && t.contains("mask CUSTDB.NAME partial(3)"), "{t}");
    assert!(t.contains("get CUSTDB/{CNO} fields(CNO, NAME, TAXID, BAL)") && t.contains("list CUSTDB/{CNO}/ACCT"), "{t}");
}

#[test]
fn ops_agent_psb_round_trips() {
    round_trip(OPS);
}

/// Issue 149: a MASK statement with operands that do not exist is named, with its line, the
/// way an unknown operand of any statement is; the error does not claim a missing PSBGEN.
#[test]
fn a_mask_with_unknown_operands_is_named() {
    let bad = "         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=G,KEYLEN=8
         SENSEG NAME=CUST,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=AGENTPSB
         MASK  DBDNAME=CUSTDB,SEGMENT=CUST,FIELD=NAME,TYPE=PARTIAL,KEEP=3
         END
";
    let e = AgentPsb::parse(bad).unwrap_err();
    assert!(e.contains("PSB AGENTPSB") && e.contains("line 4") && e.contains("MASK") && e.contains("TYPE"), "{e}");
    assert!(!e.contains("no PSBGEN"), "{e}");
}

/// Issue 149: a MASK line of 72 columns has a non-blank column 72, which continues it onto the
/// PSBGEN line (HLASM Language Reference, continuation-indicator field); the error names the
/// line instead of only "no PSBGEN statement".
#[test]
fn a_mask_line_ending_in_column_72_names_the_continuation() {
    let mask = "         MASK DBDNAME=PARTDB,SEGMENT=PART,FIELD=DESC,HOW=PARTIAL,KEEP=3";
    let mask = format!("{mask}{}", "X".repeat(72 - mask.len()));
    assert_eq!(mask.len(), 72);
    let src = format!(
        "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=4\n         SENSEG NAME=PART,PARENT=0\n{mask}\n         PSBGEN LANG=COBOL,PSBNAME=AGENTPSB\n         END\n"
    );
    let e = AgentPsb::parse(&src).unwrap_err();
    assert!(e.contains("no PSBGEN statement") && e.contains("column 72 of line 3"), "{e}");
}

/// OliviaDB/oliviadb-enterprise#13 (item 3): an unknown `MASK ... HOW=` names the accepted values
/// without Rust debug formatting, and `HOW=(PARTIAL,n)` that leaves nothing masked (n >= field
/// length) is refused at compile/start naming field, length, and value.
#[test]
fn mask_unknown_how_and_partial_leaving_nothing_masked_are_refused() {
    let bogus = "         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=G,KEYLEN=4
         SENSEG NAME=CUST,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=BOGUS
         ROWS  DBDNAME=CUSTDB,ALL=YES
         MASK  DBDNAME=CUSTDB,SEGMENT=CUST,FIELD=TAXID,HOW=BOGUS
         END
";
    let e = AgentPsb::parse(bogus).unwrap_err();
    assert!(e.contains("BOGUS") && e.contains("REDACT") && e.contains("TOKEN") && e.contains("PARTIAL") && !e.contains("Some("), "{e}");

    let dbd = Arc::new(Dbd::parse(DBD).unwrap());
    let dbd_of = |n: &str| (n == "CUSTDB").then(|| dbd.clone());
    // TAXID in DBD is BYTES=9 (TYPE=C): PARTIAL,999 and PARTIAL,9 leave nothing masked.
    for n in [999usize, 9usize] {
        let src = format!(
            " PCB TYPE=DB,DBDNAME=CUSTDB,PROCOPT=G,KEYLEN=4
 SENSEG NAME=CUST,PARENT=0
 PSBGEN LANG=COBOL,PSBNAME=MK
 ROWS DBDNAME=CUSTDB,ALL=YES
 MASK DBDNAME=CUSTDB,SEGMENT=CUST,FIELD=TAXID,HOW=(PARTIAL,{n})
 END
"
        );
        let a = AgentPsb::parse(&src).unwrap();
        let e = a.compile(&dbd_of, &|_, _| None).unwrap_err();
        assert!(e.contains("CUST.TAXID") && e.contains("9") && e.contains(&n.to_string()), "n={n}: {e}");
    }
    // PARTIAL,4 on 9-byte TAXID masks 5 bytes and compiles cleanly.
    let ok = " PCB TYPE=DB,DBDNAME=CUSTDB,PROCOPT=G,KEYLEN=4
 SENSEG NAME=CUST,PARENT=0
 PSBGEN LANG=COBOL,PSBNAME=MK
 ROWS DBDNAME=CUSTDB,ALL=YES
 MASK DBDNAME=CUSTDB,SEGMENT=CUST,FIELD=TAXID,HOW=(PARTIAL,4)
 END
";
    let a = AgentPsb::parse(ok).unwrap();
    a.compile(&dbd_of, &|_, _| None).unwrap();
}

/// The fenced blocks of a Markdown page.
fn blocks(page: &str) -> Vec<String> {
    let (mut out, mut block) = (vec![], None::<String>);
    for l in page.lines() {
        match (&mut block, l.trim_start().starts_with("```")) {
            (None, true) => block = Some(String::new()),
            (Some(_), true) => out.extend(block.take()),
            (Some(b), false) => {
                b.push_str(l);
                b.push('\n');
            }
            (None, false) => {}
        }
    }
    out
}

fn docs() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs")
}

/// The agent PSB of the agent data access page compiles as it is printed, and no DBD or PSB statement
/// printed on any page runs into column 72 without meaning to (OliviaDB/oliviadb#913).
#[test]
fn the_psb_examples_of_the_docs_are_source_that_compiles() {
    let page = std::fs::read_to_string(docs().join("agent-data.md")).unwrap();
    let example = blocks(&page).into_iter().find(|b| b.contains("PSBNAME=AGTKYC")).expect("the agent PSB example");
    let a = AgentPsb::parse(&example).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(a.psb.name, "AGTKYC");

    let mut dirs = vec![docs()];
    while let Some(d) = dirs.pop() {
        for f in std::fs::read_dir(d).unwrap().map(|e| e.unwrap().path()) {
            if f.is_dir() {
                dirs.push(f);
            } else if f.extension().is_some_and(|e| e == "md") {
                for b in blocks(&std::fs::read_to_string(&f).unwrap()) {
                    let lines: Vec<&str> = b.lines().collect();
                    for (n, l) in lines.iter().enumerate() {
                        let op = l.split_whitespace().next().unwrap_or("");
                        let statement = l.starts_with("        ")
                            && ["PCB", "SENSEG", "SENFLD", "PSBGEN", "ROWS", "MASK", "PDATA", "DBD", "SEGM", "FIELD", "LCHILD", "XDFLD"].contains(&op);
                        // Past column 71 only as a marked continuation: the next line starts in column 16.
                        if statement && l.chars().count() > 71 {
                            let next = lines.get(n + 1).copied().unwrap_or("");
                            assert!(l.chars().count() == 72 && next.starts_with("               "), "{}: {l}", f.display());
                        }
                    }
                }
            }
        }
    }
}

/// The error for a line that runs into column 72 names the column and the line.
#[test]
fn a_statement_past_column_71_is_named() {
    let long = kyc().replace(
        &format!("{:<71}X\n               ", "         ROWS  DBDNAME=CUSTDB,SEGMENT=CUST,FIELD=BRANCH,OP=EQ,"),
        "         ROWS  DBDNAME=CUSTDB,SEGMENT=CUST,FIELD=BRANCH,OP=EQ,",
    );
    let e = AgentPsb::parse(&long).unwrap_err();
    assert!(e.contains("column 72 of line 10 is not blank"), "{e}");
}

const ROW_HEAD: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=10\n         SENSEG NAME=PART,PARENT=0\n         SENSEG NAME=STOCK,PARENT=PART\n         PSBGEN LANG=COBOL,PSBNAME=X\n";
const LONG_ROW: &str = "         ROWS  DBDNAME=PARTDB,SEGMENT=PART,FIELD=PARTNO,OP=NE,VALUE=P00001";

/// A line of an access profile that column 71 would cut is refused and named: the statement
/// reader takes columns 1 to 71, and column 72 continues (HLASM Language Reference,
/// "Continuation-indicator field").
#[test]
fn a_line_that_column_71_would_cut_is_refused() {
    let psb = |body: &str| format!("{ROW_HEAD}{body}");
    let short = "         ROWS  DBDNAME=PARTDB,SEGMENT=PART,FIELD=PARTNO,OP=NE,VALUE=1\n         END\n";
    AgentPsb::parse(&psb(short)).unwrap();
    assert_eq!(LONG_ROW.len(), 74);
    let second = "         ROWS  DBDNAME=PARTDB,SEGMENT=PART,FIELD=DESC,OP=EQ,VALUE=BOLT";
    let exact = &LONG_ROW[..72];
    for (body, what) in [
        (format!("{LONG_ROW}\n         END\n"), "then END"),
        (format!("{LONG_ROW}\n{second}\n         END\n"), "then a second rule"),
        (format!("{LONG_ROW}\n         PDATA DBDNAME=PARTDB\n         END\n"), "then PDATA"),
        (format!("{LONG_ROW}\n\n         END\n"), "then a blank line"),
        (format!("{LONG_ROW}\n               PDATA DBDNAME=PARTDB\n         END\n"), "then a statement in column 16"),
        (format!("{LONG_ROW}\n               X\n         END\n"), "text past column 72, then column 16"),
        (format!("{exact}\n                    PDATA DBDNAME=PARTDB\n         END\n"), "then an indented line"),
    ] {
        let e = AgentPsb::parse(&psb(&body)).expect_err(what);
        assert!(e.contains("line 5"), "{what}: {e}");
    }
    // The last line of the file: cut with column 72 blank, or continued onto nothing.
    let spaced = "         ROWS  DBDNAME=PARTDB,SEGMENT=PART,FIELD=DESC,OP=EQ,VALUE='BOLT AB CD'";
    assert_eq!(spaced.as_bytes()[71], b' ', "{}", spaced.len());
    for last in [LONG_ROW, spaced] {
        let e = AgentPsb::parse(&psb(last)).unwrap_err();
        assert!(e.contains("line 5"), "{e}");
    }
}

/// A deliberate continuation (column 72 marked, text from column 16), sequence numbers in
/// columns 73 to 80 and a long remark stay accepted.
#[test]
fn a_deliberate_continuation_is_read() {
    let first = "         ROWS  DBDNAME=PARTDB,SEGMENT=PART,FIELD=PARTNO,OP=NE,";
    let next = "               VALUE=P00001";
    let psb = |body: &str| format!("{ROW_HEAD}{body}\n         END\n");
    AgentPsb::parse(&psb(&format!("{first:<71}X\n{next}"))).unwrap();
    AgentPsb::parse(&psb(&format!("{first:<71}X00000010\n{next:<72}00000020"))).unwrap();
    // Broken in the middle of a value, at column 71.
    let mid = "         ROWS  DBDNAME=PARTDB,SEGMENT=PART,FIELD=PARTNO,OP=NE,VALUE=P00X";
    assert_eq!(mid.len(), 72);
    let a = AgentPsb::parse(&psb(&format!("{mid}\n               001"))).unwrap();
    assert_eq!(
        a,
        AgentPsb::parse(&psb(&format!("{first:<71}X\n               VALUE=P00001")))
            .map(|mut b| {
                b.psb.source_hash = a.psb.source_hash;
                b
            })
            .unwrap()
    );
    // A remark past column 72 after the operands have ended: nothing is lost.
    AgentPsb::parse(&psb(&format!("{:<72}remark", "         PDATA DBDNAME=PARTDB"))).unwrap();
}
