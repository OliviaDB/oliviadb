// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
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
    let t = oliviadb_schema::fmt::format(&oliviadb_schema::Schema { name: "x".into(), version: 1, aggregates: vec![], indexes: vec![], profiles: vec![p] });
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
