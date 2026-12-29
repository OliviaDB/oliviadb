// SPDX-License-Identifier: Apache-2.0
//! The C ABI of the embedded aggregates, called as a C caller does (pointers and lengths). Expected
//! answers follow from the schema below and the documented routes (docs/network-api.md): a created
//! node is 201 and reads back, a node that is not there is 404, a field outside the grant is 403.

use oliviadb_embedded_ffi::*;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema ledger version 1
aggregate Account {
  key id: string(4)
  1 balance: decimal(9,2)
  2 owner: string(20)
}
profile teller for service "svc" {
  txn scope cross
  get Account/{id}
  insert Account
  update Account/{id} fields(balance)
  list Account limit 50
}
"#;

fn take(p: *mut u8, n: usize) -> String {
    let s = unsafe { std::slice::from_raw_parts(p, n) };
    let t = String::from_utf8(s.to_vec()).unwrap();
    unsafe { oliviadb_embedded_free(p, n) };
    t
}

fn open() -> *mut oliviadb_embedded::Embedded {
    let (mut e, mut n) = (std::ptr::null_mut(), 0usize);
    let h = unsafe { oliviadb_embedded_open(SCHEMA.as_ptr(), SCHEMA.len(), &mut e, &mut n) };
    assert!(!h.is_null());
    h
}

fn request(h: *mut oliviadb_embedded::Embedded, tenant: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let (mut st, mut out, mut n) = (0u16, std::ptr::null_mut(), 0usize);
    let rc = unsafe {
        oliviadb_embedded_request(
            h,
            tenant.as_ptr(),
            tenant.len(),
            b"svc".as_ptr(),
            3,
            method.as_ptr(),
            method.len(),
            path.as_ptr(),
            path.len(),
            if b.is_empty() { std::ptr::null() } else { b.as_ptr() },
            b.len(),
            &mut st,
            &mut out,
            &mut n,
        )
    };
    let t = take(out, n);
    assert_eq!(rc, 0, "{t}");
    (st, serde_json::from_str(&t).unwrap())
}

#[test]
fn the_version_is_one() {
    assert_eq!(oliviadb_embedded_abi_version(), 2);
}

#[test]
fn a_refused_schema_is_an_error_text_not_a_handle() {
    let bad = "schema";
    let (mut e, mut n) = (std::ptr::null_mut(), 0usize);
    let h = unsafe { oliviadb_embedded_open(bad.as_ptr(), bad.len(), &mut e, &mut n) };
    assert!(h.is_null());
    assert!(!take(e, n).is_empty());
}

#[test]
fn requests_return_the_status_and_the_document_and_tenants_are_apart() {
    let h = open();
    let (mut t1, mut n1) = (std::ptr::null_mut(), 0usize);
    assert_eq!(unsafe { oliviadb_embedded_fresh_tenant(h, &mut t1, &mut n1) }, 0);
    let t1 = take(t1, n1);
    let (mut t2, mut n2) = (std::ptr::null_mut(), 0usize);
    unsafe { oliviadb_embedded_fresh_tenant(h, &mut t2, &mut n2) };
    let t2 = take(t2, n2);
    assert_ne!(t1, t2);

    let (st, _) = request(h, &t1, "POST", "/v1/aggregates/Account/A1", Some(json!({"fields": {"balance": "10.50", "owner": "Ada"}})));
    assert_eq!(st, 201);
    let (st, node) = request(h, &t1, "GET", "/v1/aggregates/Account/A1", None);
    assert_eq!((st, node["fields"]["balance"].as_str()), (200, Some("10.50")), "{node}");
    // The other tenant does not see it; a refusal has its status and a problem document.
    let (st, p) = request(h, &t2, "GET", "/v1/aggregates/Account/A1", None);
    assert_eq!(st, 404, "{p}");
    assert_eq!(p["status"], 404);
    let (st, p) = request(h, &t1, "PATCH", "/v1/aggregates/Account/A1", Some(json!({"fields": {"owner": "Bob"}})));
    assert_eq!(st, 403, "{p}");
    unsafe { oliviadb_embedded_close(h) };
}

#[test]
fn a_body_that_is_not_json_fails_the_call_not_the_process() {
    let h = open();
    let (mut st, mut out, mut n) = (0u16, std::ptr::null_mut(), 0usize);
    let (m, p, b) = ("POST", "/v1/txn", "{not json");
    let rc = unsafe {
        oliviadb_embedded_request(
            h,
            b"t".as_ptr(),
            1,
            b"svc".as_ptr(),
            3,
            m.as_ptr(),
            m.len(),
            p.as_ptr(),
            p.len(),
            b.as_ptr(),
            b.len(),
            &mut st,
            &mut out,
            &mut n,
        )
    };
    assert_eq!(rc, -1);
    assert!(take(out, n).contains("not JSON"));
    unsafe { oliviadb_embedded_close(h) };
}

