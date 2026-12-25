// SPDX-License-Identifier: Apache-2.0
//! `oliviadb serve --listen` without a port says what is needed (OliviaDB/oliviadb#1075).

use oliviadb_ops::cli::run;

#[test]
fn listen_without_a_port_is_wrong_usage() {
    let store = tempfile::tempdir().unwrap();
    for listen in ["localhost", "127.0.0.1", "::1"] {
        let args: Vec<String> = ["serve", "--store", store.path().to_str().unwrap(), "--lib", store.path().to_str().unwrap(), "--listen", listen]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(run(&args, &mut Vec::new()), 2, "{listen}");
    }
}
