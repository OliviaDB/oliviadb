// SPDX-License-Identifier: Apache-2.0
//! Typed code of `--api 2` for profiles (OliviaDB/oliviadb#562, #563, #564). The expected
//! members are worked out from the schemas below by hand (spec/schema.md, spec/sdk-dsl.md), not
//! from generated output.

use oliviadb_schema::codegen::Lang;
use oliviadb_schema::codegen::dsl::{DslOptions, generate};

fn emit(src: &str, profile: &str, lang: Lang) -> String {
    let sc = oliviadb_schema::load(src).unwrap();
    let o = DslOptions { profile: Some(profile.into()), api: 2, ..Default::default() };
    generate(&sc, lang, &o).unwrap().into_iter().map(|f| f.1).collect::<Vec<_>>().join("\n")
}

const CRM: &str = r#"
schema crm version 1
aggregate Customer {
  key id: string(12)
  1 email: string(60)
  2 name: string(40)
  child Account [number: string(12)] unique { 1 label: string(20) }
}
index customer_by_email on Customer(email)
index account_by_label on Customer/Account(label)
profile app for service "app" {
  get Customer/{id}
  list Customer limit 100
  insert Customer
  lookup customer_by_email -> Customer
}
"#;

// #562: `get X/{id}/**` reads the root and shows its fields as `get X/{id}` does, so the finds are
// the same (a child type's index too).
#[test]
fn a_subtree_grant_has_the_same_typed_finds_as_a_plain_get() {
    let star = CRM
        .replace("get Customer/{id}\n", "get Customer/{id}/**\n")
        .replace("lookup customer_by_email -> Customer", "lookup customer_by_email -> Customer\n  lookup account_by_label -> Customer");
    for (lang, a, b) in [
        (Lang::Rust, "find_customer_by_email", "find_account_by_label"),
        (Lang::Python, "find_customer_by_email", "find_account_by_label"),
        (Lang::Ts, "findCustomerByEmail", "findAccountByLabel"),
        (Lang::Java, "findCustomerByEmail", "findAccountByLabel"),
    ] {
        let plain = emit(CRM, "app", lang);
        assert!(plain.contains(a), "{lang:?} plain get");
        let t = emit(&star, "app", lang);
        assert!(t.contains(a) && t.contains(b), "{lang:?} get /**");
    }
}

const OPT: &str = r#"
schema crm version 1
aggregate Customer {
  key id: string(12)
  1 email: string(60)
  2 nick: string(20) optional
}
profile app for service "app" {
  get Customer/{id}
  insert Customer
}
"#;

// #563: an optional field is optional in the draft, as it is in the read type and in the
// `--admin` draft, and is left out of the body when absent.
#[test]
fn a_draft_keeps_an_optional_field_optional() {
    let rs = emit(OPT, "app", Lang::Rust);
    let a = rs.find("pub struct CustomerDraft").unwrap();
    let draft = &rs[a..a + rs[a..].find("\n}").unwrap()];
    assert!(draft.contains("pub nick: Option<String>") && draft.contains("pub email: String"), "{draft}");
    let py = emit(OPT, "app", Lang::Python);
    let a = py.find("class CustomerDraft").unwrap();
    assert!(py[a..(a + 600).min(py.len())].contains("nick: str | None = None"), "{}", &py[a..(a + 600).min(py.len())]);
    let ts = emit(OPT, "app", Lang::Ts);
    let a = ts.find("interface CustomerDraft").unwrap();
    assert!(ts[a..(a + 300).min(ts.len())].contains("readonly nick?: string"), "{}", &ts[a..(a + 300).min(ts.len())]);
    let java = emit(OPT, "app", Lang::Java);
    assert!(java.contains("Optional<String> nick") && java.contains("record CustomerDraft"), "{java}");
}

// #567: a typed constructor per reference field takes the key parts the field stores: for
// `ref ../Account` the account's own key (the server's reference text is "A1", not "C1/A1"), for an
// absolute `ref Customer/Account` the keys of both levels (docs/schema-language.md, "References").
const REFS: &str = r#"
schema crm version 1
aggregate Merchant { key id: string(12)
  1 name: string(20) }
