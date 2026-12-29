// SPDX-License-Identifier: Apache-2.0
//! Members of the generated code that would have one name (OliviaDB/oliviadb#922). That the code
//! generated for the names that are renamed compiles is checked with the languages' compilers in
//! `oliviadb-server/tests/codegen_names.rs`.

use oliviadb_schema::codegen::{Lang, dsl};

const LANGS: [(Lang, &str); 4] = [(Lang::Java, "Java"), (Lang::Ts, "TypeScript"), (Lang::Python, "Python"), (Lang::Rust, "Rust")];

fn generate(schema: &str, lang: Lang, opts: dsl::DslOptions) -> Result<String, String> {
    let sc = oliviadb_schema::load(schema).unwrap();
    dsl::generate(&sc, lang, &opts).map(|f| f.into_iter().map(|x| x.1).collect())
}

fn client(fields: &str, children: &str) -> String {
    format!("schema t version 1\naggregate Client {{\n  key id: string(8)\n  1 name: string(40)\n{fields}\n{children}\n}}\n")
}

/// A field under the plural of a child type: refused in every language, naming both and the ways
/// out; `--plural` is one of them.
#[test]
fn a_field_named_like_the_list_of_a_child() {
    let s = client("  2 notes: text optional", "  child Note ordered { 1 body: text }");
    for (lang, name) in LANGS {
        let e = generate(&s, lang, Default::default()).unwrap_err();
        for part in ["Client: the field notes", "child type Note (plural `Notes`)", name, "--plural Note=WORD", "rename the field"] {
            assert!(e.contains(part), "{part}: {e}");
        }
        let plurals = [("Note".to_string(), "memos".to_string())].into();
        generate(&s, lang, dsl::DslOptions { plurals, ..Default::default() }).unwrap();
    }
    let w = oliviadb_schema::lint::warnings(&oliviadb_schema::load(&s).unwrap());
    assert!(w.iter().any(|x| x.starts_with("Client.notes: has the name of the list of the child type Note")), "{w:?}");
    // A profile that does not read the children has no list in its model.
    let s = format!("{s}profile app for service \"app\" {{\n  get Client/{{id}}\n}}\n");
    generate(&s, Lang::Java, dsl::DslOptions { profile: Some("app".into()), ..Default::default() }).unwrap();
}

#[test]
fn two_names_that_give_one_identifier() {
    let twins = client("", "  child Note ordered { 1 body: text }\n  child Memo ordered { 1 body: text }");
    let fields = client("  2 key: string(8) optional\n  3 key_: string(8) optional", "");
    let cases = client("  2 ab_c: string(8) optional\n  3 abC: string(8) optional", "");
    let types = client("  2 kind: enum { a = \"a\" }", "  child ClientKind [k: string(8)] unique { 1 body: text }");
    for (lang, _) in LANGS {
        for api in [1, 2] {
            let opts = || dsl::DslOptions { api, admin: api == 2, ..Default::default() };
            let one_plural = || dsl::DslOptions { plurals: [("Note".to_string(), "Memos".to_string())].into(), ..opts() };
            let e = generate(&twins, lang, one_plural()).unwrap_err();
            assert!(e.contains("Note and Memo have the same plural `Memos`"), "{e}");
            assert!(generate(&fields, lang, opts()).unwrap_err().contains("the fields key and key_"));
            assert!(generate(&cases, lang, opts()).unwrap_err().contains("the fields ab_c and abC"));
            assert!(generate(&types, lang, opts()).unwrap_err().contains("the class ClientKind"));
        }
    }
}

/// Enum members that differ in case only: one name in Java, Python and Rust, two in TypeScript.
#[test]
fn enum_members_of_one_identifier() {
    let s = client("  2 kind: enum { a_b = \"1\", aB = \"2\" }", "");
    for lang in [Lang::Java, Lang::Python, Lang::Rust] {
        let e = generate(&s, lang, Default::default()).unwrap_err();
        assert!(e.contains("Client.kind: the enum members a_b and aB"), "{e}");
    }
    generate(&s, Lang::Ts, Default::default()).unwrap();
}

/// A generated member gives way to a field of its name; the field keeps it.
#[test]
fn a_field_named_like_a_generated_member() {
    let s = client("  2 list: int32 optional\n  3 add_list: int32 optional\n  4 a: string(8) optional\n  5 a_cmp: string(8) optional", "");
    let py = generate(&s, Lang::Python, Default::default()).unwrap();
    assert!(py.contains("add_list: int | None = _d.UNSET") && py.contains("add_list_: int = _d.UNSET"), "{py}");
    let rust = generate(&s, Lang::Rust, Default::default()).unwrap();
    assert!(rust.contains("pub fn a_cmp(self, v: ") && rust.contains("pub fn a_cmp_(self, c: Cmp"), "{rust}");
}

/// Two child types whose names are singular and plural of each other: the path class would have one
/// name for the step to one and the list of the other. Java overloads them, and 0.7.0 generated code
/// that compiled: it is accepted there and warned of. Version 2 code has neither method.
#[test]
fn a_child_named_like_the_list_of_its_sibling() {
    let s = client("", "  child Entry [n: string(4)] { 1 body: text }\n  child Entries [n: string(4)] { 1 body: text }");
    for (lang, name) in LANGS {
        let v1 = generate(&s, lang, Default::default());
        if lang == Lang::Java {
            v1.unwrap();
        } else {
            let e = v1.unwrap_err();
            for part in ["child type Entries", "child type Entry (plural `Entries`)", name, "--plural Entry=WORD"] {
                assert!(e.contains(part), "{part}: {e}");
            }
            let plurals = [("Entry".to_string(), "EntryRows".to_string())].into();
            generate(&s, lang, dsl::DslOptions { plurals, ..Default::default() }).unwrap();
        }
        generate(&s, lang, dsl::DslOptions { api: 2, admin: true, ..Default::default() }).unwrap();
    }
    let w = oliviadb_schema::lint::warnings(&oliviadb_schema::load(&s).unwrap());
    assert!(w.iter().any(|x| x.starts_with("Client: the list of the child type Entry") && x.contains("0.8.0")), "{w:?}");
}

/// A node type whose class would hide a name the generated code imports or uses is refused where it
/// did not compile, and accepted where it did.
#[test]
fn a_type_that_hides_a_name_of_the_language() {
    let child = |c: &str| client("", &format!("  child {c} [n: string(4)] {{ 1 body: text }}"));
    let refused: [(&str, &[Lang]); 6] = [
        ("Value", &[Lang::Rust]),
        ("String", &[Lang::Rust, Lang::Java]),
        ("Record", &[Lang::Ts]),
        ("New", &[Lang::Java]),
        ("None", &[Lang::Python]),
        ("FromText", &[Lang::Rust, Lang::Python, Lang::Java]),
    ];
    for (word, langs) in refused {
        for (lang, _) in LANGS {
            let r = generate(&child(word), lang, Default::default());
            if langs.contains(&lang) {
                let e = r.expect_err(word);
                assert!(e.contains(word) || e.contains("from_text") || e.contains("fromText"), "{lang:?} {word}: {e}");
            } else {
                r.unwrap_or_else(|e| panic!("{lang:?} {word}: {e}"));
            }
        }
    }
}
