// SPDX-License-Identifier: Apache-2.0
//! The shape of the Java source `oliviadb codegen --lang java` writes, which teams commit and
//! review (OliviaDB/oliviadb#28-#38): lines short enough to read in a diff, only the imports a file
//! uses, a decoder that reads through accessors (never a cast), the runtime check, no transport
//! detail in a model, a `New` type only where the profile inserts. Whether the code compiles and
//! behaves is tested against a live server in `oliviadb-server/tests/codegen_java.rs`.

use oliviadb_schema::codegen::{Lang, dsl};
use std::collections::BTreeMap;

fn bank() -> String {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../spec/schema/examples/bank.olv");
    std::fs::read_to_string(p).unwrap()
}

fn generate(profile: Option<&str>) -> BTreeMap<String, String> {
    let sc = oliviadb_schema::load(&bank()).unwrap();
    let opts = dsl::DslOptions { profile: profile.map(String::from), package: Some("gen.bank".into()), ..Default::default() };
    dsl::generate(&sc, Lang::Java, &opts).unwrap().into_iter().collect()
}

fn file<'a>(m: &'a BTreeMap<String, String>, name: &str) -> &'a str {
    m.iter().find(|(k, _)| k.ends_with(&format!("/{name}.java"))).unwrap_or_else(|| panic!("no {name}.java in {:?}", m.keys().collect::<Vec<_>>())).1
}

#[test]
fn lines_are_short_enough_to_review() {
    for profile in [None, Some("teller"), Some("kyc_agent")] {
        for (name, text) in generate(profile) {
            for (i, l) in text.lines().enumerate() {
                assert!(l.len() <= 200, "{name}:{} is {} characters: {}", i + 1, l.len(), &l[..80]);
            }
        }
    }
}

#[test]
fn a_file_imports_what_it_uses_and_nothing_else() {
    for (name, text) in generate(None) {
        assert!(!text.contains(".dsl.*;"), "{name} imports a wildcard");
        for l in text.lines().filter(|l| l.starts_with("import ")) {
            let simple = l.trim_end_matches(';').rsplit('.').next().unwrap();
            let body: String = text.lines().filter(|l| !l.starts_with("import ")).collect::<Vec<_>>().join("\n");
            assert!(body.contains(simple), "{name} imports {simple} and does not use it");
        }
    }
    // The model of a type with children uses the client's classes and not the clients themselves.
    let m = generate(None);
    let c = file(&m, "Customer");
    assert!(!c.contains("import com.oliviadb.client.NativeClient;"));
    assert!(!c.contains("import com.oliviadb.client.OliviaDbClient;"));
}

#[test]
fn decoders_read_through_accessors_and_check_the_runtime() {
    let m = generate(None);
    let a = file(&m, "Account");
    assert!(!a.contains("(Long) m.get") && !a.contains("m.get("), "a cast in the decoder of Account");
    assert!(a.contains("r.str(\"number\")"), "{a}");
    assert!(a.contains("ModelType.requireRuntime("), "no runtime check");
    assert!(!a.contains("boolean isTree)") && !a.contains("boolean isTree,"), "isTree is a component again");
    let c = file(&m, "Customer");
    assert!(c.contains("public boolean isTree()"), "no isTree() method on a model with children");
    assert!(c.contains("r.list(\"accounts\")"));
    assert!(file(&m, "BankDb").contains("RUNTIME_ABI"));
}

#[test]
fn a_profile_without_inserts_has_no_new_types_and_says_what_it_grants() {
    let m = generate(Some("kyc_agent"));
    for (k, t) in &m {
        if k.ends_with("/Customer.java") {
            assert!(!t.contains("record New("), "Customer.New in a profile that cannot insert");
        }
    }
    assert!(!m.keys().any(|k| k.ends_with("/CustomerKindNew.java")), "a second hierarchy for a profile that cannot insert");
    let p = file(&m, "CustomerPath");
    assert!(p.contains("Profile {@code kyc_agent} grants on this path:"), "{p}");
}

#[test]
fn the_grants_limit_is_the_listings_default() {
    let m = generate(Some("teller"));
    let t = file(&m, "TxnColl");
    assert!(t.contains("public Integer grantLimit()") && t.contains("return 100;"), "{t}");
    assert!(t.contains("list (limit 100)"), "{t}");
}

// OliviaDB/oliviadb#28: a type is described with typed descriptors and a builder, not a
// ten-argument constructor and type strings; an enum's stored codes are written in the enum.
#[test]
fn a_type_is_a_builder_with_typed_descriptors() {
    let m = generate(None);
    for (name, text) in &m {
        assert!(!text.contains("new ModelType<>("), "{name} calls the constructor of ModelType");
        assert!(!text.contains("new ModelType.Numbered("), "{name} lists the fields a second time");
        assert!(!text.contains("Map.entry(\"") || !text.contains("F.of("), "{name} still has the F tables");
    }
    let a = file(&m, "Account");
    assert!(a.contains("ModelType.<Account>of("), "{a}");
    assert!(a.contains("FieldType.decimal("), "{a}");
    assert!(a.contains(".build(r -> new Account("), "{a}");
    let status = m.iter().find(|(k, t)| k.ends_with("Status.java") && t.contains("enum")).expect("an enum with codes");
    assert!(status.1.contains("implements Coded") && status.1.contains("public String code()"), "{}", status.1);
}

// OliviaDB/oliviadb#32: a model keeps the path the answer named, and gives the typed path.
#[test]
fn a_model_carries_its_path() {
    let m = generate(None);
    let e = file(&m, "Account");
    assert!(e.contains("Path path)"), "{e}");
    assert!(e.contains("r.path()"), "{e}");
    assert!(e.contains("public AccountPath node()"), "{e}");
}

// OliviaDB/oliviadb#36: a watch is a batch over HTTP and a stream over the native protocol; each
// is a method of one class only.
#[test]
fn watch_is_a_method_of_the_transport_that_has_it() {
    let m = generate(Some("teller"));
    let db = file(&m, "BankDb");
    assert!(!db.contains("watch("), "the plain Db has no watch");
    let has_watch = m.keys().any(|k| k.ends_with("BankHttpDb.java"));
    if has_watch {
        assert!(file(&m, "BankHttpDb").contains("extends HttpDb"));
        assert!(file(&m, "BankNativeDb").contains("extends NativeDb"));
    }
    assert!(db.contains("NativeTransport client"), "the native constructor takes the transport: {db}");
}
