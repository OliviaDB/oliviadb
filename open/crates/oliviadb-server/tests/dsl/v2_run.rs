// SPDX-License-Identifier: Apache-2.0
// Expected values are worked out from the bank schema and the grants of its profiles by hand.
use serde_json::json;

fn main() {
    // The admin code reads every field plain; a variant's case field is optional.
    let node = json!({"type": "Customer", "key": {"id": "C1"},
        "fields": {"name": "Ada", "tax_id": "123-45-6789", "branch": "B1", "kind": "retail", "birth_date": "1990-02-03"}});
    let c = bank_admin::Customer::from_wire(&node).unwrap();
    assert_eq!(c.key.id, "C1");
    assert_eq!(c.tax_id, "123-45-6789");
    match &c.kind {
        bank_admin::CustomerKindCase::Retail { birth_date } => assert_eq!(birth_date.to_string(), "1990-02-03"),
        other => panic!("a retail customer decodes to the retail case, got {other:?}"),
    }
    // The other case's field is a field of the other case: a corporate customer needs its reg_no.
    let e = bank_admin::Customer::from_wire(&json!({"key": {"id": "C2"}, "fields": {"name": "X", "tax_id": "t", "branch": "B1", "kind": "corporate", "birth_date": "1990-02-03"}})).unwrap_err();
    assert!(e.to_string().contains("reg_no") && e.to_string().contains("missing"), "{e}");
    // The KYC code shows tax_id and name as display text only.
    let masked = json!({"type": "Customer", "key": {"id": "C1"}, "fields": {"name": "A**", "tax_id": "tok_91", "branch": "B1", "kind": "retail", "birth_date": "1990-02-03"}});
    let k = bank_kyc::Customer::from_wire(&masked).unwrap();
    assert_eq!(k.tax_id.display(), "tok_91");
    // The teller code has no tax_id member at all (not in `fields(name, branch, kind)`), and a
    // text where a field must be present is an error that names the field.
    let t = bank_teller::Customer::from_wire(&node).unwrap();
    assert_eq!(t.branch, "B1");
    assert!(matches!(t.kind, bank_teller::CustomerKindCase::Retail {}));
    let e = bank_teller::Customer::from_wire(&json!({"key": {"id": "C1"}, "fields": {"name": "x"}})).unwrap_err();
    assert!(e.to_string().contains("branch") && e.to_string().contains("missing"), "{e}");
    // A patch sets what the grant allows (`update Customer/{id}/Account/{n} fields(status)`).
    let mut p = bank_teller::AccountPatch::default();
    p.status = bank_teller::Change::Set(bank_teller::AccountStatus::Closed);
    assert_eq!(serde_json::Value::Object(p.to_fields().unwrap()), json!({"status": "closed"}));
    // A required field cannot be cleared, before any send.
    p.status = bank_teller::Change::Clear;
    assert!(p.to_fields().unwrap_err().to_string().contains("cannot be cleared"));
    // The insert grant of the teller is a note, with its text.
    let d = bank_teller::NoteDraft { text: "hello".into() };
    assert_eq!(serde_json::Value::Object(d.to_fields()), json!({"text": "hello"}));
    // A typed find (#114): `lookup card_by_pan -> Customer` is the teller's, the KYC profile has no
    // lookup (no `find_card_by_pan` in its code, it would not build), the admin code has every index
    // that is synchronous (`txn_by_merchant` is async: no find).
    let f = bank_teller::find_card_by_pan("4111");
    assert_eq!((f.type_path(), f.by(), f.key()), ("Customer/Card", &["pan"][..], &["4111".to_string()][..]));
    let a = f
        .answer(&json!({"index": "card_by_pan", "next": null, "results": [
            {"path": "Customer/C1/Card/1", "record": "Customer/C1", "root": node},
            {"path": "Customer/C2/Card/1", "record": "Customer/C2"}]}))
        .unwrap();
    assert_eq!(a.hits[0].root.as_ref().unwrap().branch, "B1");
    assert!(a.hits[1].root.is_none() && a.next.is_none());
    assert_eq!(bank_admin::find_card_by_pan("5").type_path(), "Customer/Card");
    println!("ok");
}
