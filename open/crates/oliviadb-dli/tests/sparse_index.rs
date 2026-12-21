// SPDX-License-Identifier: Apache-2.0
//! Sparse secondary indexes from a DBD as partial indexes (OliviaDB/oliviadb#217).
//!
//! NULLVAL: a source whose search fields all hold the null character is not indexed (System
//! Utilities, SC19-4228-02, XDFLD statement, NULLVAL=; Database Administration, SC19-4214-02,
//! "Sparse indexing"). A single TYPE=C search field in the indexed segment maps to
//! `where FIELD != "<the character repeated over the field>"`; the rest stays in the `ims`
//! member. EXTRTN= (Exit Routines, SC19-4217-02) is refused for a native index, by name.

use oliviadb_dli::dbd::Dbd;
use oliviadb_dli::ir::{library, native_index_refusal};
use oliviadb_schema::ir::IndexOp;
use std::sync::Arc;

fn dbd(xdfld: &str, fields: &str) -> Arc<Dbd> {
    Arc::new(
        Dbd::parse(&format!(
            "         DBD   NAME=PDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=20
         FIELD NAME=(PNO,SEQ,U),BYTES=4,START=1
{fields}         LCHILD NAME=(XSEG,PXDB),PTR=INDX
         XDFLD NAME=XC,{xdfld}
"
        ))
        .unwrap(),
    )
}

fn idx() -> Arc<Dbd> {
    Arc::new(
        Dbd::parse(
            "         DBD   NAME=PXDB,ACCESS=(INDEX,VSAM)
         SEGM  NAME=XSEG,PARENT=0,BYTES=10
         FIELD NAME=(XK,SEQ,U),BYTES=10,START=1
         LCHILD NAME=(PART,PDB),INDEX=XC
",
        )
        .unwrap(),
    )
}

const COLOR: &str = "         FIELD NAME=COLOR,BYTES=6,START=5\n";

fn first_index(d: Arc<Dbd>) -> oliviadb_schema::ir::Schema {
    library("t", 1, &[d, idx()], &[])
}

#[test]
fn nullval_blank_on_one_character_field_is_a_where_condition() {
    let sc = first_index(dbd("SRCH=COLOR,SUBSEQ=PNO,NULLVAL=BLANK", COLOR));
    let ix = sc.indexes.iter().find(|i| i.name == "XC").unwrap();
    let c = ix.cond.as_ref().expect("a condition");
    assert_eq!((c.field.as_str(), c.op, c.values.clone()), ("COLOR", IndexOp::Ne, vec!["      ".to_string()]));
    // The schema text reads back with the same condition, and the `ims` member keeps NULLVAL.
    let text = oliviadb_schema::fmt::format(&sc);
    let back = oliviadb_schema::load(&text).unwrap();
    let b = back.indexes.iter().find(|i| i.name == "XC").unwrap();
    assert_eq!(b.cond, ix.cond, "{text}");
    assert!(native_index_refusal(b).is_ok());
    // The DBD made from it still has NULLVAL.
    let d = oliviadb_dli::ir::to_dbd(back.aggregate("PDB").unwrap(), &back.indexes).unwrap();
    assert!(d.segments[0].xdflds[0].nullval.is_some());
}

#[test]
fn nullval_character_other_than_blank() {
    // The character is repeated over the field; a character outside ASCII stays in `ims`.
    let mut d = (*dbd("SRCH=COLOR,SUBSEQ=PNO,NULLVAL=BLANK", COLOR)).clone();
    for (c, want) in [(b'*', Some("******")), (0xE9, None)] {
        d.segments[0].xdflds[0].nullval = Some(oliviadb_dli::dbd::NullVal::Char(c));
        let got = oliviadb_dli::ir::nullval_condition(&d, 0, &d.segments[0].xdflds[0]).map(|c| c.values[0].clone());
        assert_eq!(got.as_deref(), want);
    }
}

#[test]
fn nullval_that_a_condition_cannot_say_is_refused_for_a_native_index() {
    // A raw byte value, two search fields: no condition, and the refusal names NULLVAL.
    let two = format!("{COLOR}         FIELD NAME=SIZ,BYTES=2,START=11\n");
    for (x, f) in [("SRCH=COLOR,SUBSEQ=PNO,NULLVAL=ZERO", COLOR.to_string()), ("SRCH=(COLOR,SIZ),SUBSEQ=PNO,NULLVAL=BLANK", two)] {
        let sc = first_index(dbd(x, &f));
        let ix = sc.indexes.iter().find(|i| i.name == "XC").unwrap();
        assert!(ix.cond.is_none(), "{x}");
        let e = native_index_refusal(ix).unwrap_err();
        assert!(e.contains("NULLVAL") && e.contains("XC"), "{e}");
    }
}

