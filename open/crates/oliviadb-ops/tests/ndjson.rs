// SPDX-License-Identifier: Apache-2.0
//! CLI usage and flag validation tests for `oliviadb export` and `oliviadb import` (OliviaDB/oliviadb#117).

use oliviadb_ops::cli::run;

fn args(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|s| s.to_string()).collect()
}

#[test]
fn export_and_import_help_and_validation() {
    let mut out = Vec::new();
    assert_eq!(run(&args(&["export", "--help"]), &mut out), 0);
    let help = String::from_utf8(out).unwrap();
    assert!(help.contains("oliviadb export"), "{help}");
    assert!(help.contains("--aggregate"), "{help}");
    assert!(help.contains("--tree"), "{help}");
    assert!(help.contains("--as-of"), "{help}");

    let mut out = Vec::new();
    assert_eq!(run(&args(&["import", "--help"]), &mut out), 0);
    let help = String::from_utf8(out).unwrap();
    assert!(help.contains("oliviadb import"), "{help}");
    assert!(help.contains("--mode insert|put"), "{help}");
    assert!(help.contains("--parallel"), "{help}");
    assert!(help.contains("--resume"), "{help}");

    // Missing required flags and invalid mode values exit with code 2 (wrong usage).
    assert_eq!(run(&args(&["export", "--server", "http://127.0.0.1:1"]), &mut Vec::new()), 2);
    assert_eq!(run(&args(&["import", "--server", "http://127.0.0.1:1", "--mode", "bogus"]), &mut Vec::new()), 2);
}

// One convention for the key and the CA file across the commands that talk to a server (issue 263):
// `--ca-file` is accepted (`--ca` is the same), so the first error is the key file that cannot be read,
// not an unknown flag; the usage names the key's standard input form.
#[test]
fn ca_file_flag_is_accepted_and_the_usage_names_standard_input() {
    let a = args(&["--server", "https://127.0.0.1:1", "--aggregate", "A", "--out", "-", "--key-file", "/nonexistent-key", "--ca-file", "/nonexistent-ca.pem"]);
    let e = oliviadb_ops::ndjson_cmd::run_export(&a, &mut Vec::new()).unwrap_err();
    assert!(e.contains("/nonexistent-key") && !e.contains("unknown"), "{e}");
    let mut out = Vec::new();
    assert_eq!(run(&args(&["export", "--help"]), &mut out), 0);
    let help = String::from_utf8(out).unwrap();
    assert!(help.contains("--ca-file"), "{help}");
    assert!(oliviadb_ops::ndjson_cmd::EXPORT_USAGE.contains("standard input"));
}
