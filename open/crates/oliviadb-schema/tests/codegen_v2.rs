// SPDX-License-Identifier: Apache-2.0
//! The API 2 model of typed code (design `sdk-0.6` 4.1, 12): per-grant read shapes with
//! `Shown`, optional as a separate fact, writes from the write grant alone, and the command
//! line rules of `--api 2`. Expected values are worked out by hand from
//! `spec/schema/examples/bank.olv` and the profile grants in it, not from generated output.

use oliviadb_schema::codegen::dsl::{DslOptions, generate};
use oliviadb_schema::codegen::v2::{Shown, v2_model};
use oliviadb_schema::codegen::{Lang, ReadSource};

fn bank() -> oliviadb_schema::Schema {
    oliviadb_schema::load(include_str!("../../../../spec/schema/examples/bank.olv")).unwrap()
}

fn opts(profile: Option<&str>, admin: bool, api: u8) -> DslOptions {
    DslOptions { profile: profile.map(String::from), admin, api, ..Default::default() }
}

#[test]
fn api2_needs_a_profile_or_admin() {
    let e = v2_model(&bank(), &opts(None, false, 2)).unwrap_err();
    assert!(e.contains("--profile NAME or --admin"), "{e}");
    let e = v2_model(&bank(), &opts(Some("teller"), true, 2)).unwrap_err();
    assert!(e.contains("exclusive"), "{e}");
}

#[test]
fn api2_command_line_rules() {
    let e = generate(&bank(), Lang::Rust, &opts(None, false, 2)).unwrap_err();
    assert!(e.contains("--profile NAME or --admin"), "{e}");
    assert!(generate(&bank(), Lang::Rust, &opts(None, false, 3)).unwrap_err().contains("1 or 2"));
    // --admin belongs to API 2 only.
    assert!(generate(&bank(), Lang::Rust, &opts(None, true, 1)).unwrap_err().contains("--api 2"));
    // Every language has an API 2 writer, and each names its file by schema and profile.
    for (lang, file) in [
        (Lang::Rust, "src/lib.rs"),
        (Lang::Ts, "bank_teller_v2.ts"),
        (Lang::Python, "bank_teller_v2.py"),
        (Lang::Java, "com/oliviadb/gen/bank/teller/v2/BankTellerV2.java"),
    ] {
        let files = generate(&bank(), lang, &opts(Some("teller"), false, 2)).unwrap();
        assert!(files.iter().any(|f| f.0 == file), "{file} in {:?}", files.iter().map(|f| &f.0).collect::<Vec<_>>());
    }
}

#[test]
fn a_variant_is_a_sum_type_in_every_language() {
    // bank.olv: `variant on kind { retail { birth_date } corporate { reg_no } }`.
    let admin = |lang| generate(&bank(), lang, &opts(None, true, 2)).unwrap().into_iter().map(|f| f.1).collect::<Vec<_>>().join("\n");
    let rs = admin(Lang::Rust);
    assert!(rs.contains("pub enum CustomerKindCase {") && rs.contains("Retail {") && rs.contains("Corporate {"), "{rs}");
    let ts = admin(Lang::Ts);
    assert!(ts.contains("export type CustomerKindCase =") && ts.contains("readonly case: \"retail\"") && ts.contains("readonly case: \"corporate\""));
    let py = admin(Lang::Python);
    assert!(py.contains("class CustomerKindCaseRetail:") && py.contains("CustomerKindCase = CustomerKindCaseRetail | CustomerKindCaseCorporate"));
    let java = admin(Lang::Java);
    assert!(java.contains("public sealed interface CustomerKindCase permits CustomerKindCase.Retail, CustomerKindCase.Corporate"));
    // The fields of one case are no members of the plain read.
    let a = rs.find("pub struct Customer {").unwrap();
    assert!(!rs[a..a + rs[a..].find("\n}\n").unwrap()].contains("birth_date"));
}

