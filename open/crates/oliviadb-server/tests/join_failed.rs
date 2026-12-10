// SPDX-License-Identifier: Apache-2.0
//! A request task that panics gives the client a plain problem: no panic text, no lock names.

#[tokio::test]
async fn a_panicking_task_is_reported_without_its_message() {
    let e = tokio::task::spawn_blocking(|| -> () { panic!("RwLock recall index is already held by this thread") }).await.unwrap_err();
    let p = oliviadb_server::join_failed(e);
    assert_eq!(p.status, 500);
    let body = p.json().to_string();
    assert!(!body.contains("RwLock") && !body.contains("panicked") && !body.contains("recall index"), "{body}");
}
