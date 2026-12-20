// SPDX-License-Identifier: Apache-2.0
//! What the compact call frames cost in CPU (issue 625): one GU's worth of codec work (the client
//! encodes the call, the server decodes it and encodes the answer, the client decodes it), repeated.
//! Instructions retired do not depend on the load of the host:
//!
//! ```text
//! cargo build --release -p oliviadb-engine-dli --example codec_bench
//! /usr/bin/time -l target/release/examples/codec_bench 200000     # macOS: "instructions retired" / 200000
//! ```
use oliviadb_dli::compact::*;
fn main() {
    let n: usize = std::env::args().nth(1).map(|a| a.parse().unwrap()).unwrap_or(200000);
    let mask = vec![7u8; 100];
    let io = vec![0u8; 200];
    let shadow = Shadow { mask: mask.clone(), areas: vec![io.clone(), b"CUSTOMER (CUSTNO  = C000000001)".to_vec()] };
    let mut sink = 0usize;
    for i in 0..n {
        let mut ssa = b"CUSTOMER (CUSTNO  = C000000001)".to_vec();
        let k = format!("{:09}", i % 100000000);
        ssa[22..31].copy_from_slice(k.as_bytes());
        let mut mask2 = mask.clone();
        mask2[10] = (i % 200) as u8;
        let call = Call { prog: 1, pcb: 1, func: *b"GU  ", seq: 0, mask: mask2.clone(), areas: vec![io.clone(), ssa.clone()] };
        let mut b = vec![];
        put_call(&mut b, &call, Some(&shadow));
        let (got, _) = get_call(&b, Some(&shadow), 1 << 20).unwrap();
        // the standard answer: rc, abend, used, mask, one area written
        let mut std = 0i32.to_be_bytes().to_vec();
        std.push(0);
        std.push(16);
        std.push(100);
        let mut m3 = mask2.clone();
        m3[11] = 5;
        std.extend_from_slice(&m3);
        std.push(1);
        std.push(0);
        put_varint(&mut std, 200);
        let mut io2 = vec![0u8; 200];
        io2[..9].copy_from_slice(k.as_bytes());
        io2[50..60].copy_from_slice(b"abcdefghij");
        std.extend_from_slice(&io2);
        std.push(0);
        let base = (&got.mask[..], &got.areas[..]);
        let (c, s1) = compact_result(&std, base).unwrap();
        let (back, s2) = expand_result(&c, base, 1 << 20).unwrap();
        sink += back.len() + s1.mask.len() + s2.areas.len() + b.len();
    }
    println!("{sink}");
}