fn lib(files: Vec<(String, String)>) -> String {
    files.into_iter().find(|f| f.0 == "src/lib.rs").unwrap().1
}

#[test]
fn rust_teller_types() {
    let src = lib(generate(&bank(), Lang::Rust, &opts(Some("teller"), false, 2)).unwrap());
    // Hidden fields are not members of the read (grant `fields(name, branch, kind)`).
    let a = src.find("pub struct Customer {").unwrap();
    let body = &src[a..a + src[a..].find("\n}\n").unwrap()];
    assert!(body.contains("pub name:") && body.contains("pub branch:") && body.contains("pub kind:"), "{body}");
    assert!(!body.contains("pub tax_id"), "{body}");
    // No insert grant on Txn: no draft.
    assert!(!src.contains("pub struct TxnDraft"));
    // A patch clears only optional fields.
    assert!(src.contains("is required and cannot be cleared"));
}

#[test]
fn rust_kyc_masks_never_as_the_plain_type() {
    let src = lib(generate(&bank(), Lang::Rust, &opts(Some("kyc_agent"), false, 2)).unwrap());
    let a = src.find("pub struct Customer {").unwrap();
    let body = &src[a..a + src[a..].find("\n}\n").unwrap()];
    assert!(body.contains("pub tax_id: Masked") || body.contains("pub tax_id: Option<Masked>"), "{body}");
    assert!(body.contains("pub name: Masked") || body.contains("pub name: Option<Masked>"), "{body}");
    assert!(!src.contains("pub struct NoteDraft"));
}

#[test]
fn admin_shows_every_field_plain() {
    let m = v2_model(&bank(), &opts(None, true, 2)).unwrap();
    assert!(m.profile.is_none());
    assert!(!m.nodes.is_empty());
    for n in &m.nodes {
        assert_eq!(n.reads.len(), 1);
        assert!(n.reads[0].fields.iter().all(|f| f.shown == Shown::Plain));
        assert!(n.draft.is_some() && n.patch.is_some());
    }
}

#[test]
fn teller_reads_per_grant() {
    let m = v2_model(&bank(), &opts(Some("teller"), false, 2)).unwrap();
    // `get Customer/{id}` shows name, branch and kind (grant `fields(name, branch, kind)`):
    // every other field of the type is Hidden in that read, never absent from the model.
    let c = m.nodes.iter().find(|n| n.tpath == "Customer").unwrap();
    assert_eq!(c.reads[0].name, "Customer");
    assert!(c.reads[0].sources.contains(&ReadSource::Get));
    let plain: Vec<&str> = c.reads[0].fields.iter().filter(|f| f.shown == Shown::Plain).map(|f| f.name.as_str()).collect();
    assert_eq!(plain, ["name", "branch", "kind"]);
    assert!(c.reads[0].fields.iter().filter(|f| f.shown != Shown::Plain).all(|f| f.shown == Shown::Hidden));
    // A type read by a listing of every field and nowhere else has one shape, named by the type.
    let a = m.nodes.iter().find(|n| n.tpath == "Customer/Account").unwrap();
    assert!(!a.reads.is_empty());
    // A profile with no insert grant has no draft.
    let t = m.nodes.iter().find(|n| n.tpath == "Customer/Account/Txn").unwrap();
    assert!(t.draft.is_none());
}

#[test]
fn kyc_agent_masks_and_hides() {
    // `pii masked` and `mask Customer.tax_id token`: name and tax_id are shown masked (display
    // only); `except Customer/Account/Txn.note` hides note in that read, it is not null.
    let m = v2_model(&bank(), &opts(Some("kyc_agent"), false, 2)).unwrap();
    let c = m.nodes.iter().find(|n| n.tpath == "Customer").unwrap();
    let shown = |n: &str| c.reads[0].fields.iter().find(|f| f.name == n).unwrap().shown;
    assert_eq!(shown("name"), Shown::Masked);
    assert_eq!(shown("tax_id"), Shown::Masked);
    assert_eq!(shown("branch"), Shown::Plain);
    let t = m.nodes.iter().find(|n| n.tpath == "Customer/Account/Txn").unwrap();
    let note = t.reads.iter().flat_map(|r| r.fields.iter()).find(|f| f.name == "note").unwrap();
    assert_eq!(note.shown, Shown::Hidden);
    // `propose insert Customer/{id}/Note` is a proposal, not an insert grant: no draft.
    let n = m.nodes.iter().find(|n| n.tpath == "Customer/Note");
    assert!(n.is_none_or(|n| n.draft.is_none()));
}

