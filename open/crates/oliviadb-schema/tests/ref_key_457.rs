// SPDX-License-Identifier: Apache-2.0
//! A `ref` as a key part (OliviaDB/oliviadb#457, spec/schema.md 4.15).

use oliviadb_schema::codegen::Lang;
use oliviadb_schema::codegen::dsl::{DslOptions, generate};

const OK: &str = r#"schema links version 1
aggregate Part { key no: string(8) 1 name: string(20) }
aggregate Item {
  key no: string(4)
  child Uses [part: ref Part on delete restrict] unique { 1 qty: int32 }
}
profile app for service "app" {
  get Part/{no}
  insert Part
  insert Item
  get Item/{no}/Uses/{part}
  insert Item/{no}/Uses
}
"#;

fn problems(src: &str) -> String {
    match oliviadb_schema::load(src) {
        Ok(_) => String::new(),
        Err(e) => e.iter().map(|d| d.msg.clone()).collect::<Vec<_>>().join("\n"),
    }
}

#[test]
fn a_ref_to_a_root_with_one_string_key_is_a_key_part() {
    assert_eq!(problems(OK), "");
    let sc = oliviadb_schema::load(OK).unwrap();
    // The stored key is the target's key, a string part (the same bytes and order).
    let core = oliviadb_schema::core::core_schema(sc.aggregate("Item").unwrap(), 0).unwrap();
    assert_eq!(core.types.len(), 2);
}

#[test]
fn the_formatted_schema_keeps_the_key_part() {
    let sc = oliviadb_schema::load(OK).unwrap();
    let text = oliviadb_schema::fmt::format(&sc);
    assert!(text.contains("part: ref Part on delete restrict"), "{text}");
    assert_eq!(oliviadb_schema::load(&text).unwrap().aggregates, sc.aggregates);
}

#[test]
fn other_targets_are_refused_naming_the_part() {
    for (src, want) in [
        (OK.replace("ref Part", "ref Item/Uses"), "part: a ref key part names the root of an aggregate"),
        (OK.replace("ref Part", "ref ../Other"), "part: a ref key part names the root of an aggregate"),
        (OK.replace("ref Part", "ref Nope"), "part: ref Nope names no aggregate"),
        (OK.replace("key no: string(8) 1 name", "key no: int32 1 name"), "part: a ref key part needs a target whose key is one string part"),
        (
            OK.replace("key no: string(8) 1 name", "key no: string(8) ebcdic(37) 1 name").replace("string(8) ebcdic(37)", "string(8, ebcdic(37))"),
            "part: a ref key part needs a target whose key is one string part",
        ),
        (OK.replace("on delete restrict", "on delete restrict on erase cascade"), "`on erase cascade` is not offered on a key part"),
    ] {
        let got = problems(&src);
        assert!(got.contains(want), "{src}\nwanted {want:?}, got {got:?}");
    }
}

#[test]
fn clients_are_generated_for_every_language() {
    let sc = oliviadb_schema::load(OK).unwrap();
    for lang in [Lang::Rust, Lang::Ts, Lang::Python, Lang::Java, Lang::OpenApi] {
        for api in [1, 2] {
            if lang == Lang::OpenApi && api == 2 {
                continue;
            }
            let o = DslOptions { profile: Some("app".into()), api, ..Default::default() };
            let files = generate(&sc, lang, &o).unwrap_or_else(|e| panic!("{lang:?} api {api}: {e}"));
            let all = files.into_iter().map(|f| f.1).collect::<Vec<_>>().join("\n");
            assert!(all.contains("Uses"), "{lang:?} api {api}");
            // Api 2 takes the key part as a reference to the target (the typed key of the part).
            let want = match lang {
                Lang::Rust => "part: Ref<Part>",
                Lang::Ts => "readonly part: Ref<Part>;",
                Lang::Python => "part: Ref[Part]",
                Lang::Java => "Ref<Part> part",
                Lang::OpenApi => "",
            };
            if api == 2 {
                assert!(all.contains(want), "{lang:?}: {want}\n{all}");
            }
        }
    }
}
