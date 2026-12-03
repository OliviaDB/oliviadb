// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The configuration's `"apply"` needs a change log reader and `"load"` an unload reader:
//! a build without them (the open build) refuses the configuration, naming what is
//! missing, instead of serving a replica that silently lacks the data.

use std::path::PathBuf;
use std::sync::Arc;

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-sql-config-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("library")).unwrap();
    d
}

fn serving() -> oliviadb_sql::server::Serving {
    Arc::new(|| Ok(oliviadb_sql::exec::NodeInfo { role: "single".into() }))
}

#[test]
fn apply_without_a_log_reader_is_refused() {
    let d = dir("apply");
    std::fs::write(d.join("changes.log"), b"").unwrap();
    let cfg = serde_json::json!({"replica": "replica", "library": "library", "users": [], "apply": ["changes.log"]});
    std::fs::write(d.join("sql.json"), cfg.to_string()).unwrap();
    let e = oliviadb_sql::server::from_config(&d.join("sql.json"), serving()).err().expect("refused");
    assert!(e.contains("apply changes.log") && e.contains("no change log reader"), "{e}");
    let cfg = serde_json::json!({"replica": "replica2", "library": "library", "users": [], "apply": [{"log": "changes.log", "format": "x"}]});
    std::fs::write(d.join("sql.json"), cfg.to_string()).unwrap();
    let e = oliviadb_sql::server::from_config(&d.join("sql.json"), serving()).err().expect("refused");
    assert!(e.contains("no change log reader for format x"), "{e}");
    let cfg = serde_json::json!({"replica": "replica4", "library": "library", "users": [], "load": [{"dbd": "X", "unload": "changes.log"}]});
    std::fs::write(d.join("sql.json"), cfg.to_string()).unwrap();
    let e = oliviadb_sql::server::from_config(&d.join("sql.json"), serving()).err().expect("refused");
    assert!(e.contains("load X") && e.contains("no unload reader"), "{e}");
    // Without "apply" and "load" the same configuration serves.
    let cfg = serde_json::json!({"replica": "replica3", "library": "library", "users": []});
    std::fs::write(d.join("sql.json"), cfg.to_string()).unwrap();
    assert!(oliviadb_sql::server::from_config(&d.join("sql.json"), serving()).is_ok());
    let _ = std::fs::remove_dir_all(&d);
}