/// Typed find (#114): one find for each synchronous ordered index the profile grants a `lookup`
/// of (bank.olv: `lookup card_by_pan -> Customer` of the teller; the KYC profile has none;
/// `txn_by_merchant` is `async`, which a find never serves), named by type and fields, in the
/// style of each language; the whole schema has the index too.
#[test]
fn api2_typed_find_is_for_granted_synchronous_indexes() {
    let find = |profile: Option<&str>, lang: Lang| {
        let text: String = generate(&bank(), lang, &opts(profile, profile.is_none(), 2)).unwrap().into_iter().map(|(_, t)| t).collect();
        text
    };
    for (lang, name) in [
        (Lang::Rust, "pub fn find_card_by_pan(pan: &str) -> v2::Find<Customer>"),
        (Lang::Python, "def find_card_by_pan(pan: str) -> v2.Find[Customer]:"),
        (Lang::Ts, "export function findCardByPan(pan: string): Find<Customer>"),
        (Lang::Java, "public static Find<Customer> findCardByPan(String pan)"),
    ] {
        assert!(find(Some("teller"), lang).contains(name), "{lang:?} teller");
        assert!(find(None, lang).contains(name), "{lang:?} admin");
        for p in [find(Some("kyc_agent"), lang), find(Some("teller"), lang), find(None, lang)] {
            // It has a listing (spec sdk-dsl 3.2), which is not a find.
            assert!(!p.contains("findTxnByMerchant") && !p.contains("find_txn_by_merchant"), "{lang:?}: an async index has no find");
        }
        let kyc = find(Some("kyc_agent"), lang);
        assert!(!kyc.contains("ByPan") && !kyc.contains("by_pan"), "{lang:?}: no lookup grant, no find");
    }
}

// OliviaDB/oliviadb#575: `--package` names the crate (Rust), the package directory (Python, API 1)
// or module (API 2), the TypeScript module and the Java package, in both APIs.
#[test]
fn package_names_the_generated_unit_in_every_language() {
    let with = |lang, api: u8| {
        let o = DslOptions { profile: Some("teller".into()), api, package: Some("mine".into()), ..Default::default() };
        generate(&bank(), lang, &o).unwrap()
    };
    for api in [1u8, 2] {
        let rs = with(Lang::Rust, api);
        let toml = &rs.iter().find(|f| f.0 == "Cargo.toml").unwrap().1;
        assert!(toml.contains("name = \"mine\""), "api {api}: {toml}");
        let py = with(Lang::Python, api);
        let want = if api == 1 { "mine/__init__.py" } else { "mine.py" };
        assert!(py.iter().any(|f| f.0 == want), "api {api}: {:?}", py.iter().map(|f| &f.0).collect::<Vec<_>>());
        assert!(with(Lang::Ts, api).iter().any(|f| f.0 == "mine.ts"));
        assert!(with(Lang::Java, api).iter().all(|f| f.0.starts_with("mine/")), "api {api}");
    }
    // A name the language cannot use is refused, not written.
    let bad =
        |lang, p: &str| generate(&bank(), lang, &DslOptions { profile: Some("teller".into()), package: Some(p.into()), ..Default::default() }).unwrap_err();
    assert!(bad(Lang::Python, "my-pkg").contains("--package my-pkg"));
    assert!(bad(Lang::Rust, "9x").contains("--package"));
}

