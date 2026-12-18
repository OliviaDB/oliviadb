// SPDX-License-Identifier: Apache-2.0
//! `server.json` for the official MCP registry (modelcontextprotocol/registry, docs "Quickstart" and
//! "Package types", OCI): the description is at most 100 characters, the package is an `oci` image
//! whose identifier tag is the version, and the image's label `io.modelcontextprotocol.server.name`
//! is the server's `name`. The version is the workspace's: a release that moves one moves the other.

use serde_json::Value;

fn root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

#[test]
fn server_json_agrees_with_the_image_and_the_version() {
    let j: Value = serde_json::from_str(&std::fs::read_to_string(root().join("server.json")).unwrap()).unwrap();
    let name = j["name"].as_str().unwrap();
    assert!(j["description"].as_str().unwrap().chars().count() <= 100);
    assert_eq!(j["version"], env!("CARGO_PKG_VERSION"), "server.json version is the workspace version");
    let p = &j["packages"][0];
    assert_eq!(p["registryType"], "oci");
    assert_eq!(p["transport"]["type"], "stdio");
    assert_eq!(p["identifier"], format!("ghcr.io/oliviadb/oliviadb-mcp:{}", env!("CARGO_PKG_VERSION")));
    let dockerfile = std::fs::read_to_string(root().join("docker/mcp.Dockerfile")).unwrap();
    assert!(dockerfile.contains(&format!("LABEL io.modelcontextprotocol.server.name=\"{name}\"")), "the image label is the name of server.json");
}
