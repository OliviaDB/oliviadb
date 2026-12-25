// SPDX-License-Identifier: Apache-2.0
//! `schema fmt --write` does not remove comments (docs/schema-language.md, OliviaDB/oliviadb#918).

fn fmt(file: &std::path::Path, write: bool) -> (i32, String) {
    let mut args: Vec<String> = vec!["fmt".into(), file.to_str().unwrap().into()];
    if write {
        args.push("--write".into());
    }
    let mut out = vec![];
    let code = oliviadb_ops::schema_cmd::run("schema", &args, &mut out).unwrap();
    (code, String::from_utf8(out).unwrap())
}

#[test]
fn write_refuses_a_file_with_comments_and_leaves_it() {
    let f = std::env::temp_dir().join(format!("oliviadb-fmt-{}.olv", std::process::id()));
    let text = "schema x version 1\naggregate A {\n  key id: string(4)\n  1 a: int32   // keep me\n}\n";
    std::fs::write(&f, text).unwrap();
    assert_eq!(fmt(&f, true).0, 3);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), text);
    let (code, out) = fmt(&f, false);
    assert!(code == 0 && out.contains("1 a: int32") && !out.contains("keep me"), "{code} {out}");
    // Two slashes in a string are not a comment: the file is written.
    std::fs::write(&f, "schema x version 1\naggregate A {\n  key id: string(4)\n  1 a: string(20) backfill \"http://x\"\n}\n").unwrap();
    let (code, out) = fmt(&f, true);
    assert_eq!(code, 0, "{out}");
    assert!(std::fs::read_to_string(&f).unwrap().contains("http://x"));
    let _ = std::fs::remove_file(f);
}