// OliviaDB/oliviadb#565: a generated key names its node type, so the SDK's handle can build the path of a node
// from the keys of its levels; `--spring` has no version 2 code and is refused, not ignored.
#[test]
fn python_keys_name_their_type_and_spring_is_refused_with_api2() {
    let files = generate(&bank(), Lang::Python, &opts(None, true, 2)).unwrap();
    let py = &files[0].1;
    assert!(
        py.contains("class CustomerKey(v2.CanInsert, v2.CanUpdate, v2.CanDelete, v2.CanPut):") && py.contains("TPATH: ClassVar[str] = \"Customer\""),
        "{py}"
    );
    assert!(py.contains("TPATH: ClassVar[str] = \"Customer/Account\""), "{py}");
    let ts = &generate(&bank(), Lang::Ts, &opts(None, true, 2)).unwrap()[0].1;
    assert!(
        ts.contains("at(k: CustomerKey): CustomerKeyAt") && ts.contains("{ tpath: \"Customer/Account\", wire: AccountKey.toWire(k), names: AccountKey.names }"),
        "{ts}"
    );
    let java = &generate(&bank(), Lang::Java, &opts(None, true, 2)).unwrap()[0].1;
    assert!(
        java.contains("record CustomerKey(String id) implements CanInsert, CanUpdate, CanDelete, CanPut") && java.contains("return \"Customer/Account\";"),
        "{java}"
    );
    assert!(java.contains("record CustomerDraft(") && java.contains(") implements Fields {"), "{java}");
    let rs = &generate(&bank(), Lang::Rust, &opts(None, true, 2)).unwrap().iter().find(|f| f.0 == "src/lib.rs").unwrap().1.clone();
    assert!(rs.contains("impl v2::db::NodeKey for CustomerKey") && rs.contains("impl v2::db::Fields for CustomerDraft"), "{rs}");
    assert!(rs.contains("impl v2::db::Fields for CustomerPatch"), "{rs}");
    // OliviaDB/oliviadb#565: a numeric field of a patch can be added to (`add` of the update), the others cannot.
    assert!(py.contains("add_balance: decimal.Decimal | None = None") && py.contains("def to_add(self)"), "{py}");
    assert!(!py.contains("add_currency"), "{py}");
    assert!(ts.contains("readonly addBalance?: Decimal;") && ts.contains("toAdd(d: AccountPatch)"), "{ts}");
    assert!(java.contains("Optional<BigDecimal> addBalance") && java.contains("public ObjectNode toAdd()"), "{java}");
    assert!(rs.contains("pub add_balance: Option<Decimal>,") && rs.contains("fn to_add(&self) -> Map<String, Value>"), "{rs}");
    // Typed conditions for `where` and `after`: the fields the read shows, each a value or a comparison.
    assert!(py.contains("class AccountCond:") && py.contains("balance: decimal.Decimal | v2.Cmp[decimal.Decimal] | None = None"), "{py}");
    assert!(ts.contains("export interface AccountCond") && ts.contains("readonly balance?: Decimal | Cmp<Decimal>;"), "{ts}");
    assert!(java.contains("record AccountCond(") && java.contains("Cmp<BigDecimal> balance") && java.contains("implements Cond"), "{java}");
    assert!(rs.contains("pub struct AccountCond") && rs.contains("pub balance: Option<v2::db::Cmp<Decimal>>,"), "{rs}");
    let mut o = opts(None, true, 2);
    o.spring = true;
    let e = generate(&bank(), Lang::Java, &o).unwrap_err();
    assert!(e.contains("--spring is for --api 1"), "{e}");
}

