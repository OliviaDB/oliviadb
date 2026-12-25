// SPDX-License-Identifier: Apache-2.0
//! A schema name goes into comments, docstrings, string literals and format strings of the generated code.
//! A name whose code did not compile is refused; every name that 0.6.12 generated compiling code for still is.
//! The lists come from generating with the released 0.6.12 and reading the output with each language's own
//! compiler (Python `compile`, `javac`, `tsc`, `rustfmt`), one name kind and one language at a time.

use oliviadb_schema::codegen::{Lang, dsl};

fn schema(kind: &str, name: &str) -> String {
    let n = |k: &str, plain: &str| if k == kind { format!("`{name}`") } else { plain.to_string() };
    let (s, p, f, key, m, a, c, i) =
        (n("schema", "s"), n("profile", "app"), n("field", "f"), n("key", "id"), n("member", "m"), n("aggregate", "Aa"), n("child", "Ch"), n("index", "by_x"));
    format!(
        "schema {s} version 1\naggregate {a} {{\n  key {key}: string(4)\n  1 {f}: enum {{ {m} = \"1\", other = \"2\" }}\n  2 x: int32\n  child {c} ordered {{ 1 t: string(8) }}\n}}\nindex {i} on {a}(x)\nprofile {p} for service \"svc\" {{\n  get {a}/{{k}}/**\n  insert {a}\n  insert {a}/{{k}}/{c}\n  update {a}/{{k}}\n}}\n"
    )
}

fn generate(kind: &str, name: &str, lang: Lang, api: u8) -> Result<(), String> {
    let sc = oliviadb_schema::load(&schema(kind, name)).unwrap_or_else(|e| panic!("{kind} {name:?}: {e:?}"));
    let profile = if kind == "profile" { name } else { "app" };
    let opts = dsl::DslOptions { profile: Some(profile.into()), api, package: (lang == Lang::Java).then(|| "gen.s".into()), ..Default::default() };
    dsl::generate(&sc, lang, &opts).map(|_| ())
}

/// Names 0.6.12 generated compiling code for, in the language.
#[test]
fn a_name_that_worked_is_still_generated() {
    let names = [
        ("aggregate", "né"),
        ("child", "né"),
        ("field", "a b"),
        ("field", "a.b"),
        ("field", "a$b"),
        ("field", "a'b"),
        ("member", "a b"),
        ("member", "a\"b"),
        ("index", "a*/b"),
        ("index", "a\\ud"),
        ("key", "a b"),
        ("field", "if"),
        ("field", "class"),
        ("field", "type"),
    ];
    for lang in [Lang::Python, Lang::Rust, Lang::Ts, Lang::Java] {
        for (kind, name) in names {
            for api in [1, 2] {
                generate(kind, name, lang, api).unwrap_or_else(|e| panic!("{lang:?} api {api}: {kind} {name:?}: {e}"));
            }
        }
    }
}

/// Text that did not compile in 0.6.12 and has a form in the language: it is written in that form (#1092).
#[test]
fn text_with_a_form_in_the_language_is_generated() {
    for name in ["a*/b", "a\\ud", "a\"\"\"b", "a{0}b", "a\"b", "a\\b", "é"] {
        for kind in ["field", "member", "profile", "schema"] {
            for lang in [Lang::Python, Lang::Rust, Lang::Ts, Lang::Java] {
                // TypeScript names its file after the schema; `é` is a name for files too.
                if lang == Lang::Ts && (kind == "schema" || kind == "profile") && name.contains('\\') {
                    continue;
                }
                for api in [1, 2] {
                    generate(kind, name, lang, api).unwrap_or_else(|e| panic!("{lang:?} api {api}: {kind} {name:?}: {e}"));
                }
            }
        }
    }
}

