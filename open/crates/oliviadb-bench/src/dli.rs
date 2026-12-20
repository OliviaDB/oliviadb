// SPDX-License-Identifier: Apache-2.0
//! DL/I programs through OliviaDB's DL/I server (`--target olivia-dli`, the native
//! protocol's DL/I frames over TLS; `olivia-dli-unix`, the same frames on the server's Unix
//! socket): the bank database of `bench/dli-jdbc` (DBD BANKDB, PSB BANKPSB, the same keys and
//! segment contents as its Java harness), one scheduled program per worker.
//!
//! Remote calls block, so each runs on the runtime's blocking side (`block_in_place`).

use oliviadb_dli_ffi::remote::{Remote, Settings};

pub const ACCTS: u64 = 2;
pub const TXNS: u64 = 10;

pub fn cust(i: u64) -> String {
    format!("C{i:09}")
}
pub fn acct(i: u64, j: u64) -> String {
    format!("A{:011}", i * ACCTS + j)
}
pub fn txn(i: u64, j: u64, k: u64) -> String {
    format!("T{:015}", (i * ACCTS + j) * TXNS + k)
}

/// The Java harness's `fill`: the key, then letters from a xorshift of the seed.
fn fill(key: &str, len: usize, seed: u64) -> Vec<u8> {
    let mut b = vec![0u8; len];
    b[..key.len()].copy_from_slice(key.as_bytes());
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    for c in b.iter_mut().skip(key.len()) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *c = b'a' + (x as i64).rem_euclid(26) as u8;
    }
    b
}
pub fn cust_data(i: u64) -> Vec<u8> {
    fill(&cust(i), 200, i)
}
pub fn acct_data(i: u64, j: u64) -> Vec<u8> {
    let mut b = fill(&acct(i, j), 120, i * 7 + j);
    b[12..27].copy_from_slice(format!("{:015}", 1000 * (i % 97) + j).as_bytes());
    b
}
pub fn txn_data(i: u64, j: u64, k: u64) -> Vec<u8> {
    fill(&txn(i, j, k), 80, (i * 7 + j) * 31 + k)
}
pub fn ssa(seg: &str, field: &str, value: &str) -> String {
    format!("{seg:<8}({field:<8}= {value})")
}

pub struct Dli {
    r: Remote,
    prog: u32,
    mask: Vec<u8>,
}

fn fail(f: oliviadb_dli_ffi::remote::Fail) -> String {
    f.text().to_string()
}

impl Dli {
    /// `addr`: `host:port` (TLS, the server's certificate in `ca`) or `unix:/path`.
    pub fn connect(addr: &str, key: &str, ca: Option<&str>) -> Result<Dli, String> {
        // OLIVIADB_DLI_COMPACT=1|0 forces the compact call frames on or off (the library's own default is
        // off on a Unix socket and loopback, on elsewhere), to measure what they cost on this connection.
        let compact = std::env::var("OLIVIADB_DLI_COMPACT").ok().map(|v| !matches!(v.as_str(), "0" | "off" | "false" | "no"));
        let set = Settings { address: addr.to_string(), key: Some(key.to_string()), ca_file: ca.map(String::from), compact, ..Settings::default() };
        let mut r = Remote::connect(set)?;
        // Runtime 2: ASCII, little-endian binary fields (the Java harness's Runtime.ASCII_LE).
        let (prog, masks) = r.schedule("BANKPSB", 2, &[]).map_err(fail)?;
        let mask = masks.get(1).cloned().ok_or("BANKPSB without a database PCB")?;
        Ok(Dli { r, prog, mask })
    }

    /// One call through the database PCB; its status code.
    pub fn call(&mut self, func: &str, io: &mut Vec<u8>, ssas: &[&str]) -> Result<[u8; 2], String> {
        let mut areas: Vec<&[u8]> = vec![io];
        for s in ssas {
            areas.push(s.as_bytes());
        }
        let res = self.r.call(self.prog, 1, func.as_bytes(), 0, &self.mask, &areas).map_err(fail)?;
        if !res.abend.is_empty() || !res.error.is_empty() {
            return Err(format!("{func}: {} {}", res.abend, res.error));
        }
        self.mask = res.mask;
        if let Some((_, a)) = res.areas.into_iter().find(|(i, _)| *i == 0) {
            *io = a;
        }
        Ok(self.mask[10..12].try_into().unwrap())
    }

    /// A commit point (DLI_END how 2).
    pub fn sync(&mut self) -> Result<(), String> {
        self.r.end(self.prog, 2).map_err(fail)
    }

    pub fn ok(&mut self, func: &str, io: &mut Vec<u8>, ssas: &[&str]) -> Result<(), String> {
        match self.call(func, io, ssas)? {
            [b' ', b' '] => Ok(()),
            s => Err(format!("{func} {ssas:?}: status {}", String::from_utf8_lossy(&s))),
        }
    }

    /// Customers `from..to` with their accounts and transactions, a commit point every 500.
    pub fn load(&mut self, from: u64, to: u64) -> Result<(), String> {
        for i in from..to {
            let cs = ssa("CUSTOMER", "CUSTNO", &cust(i));
            self.ok("ISRT", &mut cust_data(i), &["CUSTOMER "])?;
            for j in 0..ACCTS {
                self.ok("ISRT", &mut acct_data(i, j), &[&cs, "ACCOUNT  "])?;
                let a = ssa("ACCOUNT", "ACCTNO", &acct(i, j));
                for k in 0..TXNS {
                    self.ok("ISRT", &mut txn_data(i, j, k), &[&cs, &a, "TXN      "])?;
                }
            }
            if i % 500 == 499 {
                self.sync()?;
            }
        }
        self.sync()
    }
}