// OliviaDB/oliviadb#335: in API 2 the user's types are Read, Draft, Patch and Key (as Prisma's Model, CreateInput,
// UpdateInput and where-unique input): no type carries the address of a node (`path`), and none of the shapes of
// API 1's one-round-trip insert (`New`, `NewFields`, `newNode`) exists. One class per node type is the code-first
// model (#626), not generated code.
#[test]
fn api2_user_types_carry_no_path_new_or_newfields() {
    for lang in [Lang::Rust, Lang::Ts, Lang::Python, Lang::Java] {
        let files = generate(&bank(), lang, &opts(None, true, 2)).unwrap();
        let code: String = files.iter().filter(|f| !f.0.ends_with("Cargo.toml")).map(|f| f.1.clone()).collect::<Vec<_>>().join("\n");
        for banned in ["NewFields", "newNode", "NewBuilder"] {
            assert!(!code.contains(banned), "{lang:?}: {banned}");
        }
        let words: std::collections::BTreeSet<&str> = code.split(|c: char| !c.is_alphanumeric() && c != '_').collect();
        for w in &words {
            assert!(!(w.ends_with("New") && w.len() > 3), "{lang:?}: a type named {w}");
            assert!(!(w.starts_with("New") && w.len() > 3 && w.chars().nth(3).unwrap().is_uppercase()), "{lang:?}: a type named {w}");
        }
        // The Read, Draft, Patch and Key of the Customer type.
        for t in ["CustomerKey", "Customer", "CustomerDraft", "CustomerPatch"] {
            assert!(words.contains(t), "{lang:?}: {t}");
        }
        // No field or member named `path` in a model (the address of a node is the keys' business).
        let model_path = match lang {
            Lang::Rust => code.contains("pub path:"),
            Lang::Ts => code.contains("readonly path:") || code.contains("readonly path?:"),
            Lang::Python => code.lines().any(|l| l.starts_with("    path:")),
            Lang::Java => code.contains(", String path") || code.contains("(String path"),
            Lang::OpenApi => false,
        };
        assert!(!model_path, "{lang:?}: a model with a path");
    }
}

// OliviaDB/oliviadb#565: a Python key class names its key parts (`NAMES`), so an auto-key insert's typed read can
// take the key from the answer's path.
#[test]
fn python_keys_list_their_part_names() {
    let files = generate(&bank(), Lang::Python, &opts(None, true, 2)).unwrap();
    let code: String = files.iter().map(|f| f.1.clone()).collect::<Vec<_>>().join("\n");
    assert!(code.contains("NAMES: ClassVar[tuple[str, ...]] = ("), "{code}");
}

// OliviaDB/oliviadb#565: a TypeScript key object has `tpath` and `names` (for `Db2.insertAuto` and for reading the key
// of a `returning` insert from the answer's path), and its `at()` carries the names.
#[test]
fn typescript_keys_list_their_part_names() {
    let files = generate(&bank(), Lang::Ts, &opts(None, true, 2)).unwrap();
    let code: String = files.iter().map(|f| f.1.clone()).collect::<Vec<_>>().join("\n");
    assert!(code.contains("names: [\"id\"] as readonly string[],"), "{code}");
    assert!(code.contains("wire: CustomerKey.toWire(k), names: CustomerKey.names }"), "{code}");
}

// OliviaDB/oliviadb#565: a Java key record has `TYPE` (path and part names) for `insertAuto`.
#[test]
fn java_keys_have_a_type_for_auto_inserts() {
    let files = generate(&bank(), Lang::Java, &opts(None, true, 2)).unwrap();
    let code: String = files.iter().map(|f| f.1.clone()).collect::<Vec<_>>().join("\n");
    assert!(code.contains("public static final KeyType<AccountKey> TYPE = new KeyType<>(\"Customer/Account\", List.of("), "{code}");
    assert!(code.contains("import com.oliviadb.client.v2.KeyType;"), "{code}");
}

// OliviaDB/oliviadb#565: a Rust key has `TYPE` (path and part names) for `Db::insert_auto`.
#[test]
fn rust_keys_have_a_type_for_auto_inserts() {
    let files = generate(&bank(), Lang::Rust, &opts(None, true, 2)).unwrap();
    let code: String = files.iter().map(|f| f.1.clone()).collect::<Vec<_>>().join("\n");
    assert!(code.contains("pub const TYPE: v2::db::KeyType<AccountKey> = v2::db::KeyType::new(\"Customer/Account\", &["), "{code}");
}

