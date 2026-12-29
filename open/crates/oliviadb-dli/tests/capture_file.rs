// SPDX-License-Identifier: Apache-2.0
//! The portable change file reader (`spec/change-file-format.md`): what it accepts, and the
//! malformed input it refuses by line.

use oliviadb_dli::capture::ChangeKind;
use oliviadb_dli::capture_file::ChangeFile;
use oliviadb_dli::ingest::LogReader;

fn units(text: &str, after: Option<u64>) -> Result<Vec<oliviadb_dli::capture::Unit>, String> {
    ChangeFile { after }.source(text.as_bytes()).units().map_err(|e| e.to_string())
}

const ISRT: &str = r#"{"op":"ISRT","dbd":"D","segment":"S","ckey":"x:0102","data":"x:C1C2","time":7}"#;

#[test]
fn units_end_at_commit_lines_and_trailing_changes_are_dropped() {
    let t = format!("{ISRT}\n{}\n{{\"commit\":true,\"time\":8}}\n\n{ISRT}\n", ISRT.replace("ISRT", "DLET"));
    let u = units(&t, None).unwrap();
    assert_eq!(u.len(), 1);
    assert_eq!(u[0].time, 8);
    assert_eq!(u[0].changes.len(), 2);
    assert_eq!(u[0].changes[0].kind, ChangeKind::Insert);
    assert_eq!(u[0].changes[1].kind, ChangeKind::Delete);
    assert_eq!((u[0].changes[0].ckey.clone(), u[0].changes[0].data.clone()), (vec![1, 2], vec![0xC1, 0xC2]));
}

#[test]
fn after_drops_units_committed_at_or_before_it() {
    let t = format!("{ISRT}\n{{\"commit\":true,\"time\":8}}\n{ISRT}\n{{\"commit\":true,\"time\":9}}\n");
    assert_eq!(units(&t, Some(8)).unwrap().len(), 1);
    assert_eq!(units(&t, Some(9)).unwrap().len(), 0);
    assert_eq!(units(&t, Some(7)).unwrap().len(), 2);
}

#[test]
fn a_replace_carries_the_data_before() {
    let t = r#"{"op":"REPL","dbd":"D","segment":"S","ckey":"x:","data":"x:C2","before":"x:C1","time":1}
{"commit":true,"time":1}"#;
    assert_eq!(units(t, None).unwrap()[0].changes[0].before, Some(vec![0xC1]));
}

#[test]
fn malformed_input_is_refused_naming_the_line() {
    let c = r#"{"commit":true,"time":1}"#;
    let cases: Vec<(String, &str)> = vec![
        (ISRT.replace("ISRT", "XXXX"), "line 1: op \"XXXX\" is not ISRT, REPL or DLET"),
        (ISRT.replace("x:0102", "x:012"), "line 1: ckey has an odd number of hexadecimal digits"),
        (ISRT.replace("x:0102", "x:0G"), "line 1: ckey is not hexadecimal"),
        (ISRT.replace("x:0102", "0102"), "line 1: ckey must be x: and hexadecimal digits"),
        (ISRT.replace("\"time\":7", "\"time\":-1"), "line 1: time must be a non-negative integer"),
        (ISRT.replace("\"dbd\":\"D\",", ""), "line 1: dbd is missing"),
        (c.to_string(), "line 1: commit with no changes"),
        (format!("{ISRT}\n{c}\n{ISRT}\n{}", c.replace(":1", ":0")), "line 4: commit time 0 is before the previous commit"),
        (format!("{ISRT}\n{}", c.replace("true", "false")), "line 2: commit must be true"),
        ("not json".to_string(), "line 1:"),
    ];
    for (t, want) in cases {
        let e = units(&t, None).unwrap_err();
        assert!(e.contains(want), "{t}\n{e}");
    }
}

#[test]
fn time_names_the_upper_limit() {
    // OliviaDB/oliviadb#1237: a store-clock value of today exceeds 2^63 - 1; the refusal must name
    // the upper limit rather than calling it negative. The format's own limit (i64::MAX) is unchanged.
    let max_ok = format!("{}\n{{\"commit\":true,\"time\":9223372036854775807}}", ISRT.replace("\"time\":7", "\"time\":9223372036854775807"));
    assert_eq!(units(&max_ok, None).unwrap()[0].time, i64::MAX as u64);
    let want = "time must be a non-negative integer, at most 9223372036854775807 (2^63 - 1)";
    for too_big in ["9223372036854775808", "16413979385880576000"] {
        let e = units(&ISRT.replace("\"time\":7", &format!("\"time\":{too_big}")), None).unwrap_err();
        assert!(e.contains(&format!("line 1: {want}")), "{too_big}: {e}");
    }
    let e = units(&format!("{ISRT}\n{{\"commit\":true,\"time\":16413979385880576000}}"), None).unwrap_err();
    assert!(e.contains(&format!("line 2: {want}")), "{e}");
}