aggregate Customer {
  key id: string(12)
  child Account [number: string(12)] unique { 1 currency: string(3) }
  child Card [pan: string(19)] unique {
    1 account: ref ../Account
    2 merchant: ref Merchant optional
  }
}
aggregate Note { key id: string(12)
  1 acct: ref Customer/Account }
profile app for service "app" {
  get Customer/{id}/**
  insert Customer
  insert Customer/{id}/Card
  get Merchant/{id}
  get Note/{id}
  insert Note
}
"#;

fn v1(lang: Lang) -> String {
    let sc = oliviadb_schema::load(REFS).unwrap();
    let o = DslOptions { profile: Some("app".into()), ..Default::default() };
    generate(&sc, lang, &o).unwrap().into_iter().map(|f| f.1).collect::<Vec<_>>().join("\n")
}

#[test]
fn a_reference_field_has_a_typed_constructor_of_the_levels_it_stores() {
    let py = v1(Lang::Python);
    assert!(py.contains("def account_ref(number: str) -> Ref[Account]:"), "{py}");
    assert!(py.contains("return Ref(\"/\".join([\",\".join([_d.enc(_d.key_text(number))])]))"));
    assert!(py.contains("def acct_ref(id: str, number: str) -> Ref[Account]:"), "{py}");
    assert!(py.contains("def merchant_ref(id: str) -> Ref[Merchant]:"));
    let ts = v1(Lang::Ts);
    assert!(
        ts.contains("accountRef(number: string): Ref<Account> {") && ts.contains("new Ref<Account>([[enc(keyText(number))].join(\",\")].join(\"/\"))"),
        "{ts}"
    );
    assert!(ts.contains("acctRef(id: string, number: string): Ref<Account>"), "{ts}");
    assert!(ts.contains("merchantRef(id: string): Ref<Merchant, MerchantKey> {") && ts.contains("Ref.to(Merchant.key(id))"), "{ts}");
    let rs = v1(Lang::Rust);
    assert!(rs.contains("pub fn account_ref(number: impl AsRef<str>) -> Ref<Account> { Ref::new([[enc(number.as_ref())].join(\",\")].join(\"/\")) }"), "{rs}");
    assert!(rs.contains("pub fn acct_ref(id: impl AsRef<str>, number: impl AsRef<str>) -> Ref<Account>"), "{rs}");
    let java = v1(Lang::Java);
    assert!(java.contains("public static Ref<Account> accountRef(String number) {") && java.contains("return new Ref<>(Path.levelOf(number));"), "{java}");
    assert!(java.contains("accountRef(String number)") && java.contains("String.join(\"/\", Path.levelOf(id), Path.levelOf(number))"), "{java}");
}

// #623 and #544: the generated Java `Db` class takes any JsonTransport (the in-process EmbeddedClient is one),
// as the base `Db` does; a node type whose generated class would be a class of the runtime (`Node` ->
// `NodePath`) is refused, not generated into code that does not compile. The constructor is the base class's
// (`Db(JsonTransport)`, oliviadb-java `dsl/Db.java`).
#[test]
fn the_generated_java_db_takes_a_json_transport_and_a_clashing_type_is_refused() {
    let sc = oliviadb_schema::load("schema shop version 1\naggregate Customer {\n  key id: string(8)\n  1 name: string(20)\n}\n").unwrap();
    let java: String = generate(&sc, Lang::Java, &DslOptions::default()).unwrap().into_iter().map(|f| f.1).collect::<Vec<_>>().join("\n");
    assert!(java.contains("public ShopDb(JsonTransport client) {"), "{java}");
    assert!(java.contains("import com.oliviadb.client.JsonTransport;"), "{java}");
    let sc = oliviadb_schema::load("schema shop version 1\naggregate Node {\n  key id: string(8)\n  1 name: string(20)\n}\n").unwrap();
    let e = generate(&sc, Lang::Java, &DslOptions::default()).unwrap_err();
    assert!(e.contains("Node") && e.contains("NodePath") && e.contains("com.oliviadb.client.dsl.NodePath"), "{e}");
}