#[test]
fn extrtn_is_refused_by_name() {
    let sc = first_index(dbd("SRCH=COLOR,SUBSEQ=PNO,NULLVAL=BLANK,EXTRTN=XEXIT", COLOR));
    let ix = sc.indexes.iter().find(|i| i.name == "XC").unwrap();
    // The NULLVAL part is still a condition; the exit routine is what a native index cannot do.
    assert!(ix.cond.is_some());
    let e = native_index_refusal(ix).unwrap_err();
    assert!(e.contains("EXTRTN=XEXIT") && e.contains("XC"), "{e}");
}

#[test]
fn an_index_without_nullval_has_no_condition_and_is_not_refused() {
    let sc = first_index(dbd("SRCH=COLOR,SUBSEQ=PNO", COLOR));
    let ix = sc.indexes.iter().find(|i| i.name == "XC").unwrap();
    assert!(ix.cond.is_none() && native_index_refusal(ix).is_ok());
}

// OliviaDB/oliviadb#611. IMS Version 13 System Utilities (SC19-3662), DBDGEN, XDFLD, NULLVAL=: a
// 1-byte self-defining term (X'10', C'Z', 5, B'00101101') or BLANK (C' ' or X'40') or ZERO (X'00' or
// 0, not C'0'). The tokenizer removes quotes, so the old parser read C'N' as `C` and X'40' as `X`.
#[test]
fn nullval_self_defining_terms_are_read_as_the_manual_defines_them() {
    use oliviadb_dli::dbd::NullVal;
    let nv = |v: &str| -> Option<NullVal> {
        Dbd::parse(&format!("         DBD   NAME=PDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=PART,PARENT=0,BYTES=20\n         FIELD NAME=(PNO,SEQ,U),BYTES=4,START=1\n         FIELD NAME=COLOR,BYTES=1,START=5\n         LCHILD NAME=(XSEG,PXDB),PTR=INDX\n         XDFLD NAME=XC,SRCH=COLOR,SUBSEQ=PNO,NULLVAL={v}\n")).unwrap().segments[0].xdflds[0].nullval
    };
    assert_eq!(nv("C'N'"), Some(NullVal::Char(b'N')));
    assert_eq!(nv("C'n'"), Some(NullVal::Char(b'n')));
    assert_eq!(nv("X'40'"), Some(NullVal::Byte(0x40)));
    assert_eq!(nv("x'9f'"), Some(NullVal::Byte(0x9F)));
    assert_eq!(nv("64"), Some(NullVal::Byte(64)));
    assert_eq!(nv("5"), Some(NullVal::Byte(5)));
    assert_eq!(nv("B'00101101'"), Some(NullVal::Byte(0b00101101)));
    assert_eq!(nv("BLANK"), Some(NullVal::Char(b' ')));
    assert_eq!(nv("ZERO"), Some(NullVal::Byte(0)));
    // A malformed value is refused with the statement's line.
    for bad in ["X'ZZ'", "X'1'", "C'NN'", "256", "B'102'", "N"] {
        let e = Dbd::parse(&format!("         DBD   NAME=PDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=PART,PARENT=0,BYTES=20\n         FIELD NAME=(PNO,SEQ,U),BYTES=4,START=1\n         FIELD NAME=COLOR,BYTES=1,START=5\n         LCHILD NAME=(XSEG,PXDB),PTR=INDX\n         XDFLD NAME=XC,SRCH=COLOR,SUBSEQ=PNO,NULLVAL={bad}\n")).unwrap_err().to_string();
        assert!(e.contains("line 6") && e.contains("NULLVAL"), "{bad}: {e}");
    }
    // The export says the character it suppresses; a raw byte stays in the `ims` member only.
    let sc = first_index(dbd("SRCH=COLOR,SUBSEQ=PNO,NULLVAL=C'N'", COLOR));
    assert_eq!(sc.indexes.iter().find(|i| i.name == "XC").unwrap().cond.as_ref().unwrap().values, vec!["NNNNNN".to_string()]);
    let sc = first_index(dbd("SRCH=COLOR,SUBSEQ=PNO,NULLVAL=X'40'", COLOR));
    assert!(sc.indexes.iter().find(|i| i.name == "XC").unwrap().cond.is_none());
}
