// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! spec/oliviadb-api.openapi.json is the generated document (OLIVIADB_WRITE_OPENAPI=1 rewrites it).

#[test]
fn openapi_is_current() {
    let want = serde_json::to_string_pretty(&oliviadb_server::openapi::document()).unwrap() + "\n";
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../spec/oliviadb-api.openapi.json");
    if std::env::var("OLIVIADB_WRITE_OPENAPI").is_ok() {
        std::fs::write(&p, &want).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(&p).unwrap_or_default(),
        want,
        "spec/oliviadb-api.openapi.json is stale: OLIVIADB_WRITE_OPENAPI=1 cargo test -p oliviadb-server --test openapi"
    );
}