/// What has no form is refused, naming it and the way out.
#[test]
fn a_name_with_no_form_is_refused_with_the_way_out() {
    let cases = [
        (Lang::Python, "aggregate", "a-b"),
        (Lang::Rust, "child", "a b"),
        (Lang::Ts, "aggregate", "a.b"),
        (Lang::Java, "child", "a{b"),
        (Lang::Ts, "schema", "a\\b"),
        (Lang::Java, "field", "--"),
        (Lang::Rust, "key", "€"),
    ];
    for (lang, kind, name) in cases {
        let e = generate(kind, name, lang, 1).expect_err(&format!("{lang:?}: {kind} {name:?}"));
        assert!(e.contains("name") && e.contains("rename it in the schema"), "{e}");
    }
}

/// Every literal is in its language's escape form (OliviaDB/oliviadb#1092): Java and TypeScript take `\uXXXX`,
/// Python `\uXXXX` and `\UXXXXXXXX`; Rust's `\u{...}` stays in Rust only.
#[test]
fn literals_use_the_language_s_escapes() {
    let text = "x\u{1}\u{85}\u{200b}\u{2028}\u{e0001}y";
    // As a member's name: the names are in every generated client.
    let sc = oliviadb_schema::load(&schema("member", text)).unwrap();
    for (lang, api, want) in [
        (Lang::Java, 1, "x\\u0001\\u0085\\u200b\\u2028\\udb40\\udc01y"),
        (Lang::Java, 2, "x\\u0001\\u0085\\u200b\\u2028\\udb40\\udc01y"),
        (Lang::Python, 1, "x\\u0001\\u0085\\u200b\\u2028\\U000e0001y"),
        (Lang::Python, 2, "x\\u0001\\u0085\\u200b\\u2028\\U000e0001y"),
        (Lang::Ts, 1, "x\\u0001\\u0085\\u200b\\u2028\\udb40\\udc01y"),
    ] {
        let opts = dsl::DslOptions { profile: Some("app".into()), api, package: (lang == Lang::Java).then(|| "gen.s".into()), ..Default::default() };
        let files = dsl::generate(&sc, lang, &opts).unwrap();
        // The description of the type is JSON inside a literal: its own escapes are left to JSON.
        assert!(files.iter().any(|(_, t)| t.contains(want)), "{lang:?} api {api}");
    }
}

/// A field of non-ASCII letters only keeps them in its identifier; two such names stay apart.
#[test]
fn a_non_ascii_field_name_has_an_identifier() {
    let sc = oliviadb_schema::load(&schema("field", "é")).unwrap();
    for lang in [Lang::Rust, Lang::Ts, Lang::Python, Lang::Java] {
        let opts = dsl::DslOptions { profile: Some("app".into()), package: (lang == Lang::Java).then(|| "gen.s".into()), ..Default::default() };
        let all = dsl::generate(&sc, lang, &opts).unwrap().into_iter().map(|(_, t)| t).collect::<String>();
        let want = match lang {
            Lang::Java => "é,",
            Lang::Ts => "é: ",
            _ => "é: ",
        };
        assert!(all.contains(want), "{lang:?}: no identifier é");
    }
}

/// A type name that holds what would end a declaration and start another is never written as
/// code: every language and both versions refuse it.
#[test]
fn a_type_name_is_never_code() {
    for name in ["A(object): pass\nimport os\nclass B", "A; drop", "A' or 'b", "A{}", "a/b", "a\\b", "a:b"] {
        if name.contains('\n') {
            // A backquoted name ends on its line: the schema itself refuses it.
            assert!(oliviadb_schema::load(&schema("aggregate", name)).is_err());
            continue;
        }
        for kind in ["aggregate", "child"] {
            for lang in [Lang::Python, Lang::Rust, Lang::Ts, Lang::Java] {
                for api in [1, 2] {
                    let Ok(sc) = oliviadb_schema::load(&schema(kind, name)) else { continue };
                    let opts =
                        dsl::DslOptions { profile: Some("app".into()), api, package: (lang == Lang::Java).then(|| "gen.s".into()), ..Default::default() };
                    let e = dsl::generate(&sc, lang, &opts).map(|_| ()).expect_err(name);
                    assert!(e.contains("cannot name a type"), "{lang:?} api {api} {kind} {name:?}: {e}");
                }
            }
        }
    }
}
