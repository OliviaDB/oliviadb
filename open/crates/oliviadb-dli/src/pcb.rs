// SPDX-License-Identifier: Apache-2.0
//! The PCB masks a program sees, laid out as in the IMS "Application Programming APIs"
//! manual. The PCB storage belongs to the host; OliviaDB writes the fields a call changes and
//! nothing else (bytes of the key feedback area past the current key length keep what
//! they had, as programs observe).
//!
//! DB PCB:
//!
//! | offset | length | field |
//! |-------:|-------:|-------|
//! | 0  | 8 | database name |
//! | 8  | 2 | segment level number (two digits) |
//! | 10 | 2 | status code |
//! | 12 | 4 | processing options |
//! | 16 | 4 | reserved (fullword) |
//! | 20 | 8 | segment name feedback |
//! | 28 | 4 | length of key feedback (fullword) |
//! | 32 | 4 | number of sensitive segments (fullword) |
//! | 36 | KEYLEN | key feedback area |
//!
//! I/O PCB: logical terminal name (8), reserved (2), status code (2), then date, time and
//! other fields used by message processing.

use crate::ebcdic::Charset;
use crate::status::Status;

pub const DB_MASK_FIXED: usize = 36;
pub const IO_MASK_LEN: usize = 48;

/// How the program represents data: character set and byte order of binary fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Runtime {
    pub charset: Charset,
    pub big_endian: bool,
}

impl Runtime {
    /// EBCDIC with big-endian binary: storage byte for byte as on the source system.
    pub const EBCDIC: Runtime = Runtime { charset: Charset::Ebcdic, big_endian: true };
    /// ASCII with big-endian binary (COBOL compilers' usual default for COMP).
    pub const ASCII_BE: Runtime = Runtime { charset: Charset::Ascii, big_endian: true };
    /// ASCII with little-endian binary.
    pub const ASCII_LE: Runtime = Runtime { charset: Charset::Ascii, big_endian: false };

    pub fn fullword(&self, v: i32) -> [u8; 4] {
        if self.big_endian { v.to_be_bytes() } else { v.to_le_bytes() }
    }

    pub fn read_fullword(&self, b: &[u8]) -> i32 {
        let a: [u8; 4] = b[..4].try_into().unwrap();
        if self.big_endian { i32::from_be_bytes(a) } else { i32::from_le_bytes(a) }
    }

    /// A name or code padded with blanks to `n` bytes, in the program's character set.
    pub fn text(&self, s: &str, n: usize) -> Vec<u8> {
        let mut v: Vec<u8> = s.bytes().take(n).collect();
        v.resize(n, b' ');
        self.charset.encode(&v)
    }
}

/// Writer over a DB PCB mask in host storage.
pub struct DbMask<'a> {
    pub mem: &'a mut [u8],
    pub rt: Runtime,
    pub keylen: usize,
}

impl<'a> DbMask<'a> {
    fn put(&mut self, off: usize, b: &[u8]) {
        if let Some(dst) = self.mem.get_mut(off..off + b.len()) {
            dst.copy_from_slice(b);
        }
    }

    /// Fill a fresh mask at program start.
    pub fn init(&mut self, dbd: &str, procopt: &str, nsens: usize) {
        let rt = self.rt;
        self.put(0, &rt.text(dbd, 8));
        self.put(8, &rt.text("00", 2));
        self.put(10, &rt.text("  ", 2));
        self.put(12, &rt.text(procopt, 4));
        self.put(16, &[0, 0, 0, 0]);
        self.put(20, &rt.text("", 8));
        self.put(28, &rt.fullword(0));
        self.put(32, &rt.fullword(nsens as i32));
        let blanks = rt.text("", self.keylen);
        self.put(DB_MASK_FIXED, &blanks);
    }

    pub fn status(&mut self, s: Status) {
        let b = self.rt.charset.encode(&s.0);
        self.put(10, &b);
    }

    pub fn read_status(&self) -> Status {
        let b = self.rt.charset.decode(&self.mem[10..12]);
        Status([b[0], b[1]])
    }

    pub fn level(&mut self, n: u8) {
        let n = n.min(99);
        let b = self.rt.charset.encode(&[b'0' + n / 10, b'0' + n % 10]);
        self.put(8, &b);
    }

    pub fn segname(&mut self, name: &str) {
        self.put(20, &self.rt.text(name, 8));
    }