#[test]
fn registry_refuses_stale_and_forged_handles() {
    use oliviadb_embedded_ffi::registry;
    let (mut e, mut n) = (std::ptr::null_mut(), 0usize);
    let p = unsafe { oliviadb_embedded_open(SCHEMA.as_ptr(), SCHEMA.len(), &mut e, &mut n) };
    let h = registry::add(p);
    assert!(h > 0);
    assert!(registry::with(h, |_| 7) == Some(7));
    assert!(registry::with(h + 1000, |_| 7).is_none(), "a number never given out");
    assert!(registry::close(h));
    assert!(registry::with(h, |_| 7).is_none(), "a closed handle");
    assert!(!registry::close(h), "closing twice does nothing");
    assert_eq!(registry::add(std::ptr::null_mut()), 0);
}

/// OliviaDB/oliviadb#623: bytes that are not UTF-8 in the body, the tenant or the path are refused by name
/// (return -1 and a message), not turned into an empty text that answers "unexpected end". The bytes are
/// `ff fe`, which are not UTF-8 (RFC 3629, section 3: 0xFF and 0xFE never occur).
#[test]
fn text_that_is_not_utf8_is_refused_by_name() {
    let h = open();
    for (field, bad_tenant, bad_body, bad_path) in
        [("the request body", false, true, false), ("the tenant", true, false, false), ("the path", false, false, true)]
    {
        let bad = [0xffu8, 0xfe];
        let (tenant, body, path): (&[u8], &[u8], &[u8]) =
            (if bad_tenant { &bad } else { b"t1" }, if bad_body { &bad } else { b"{}" }, if bad_path { &bad } else { b"/v1/aggregates/Account" });
        let (mut st, mut out, mut n) = (0u16, std::ptr::null_mut(), 0usize);
        let rc = unsafe {
            oliviadb_embedded_request(
                h,
                tenant.as_ptr(),
                tenant.len(),
                b"svc".as_ptr(),
                3,
                b"POST".as_ptr(),
                4,
                path.as_ptr(),
                path.len(),
                body.as_ptr(),
                body.len(),
                &mut st,
                &mut out,
                &mut n,
            )
        };
        assert_eq!(rc, -1);
        assert_eq!(take(out, n), format!("{field} is not UTF-8"));
    }
    unsafe { oliviadb_embedded_close(h) };
}

#[test]
fn a_database_on_disk_is_refused_closed_and_reopened_through_the_abi() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("db").to_str().unwrap().to_string();
    let open_at = |mode: u32, durability: u32| -> Result<*mut oliviadb_embedded::Embedded, String> {
        let (mut err, mut n) = (std::ptr::null_mut(), 0usize);
        let h = unsafe { oliviadb_embedded_open_at(dir.as_ptr(), dir.len(), SCHEMA.as_ptr(), SCHEMA.len(), mode, durability, &mut err, &mut n) };
        if h.is_null() { Err(take(err, n)) } else { Ok(h) }
    };
    assert!(open_at(1, 0).unwrap_err().contains("there is no database"));
    assert!(open_at(9, 0).unwrap_err().contains("mode 9"));
    assert!(open_at(0, 9).unwrap_err().contains("durability 9"));
    let h = open_at(0, 0).unwrap();
    let body = json!({"fields": {"balance": "1.00", "owner": "Ada"}});
    assert_eq!(request(h, "t", "POST", "/v1/aggregates/Account/A1", Some(body)).0, 201);
    assert!(open_at(1, 0).unwrap_err().contains("in use"));
    let (mut err, mut n) = (std::ptr::null_mut(), 0usize);
    assert_eq!(unsafe { oliviadb_embedded_shutdown(h, &mut err, &mut n) }, 0);
    // The handle is still there and refuses.
    let (mut st, mut out, mut len) = (0u16, std::ptr::null_mut(), 0usize);
    let (m, p) = (b"GET", b"/v1/aggregates/Account/A1");
    let rc = unsafe {
        oliviadb_embedded_request(
            h,
            b"t".as_ptr(),
            1,
            b"svc".as_ptr(),
            3,
            m.as_ptr(),
            m.len(),
            p.as_ptr(),
            p.len(),
            std::ptr::null(),
            0,
            &mut st,
            &mut out,
            &mut len,
        )
    };
    assert_eq!((rc, take(out, len)), (-1, "the database is closed".to_string()));
    unsafe { oliviadb_embedded_close(h) };
    let h = open_at(1, 1).unwrap();
    assert_eq!(request(h, "t", "GET", "/v1/aggregates/Account/A1", None).1["fields"]["balance"], "1.00");
    unsafe { oliviadb_embedded_close(h) };
}
