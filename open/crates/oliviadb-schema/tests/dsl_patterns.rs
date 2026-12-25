// SPDX-License-Identifier: Apache-2.0
//! Wildcards in the typed clients (OliviaDB/oliviadb#311, #345): every generated client has a
//! pattern type for each node type, a path with `*` for the key of any level, reached from the
//! root (`Customer.any()`), from a listing (`customer.accounts().any()`) and from another
//! pattern (`Customer.any().accounts().any().postings()`). Only a watch takes one: the pattern
//! types carry none of the get, update and delete members, so those calls do not type-check, and
//! the key `"*"` of a typed path is never turned into a wildcard.

use oliviadb_schema::codegen::{Lang, dsl};

fn bank() -> String {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../spec/schema/examples/bank.olv");
    std::fs::read_to_string(p).unwrap()
}

fn generate(lang: Lang) -> String {
    let sc = oliviadb_schema::load(&bank()).unwrap();
    let opts = dsl::DslOptions { package: (lang == Lang::Java).then(|| "gen.bank".into()), ..Default::default() };
    dsl::generate(&sc, lang, &opts).unwrap().into_iter().map(|(name, text)| format!("//// {name}\n{text}")).collect::<Vec<_>>().join("\n")
}

#[test]
fn rust_has_patterns_below_the_root_that_only_a_watch_takes() {
    let g = generate(Lang::Rust);
    assert!(g.contains("pub fn any() -> CustomerPattern"), "the root's any() is a pattern, not a CustomerPath");
    assert!(g.contains("pub struct AccountPattern(Path);") && g.contains("pub struct AccountPatternColl(Path);"));
    assert!(g.contains("impl AccountPatternColl {") && g.contains("pub fn any(&self) -> AccountPattern"));
    assert!(g.contains("impl AccountColl {"), "a listing under a concrete parent also names a wildcard");
    assert!(g.contains("impl CanWatch for CustomerPattern"), "the watched type's pattern is watchable");
    assert!(!g.contains("impl CanDelete for CustomerPattern") && !g.contains("impl CanUpdate for CustomerPattern"));
}

#[test]
fn java_has_patterns_below_the_root_that_only_a_watch_takes() {
    let g = generate(Lang::Java);
    assert!(g.contains("public static CustomerPattern any()"));
    assert!(g.contains("public record AccountPattern(Path path)") && g.contains("public record AccountPatternColl(Path path)"));
    assert!(g.contains("public AccountPattern any()"));
    assert!(g.contains("public record CustomerPattern(Path path) implements CanWatch<CustomerChange>"));
    assert!(!g.contains("AccountPattern(Path path) implements NodePath"));
}

#[test]
fn typescript_has_patterns_below_the_root_that_only_a_watch_takes() {
    let g = generate(Lang::Ts);
    assert!(g.contains("any(): CustomerPattern {"));
    assert!(g.contains("export class AccountPattern {") && g.contains("export class AccountPatternColl {"));
    assert!(g.contains("any(): AccountPattern {"));
    assert!(!g.contains("class AccountPattern extends"), "a pattern is no NodePath, so no operation brand");
}

#[test]
fn python_has_patterns_below_the_root_that_only_a_watch_takes() {
    let g = generate(Lang::Python);
    assert!(g.contains("def any() -> CustomerPattern:"));
    assert!(g.contains("class AccountPattern(_d.Pattern") && g.contains("class AccountPatternColl(_d.Pattern"));
    assert!(g.contains("def any(self) -> AccountPattern:"));
    assert!(!g.contains("AccountPattern(_d.Deletable") && !g.contains("AccountPattern(_d.Updatable"));
}

/// OliviaDB/oliviadb#275: a field named like a Rust keyword (`ref`) gets the method `ref_`, and
/// its comparison `ref_cmp`, not `ref__cmp` (rustc's `non_snake_case` warning on generated code).
#[test]
fn rust_comparison_of_a_keyword_field_has_no_double_underscore() {
    let src = "schema keyed version 1\naggregate Doc {\n  key id: string(12)\n  1 ref: string(20)\n  2 title: string(20)\n}\n";
    let sc = oliviadb_schema::load(src).unwrap();
    let g = oliviadb_schema::codegen::dsl::generate(&sc, Lang::Rust, &oliviadb_schema::codegen::dsl::DslOptions::default())
        .unwrap()
        .into_iter()
        .map(|(_, t)| t)
        .collect::<String>();
    assert!(g.contains("pub fn ref_(self, v: String)"), "{g}");
    assert!(g.contains("pub fn ref_cmp(self, c: Cmp"), "the comparison of `ref`");
    assert!(!g.contains("__cmp"), "no double underscore");
}

/// A generated Rust type with no parent and no twins has a typed key that `Ref::key()` gives and
/// `get` takes; a reference has no `Default`, so no model derives one (OliviaDB/oliviadb#344).
#[test]
fn rust_has_typed_keys_and_no_default_reference() {
    let g = generate(Lang::Rust);
    assert!(g.contains("pub struct MerchantKey {") && g.contains("impl Keyed for Merchant {") && g.contains("impl CanGet for MerchantKey"));
    assert!(!g.contains("pub struct AccountKey"), "a child type has no standalone key");
    assert!(!g.contains("impl Default for Ref"));
}

/// TypeScript and Python generate the typed key of a type with no parent and no twins (`MerchantKey`)
/// and a reference to it whose `key()` gives it; a child type has neither (OliviaDB/oliviadb#344).
#[test]
fn typescript_and_python_have_typed_keys_of_references() {
    let ts = generate(Lang::Ts);
    assert!(ts.contains("export type MerchantKey = MerchantPath;") && ts.contains("Ref<Merchant, MerchantKey>"));
    assert!(ts.contains("V.ref<Merchant, MerchantKey>((r): MerchantPath => Merchant.of(r))"));
    assert!(!ts.contains("AccountKey"), "a child type has no standalone key");
    let py = generate(Lang::Python);
    assert!(py.contains("MerchantKey: TypeAlias = MerchantPath") && py.contains("Key: ClassVar[type[MerchantPath]]"));
    assert!(py.contains("_d.c_ref_keyed(lambda r: Merchant.of(r))"));
    assert!(!py.contains("AccountKey"));
}