    /// The key feedback length the mask shows now.
    pub fn read_kfb_len(&self) -> usize {
        self.rt.read_fullword(&self.mem[28..32]).max(0) as usize
    }

    pub fn kfb_len(&mut self, n: usize) {
        self.put(28, &self.rt.fullword(n as i32));
    }

    /// Write `key` at `off` in the key feedback area, clipped to KEYLEN.
    pub fn kfb_at(&mut self, off: usize, key: &[u8]) {
        if off >= self.keylen {
            return;
        }
        let n = key.len().min(self.keylen - off);
        self.put(DB_MASK_FIXED + off, &key[..n]);
    }

    /// Set `len` bytes of the key feedback area from `off` to binary zeros.
    pub fn kfb_zero(&mut self, off: usize, len: usize) {
        self.kfb_at(off, &vec![0u8; len]);
    }
}

/// Writer over an I/O PCB mask.
pub struct IoMask<'a> {
    pub mem: &'a mut [u8],
    pub rt: Runtime,
}

impl<'a> IoMask<'a> {
    pub fn init(&mut self) {
        let t = self.rt.text("", 8);
        if let Some(d) = self.mem.get_mut(0..8) {
            d.copy_from_slice(&t);
        }
        if let Some(d) = self.mem.get_mut(8..10) {
            d.copy_from_slice(&[0, 0]);
        }
        self.status(Status::OK);
    }

    pub fn status(&mut self, s: Status) {
        let b = self.rt.charset.encode(&s.0);
        if let Some(d) = self.mem.get_mut(10..12) {
            d.copy_from_slice(&b);
        }
    }
}

#[cfg(test)]
mod mask_tests {
    use super::*;

    /// The PCB mask fields at their offsets (IMS Application Programming, "DB PCB mask": the
    /// segment level at 8, the key feedback length fullword at 28, the key feedback area from 36),
    /// in both character sets and byte orders.
    #[test]
    fn a_db_mask_writes_level_key_feedback_and_its_length() {
        for rt in [Runtime::ASCII_BE, Runtime::EBCDIC] {
            let mut mem = vec![0xFFu8; DB_MASK_FIXED + 8];
            let mut m = DbMask { mem: &mut mem, rt, keylen: 8 };
            m.init("DB", "A", 1);
            assert_eq!(m.read_kfb_len(), 0);
            m.level(7);
            assert_eq!(rt.charset.decode(&m.mem[8..10]), b"07");
            m.level(12);
            assert_eq!(rt.charset.decode(&m.mem[8..10]), b"12");
            m.level(200);
            assert_eq!(rt.charset.decode(&m.mem[8..10]), b"99");
            m.kfb_len(5);
            assert_eq!(m.read_kfb_len(), 5);
            m.kfb_at(2, b"ABC");
            assert_eq!(&m.mem[DB_MASK_FIXED + 2..DB_MASK_FIXED + 5], b"ABC");
            // Clipped to KEYLEN; nothing written at or past it.
            m.kfb_at(6, b"WXYZ");
            assert_eq!(&m.mem[DB_MASK_FIXED + 6..DB_MASK_FIXED + 8], b"WX");
            assert_eq!(m.mem.len(), DB_MASK_FIXED + 8);
            m.kfb_at(8, b"Q");
            assert_eq!(m.mem.len(), DB_MASK_FIXED + 8);
            m.kfb_zero(1, 3);
            assert_eq!(&m.mem[DB_MASK_FIXED + 1..DB_MASK_FIXED + 5], &[0, 0, 0, b'C']);
        }
        let mut mem = vec![0u8; DB_MASK_FIXED + 4];
        let mut m = DbMask { mem: &mut mem, rt: Runtime::ASCII_LE, keylen: 4 };
        m.kfb_len(0x0102);
        assert_eq!(&m.mem[28..32], &[2, 1, 0, 0]);
        assert_eq!(m.read_kfb_len(), 0x0102);
    }

    #[test]
    fn an_io_mask_starts_with_blank_name_zero_level_and_a_blank_status() {
        let mut mem = vec![0xFFu8; 12];
        IoMask { mem: &mut mem, rt: Runtime::ASCII_BE }.init();
        assert_eq!(&mem[0..8], b"        ");
        assert_eq!(&mem[8..10], &[0, 0]);
        assert_eq!(&mem[10..12], b"  ");
    }
}
