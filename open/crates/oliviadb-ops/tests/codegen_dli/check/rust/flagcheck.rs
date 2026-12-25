// SPDX-License-Identifier: Apache-2.0
//! SIGN LEADING and COMP-5 in the Rust generated from ../../flags, against the bytes of
//! ../check_flags.py.

use crate::flags::flagdb::Flags;
use crate::flags::runtime::{CodePage, Segment};
use crate::{dec, hex};

pub fn run() {
    let record = Flags {
        k: "AB".into(),
        a: -123,
        b: dec("-12.50"),
        d: 120,
        e: -2,
        f: 513,
        g: dec("-5"),
        h: 120,
        t: dec("-123.45"),
        l: 120,
    };
    let ascii = "414270303132337031323530 7800feffffff0102fbffffffffffffff0078 31323334352d2b3030313230";
    let ebcdic = "c1c2d0f0f1f2f3d0f1f2f5f00078fffffffe0201fffffffffffffffb0078f1f2f3f4f5604ef0f0f1f2f0";
    for (cp, data) in [(CodePage::Latin1, hex(&ascii.replace(' ', ""))), (CodePage::Ebcdic, hex(ebcdic))] {
        assert_eq!(Flags::from_bytes(&data, cp).unwrap(), record);
        assert_eq!(record.to_bytes(cp, None).unwrap(), data);
    }
    println!("rust (SIGN LEADING, COMP-5): ok");
}
