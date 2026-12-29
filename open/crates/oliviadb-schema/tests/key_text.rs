// SPDX-License-Identifier: Apache-2.0
//! The server writes the keys of paths and references as `docs/spec/conformance/key-text.json`
//! says, which every client reads with its own test.

#[test]
fn the_server_writes_key_text_as_the_shared_cases_say() {
    let text = include_str!("../../../../docs/spec/conformance/key-text.json");
    let cases: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(cases["version"], 1);
    for case in cases["write"].as_array().unwrap() {
        let levels: Vec<String> = case["levels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|level| {
                let part = |p: &serde_json::Value| {
                    let mut out = String::new();
                    oliviadb_schema::ordered::pct_encode_into(&mut out, p.as_str().unwrap());
                    out
                };
                level.as_array().unwrap().iter().map(part).collect::<Vec<_>>().join(",")
            })
            .collect();
        assert_eq!(levels.join("/"), case["text"].as_str().unwrap());
    }
}
