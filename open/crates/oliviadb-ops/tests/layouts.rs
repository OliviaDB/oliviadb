// SPDX-License-Identifier: Apache-2.0
//! `oliviadb layouts`: the registry of a store read only (list, show with the source texts as
//! registered) and a COBOL copybook from a layout, from the store or from a file as
//! `GET /v1/admin/layouts/{id}` gives it. The copybook's PICTURE and USAGE follow the Enterprise
//! COBOL V6.3 Language Reference, SC27-8713-02, "Computational items" (pp. 228-230): packed
//! decimal two digits a byte less the sign's half, binary of 2 bytes as S9(4) COMP-5.

use oliviadb_ops::cli::run;

const DBD: &str = "         DBD   NAME=ACCTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ACCT,PARENT=0,BYTES=16
         FIELD NAME=(ACCTNO,SEQ,U),BYTES=6,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";

const COPYBOOK: &str = "       01 ACCT-REC.\n          05 ACCTNO PIC X(6).\n          05 BAL    PIC S9(7)V99 COMP-3.\n          05 FLAGS  PIC S9(4) COMP-5.\n";

fn oliviadb(args: &[&str]) -> (i32, String) {
    let mut out = vec![];
    let code = run(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &mut out);
    (code, String::from_utf8(out).unwrap())
}

fn layout_json() -> String {
    format!(
        r#"{{"fields":[{{"encoding":"char(37)","length":6,"name":"ACCTNO","number":1,"offset":0}},{{"encoding":"packed","length":5,"name":"BAL","number":2,"offset":6,"scale":2}},{{"encoding":"binary-be","length":2,"name":"FLAGS","number":3,"offset":11}}],"ims":{{"dbd":"ACCTDB"}},"length":16,"node_type":"ACCT","source":{{"kind":"copybook","name":"ACCTREC","text":{}}},"variants":[]}}"#,
        oliviadb_core::json::Json::Str(COPYBOOK.into()).canonical()
    )
}

#[test]
fn list_show_and_copybook() {
    let d = std::env::temp_dir().join(format!("oliviadb-ops-layouts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let lib = d.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("ACCTDB.dbd"), DBD).unwrap();
    let store = d.join("store");
    let id = {
        let mut sys = oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), store.to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
        sys.load_library(&lib).unwrap();
        sys.register_layout("ACCTDB", &layout_json()).unwrap().id()
    };
    let s = store.to_str().unwrap();
    let l = lib.to_str().unwrap();
    let (code, out) = oliviadb(&["layouts", "list", "--store", s, "--lib", l]);
    assert_eq!(code, 0, "{out}");
    let row = out.lines().nth(1).unwrap();
    let cols: Vec<&str> = row.split_whitespace().collect();
    assert_eq!(&cols[1..5], ["1", "ACCTDB", "ACCT", "16"], "{out}");
    assert!(row.ends_with("copybook ACCTREC (text)"), "{out}");
    // show: the layout with its source text as registered.
    let (code, out) = oliviadb(&["layouts", "show", &id[..15], "--store", s, "--lib", l]);
    assert_eq!(code, 0, "{out}");
    let j = oliviadb_core::json::Json::parse(&out).unwrap();
    assert_eq!(j.get("id").and_then(|v| v.as_str()), Some(id.as_str()));
    let src = &j.get("sources").unwrap().as_arr().unwrap()[0];
    assert_eq!(src.get("text").and_then(|v| v.as_str()), Some(COPYBOOK));
    // copybook: X(6), 5 bytes packed with 2 decimals = S9(7)V9(2) COMP-3, 2 bytes binary = S9(4) COMP-5, the rest FILLER.
    let (code, cb) = oliviadb(&["layouts", "copybook", &id, "--store", s, "--lib", l]);
    assert_eq!(code, 0, "{cb}");
    let items: Vec<&str> = cb.lines().filter(|x| x.contains(" 05 ")).map(str::trim).collect();
    assert_eq!(items, ["05  ACCT-ACCTNO PIC X(6).", "05  ACCT-BAL PIC S9(7)V9(2) COMP-3.", "05  ACCT-FLAGS PIC S9(4) COMP-5.", "05  FILLER PIC X(3)."]);
    // The same from a file holding the layout in the admin API's shape (its `layout` member).
    let doc = d.join("layout.json");
    std::fs::write(&doc, out.as_bytes()).unwrap();
    let (code, again) = oliviadb(&["layouts", "copybook", "--from", doc.to_str().unwrap()]);
    assert_eq!((code, again), (0, cb));
    // Refusals: an id no layout has, an ambiguous or too short prefix.
    assert_eq!(oliviadb(&["layouts", "show", "sha256:0000000000", "--store", s, "--lib", l]).0, 1);
    assert_eq!(oliviadb(&["layouts", "show", "sha2", "--store", s, "--lib", l]).0, 1);
    let _ = std::fs::remove_dir_all(&d);
}

/// `--out -` writes to standard output for `show` and `copybook` (the code takes `-` as it does for
/// `extract`), so the usage says `--out FILE|-` on each line that has `--out` (OliviaDB/oliviadb#986).
#[test]
fn the_usage_of_layouts_says_out_takes_a_dash() {
    for args in [&["--help"][..], &["layouts", "--help"][..]] {
        let (code, help) = oliviadb(args);
        assert_eq!(code, 0, "{help}");
        let lines: Vec<&str> = help.lines().filter(|l| l.contains("oliviadb layouts") && l.contains("--out")).collect();
        assert_eq!(lines.len(), 3, "{help}");
        for l in lines {
            assert!(l.contains("[--out FILE|-]"), "{l}");
        }
    }
}
