// SPDX-License-Identifier: Apache-2.0
//! Issue 598: `oliviadb dev` with `OLIVIADB_ENVIRONMENT=production` is a refusal (exit 3, as docs/operations.md says a
//! refusal is), whatever the case of the value, and it writes nothing.

use std::process::Command;

#[test]
fn production_in_any_case_is_a_refusal_with_exit_3() {
    let d = std::env::temp_dir().join(format!("olv-dev-prod-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    for v in ["production", "Production", "PRODUCTION"] {
        let o = Command::new(env!("CARGO_BIN_EXE_oliviadb"))
            .args(["dev", "--no-start", "--dir", d.to_str().unwrap()])
            .env("OLIVIADB_ENVIRONMENT", v)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(3), "{v}: {err}");
        assert!(err.contains("OLIVIADB_ENVIRONMENT is production"), "{v}: {err}");
        assert!(!d.exists(), "{v}: nothing is written");
    }
}
