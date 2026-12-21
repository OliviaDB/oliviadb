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
            assert!(!p.contains("ByMerchant") && !p.contains("by_merchant"), "{lang:?}: an async index has no find");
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
