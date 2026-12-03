// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Every third-party crate and model must carry a licence compatible with AGPL-3.0
//! distribution, and THIRD_PARTY.md must be current (tools/licenses.py).

#[test]
fn third_party_licences() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let out = std::process::Command::new("python3").arg("tools/licenses.py").arg("--check").current_dir(&root).output().expect("python3");
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}