/// `Ref::to` of the SDK takes a key only for the node type its `ref` field names.
#[test]
fn rust_keys_name_the_reference_they_build() {
    let code = lib(generate(&bank(), Lang::Rust, &opts(None, true, 2)).unwrap());
    assert!(code.contains("impl v2::db::RefTo<Customer> for CustomerKey {}"), "{code}");
    assert!(!code.contains("impl v2::db::RefTo<Customer> for AccountKey"));
}

/// OliviaDB/oliviadb#1140: generated TypeScript v2 and Java v2 code check the installed runtime
/// library at load time and fail with one clear message naming both versions and what to run,
/// instead of a raw ESM link error or `NoSuchMethodError` / `NoClassDefFoundError`.
#[test]
fn api2_ts_and_java_check_the_installed_runtime_with_a_clear_message() {
    let ts = &generate(&bank(), Lang::Ts, &opts(None, true, 2)).unwrap()[0].1;
    assert!(ts.contains("import * as _v2 from \"@olivia-db/client/v2\";"), "{ts}");
    assert!(!ts.contains("import { Change,"), "named value import would fail with raw SyntaxError before the check runs:\n{ts}");
    assert!(ts.contains(env!("CARGO_PKG_VERSION")), "{ts}");
    assert!(ts.contains("0.7.0 or older"), "{ts}");
    for forbidden in ["import.meta", "getBuiltinModule", "package.json", "readFileSync"] {
        assert!(!ts.contains(forbidden), "generated TypeScript must not use `{forbidden}` (breaks CommonJS / does file I/O):\n{ts}");
    }
    assert!(ts.contains("npm install @olivia-db/client@") && ts.contains("oliviadb codegen --lang ts --api 2"), "{ts}");

    let cond_sc =
        oliviadb_schema::load("schema s version 1\naggregate A {\n  key id: string(8)\n  1 balance: int32\n  condition funded: balance > 0\n}\n").unwrap();
    let ts_cond = &generate(&cond_sc, Lang::Ts, &opts(None, true, 2)).unwrap()[0].1;
    assert!(ts_cond.contains("\"declaredCondition\"") && ts_cond.contains("export const declaredCondition = _v2.declaredCondition;"), "{ts_cond}");
    assert!(!ts_cond.contains("export { declaredCondition } from"), "{ts_cond}");

    let java = &generate(&bank(), Lang::Java, &opts(None, true, 2)).unwrap()[0].1;
    assert!(java.contains("import com.oliviadb.client.dsl.ModelType;"), "{java}");
    assert!(java.contains(&format!("public static final java.lang.String GENERATOR = \"{}\";", env!("CARGO_PKG_VERSION"))), "{java}");
    assert!(java.contains("private static final int RUNTIME_ABI = requireRuntime();"), "{java}");
    assert!(!java.contains("public static final int RUNTIME_ABI"), "{java}");
    assert!(!java.contains("Class.forName"), "generated Java must not use reflection (`Class.forName` breaks GraalVM native image):\n{java}");
    assert!(java.contains("com.oliviadb.client.v2.CanInsert.class") && java.contains("catch (java.lang.NoClassDefFoundError"), "{java}");
    assert!(java.contains("ModelType.requireRuntime(GENERATOR, 2)"), "{java}");
    assert!(java.contains("/META-INF/maven/com.olivia-db/oliviadb-client/pom.properties"), "{java}");
    assert!(java.contains("com.olivia-db:oliviadb-client") && java.contains("oliviadb codegen --lang java --api 2"), "{java}");
    // Initializing a nested record directly (e.g. `CustomerKey`) must trigger the enclosing class's check.
    assert!(java.contains("private static final int RUNTIME_ABI = BankAdminV2.RUNTIME_ABI;"), "{java}");
}
