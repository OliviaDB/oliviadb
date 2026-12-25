// SPDX-License-Identifier: Apache-2.0
//! `load` of a text extract takes no length on trust: a segment's `length` is 0 to the BYTES of
//! the DBD, and the size field of a variable-length segment is the length of its data (the size
//! field counts its own two bytes: Database Administration, SC19-3652-04, "How to specify
//! variable-length segments").

use oliviadb_core::Options;
use oliviadb_core::json::Json;
use oliviadb_core::layout::Layout;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{Runtime, System};
use std::sync::Arc;

const DBD: &str = "         DBD   NAME=EMPDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=EMPREC,PARENT=0,BYTES=(102,7)
         FIELD NAME=(EMPNO,SEQ),BYTES=5,START=3,TYPE=C
";

fn load(lines: &str) -> Result<u64, String> {
    let v: Arc<dyn Vfs> = SimVfs::new(5);
    let mut sys = System::open(v, "ll", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    let text = format!("{{\"oliviadb_extract\":1,\"dbd\":\"EMPDB\"}}\n{lines}");
    sys.load_text(text.as_bytes(), Runtime::ASCII_BE).map(|r| r.1).map_err(|e| e.to_string())
}

#[test]
fn a_length_outside_the_segment_is_refused() {
    let def = r#"{"node_type":"EMPREC","length":7,"fields":[{"number":1,"name":"EMPNO","encoding":"char(819)","offset":2,"length":5}]}"#;
    let id = Layout::from_json(&Json::parse(def).unwrap()).unwrap().0.id();
    for length in ["-1", "4611686018427387904", "2000000000", "103", "99999999999999999999", "\"7\""] {
        let lines = format!(
            "{{\"definition\":{def},\"layout\":\"{id}\"}}\n{{\"dbd\":\"EMPDB\",\"segment\":\"EMPREC\",\"layout\":\"{id}\",\"length\":{length},\"fields\":{{}}}}\n"
        );
        let e = load(&lines).unwrap_err();
        assert!(e.contains("line 3") && (e.contains("length must be") || e.contains("JSON") || e.contains("number")), "{length}: {e}");
    }
}

#[test]
fn a_size_field_that_is_not_the_length_of_the_data_is_refused() {
    let line = |data: &str| format!("{{\"dbd\":\"EMPDB\",\"segment\":\"EMPREC\",\"data\":\"x:{data}\"}}\n");
    for data in ["FFFF3030303031", "00003030303031", "00083030303031", "00063030303031"] {
        let e = load(&line(data)).unwrap_err();
        assert!(e.contains("its size field says"), "{data}: {e}");
    }
    assert_eq!(load(&line("00073030303031")).unwrap(), 1);
}
