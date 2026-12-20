// SPDX-License-Identifier: Apache-2.0
//! Opening an embedded store must not turn off syncing for the process (#623): a store opened
//! afterwards through the ordinary file system stays durable. Its own test binary, because
//! the switch it checks is process-wide state.

use oliviadb_embedded::Embedded;

const SCHEMA: &str = "schema d version 1\naggregate A {\n  key id: string(4)\n  1 n: string(4)\n}\n";

#[test]
fn opening_an_embedded_store_leaves_the_process_durable() {
    assert!(!oliviadb_core::vfs::sync_disabled());
    let e = Embedded::open(SCHEMA).unwrap();
    assert!(!oliviadb_core::vfs::sync_disabled(), "open() switched syncing off for the whole process");
    drop(e);
}
