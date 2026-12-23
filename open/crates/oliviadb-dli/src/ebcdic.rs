// SPDX-License-Identifier: Apache-2.0
//! Code page 037 (EBCDIC, US/Canada) to and from ISO-8859-1. Programs that run in EBCDIC
//! mode keep their storage in this code page; the engine itself never converts data,
//! only the few names and codes it has to read from or write into program storage
//! (function codes, segment names in SSAs and PCBs, status codes).

pub use oliviadb_core::cp037::{A2E, E2A};

pub fn to_ebcdic(s: &[u8]) -> Vec<u8> {
    s.iter().map(|&b| A2E[b as usize]).collect()
}

pub fn from_ebcdic(s: &[u8]) -> Vec<u8> {
    s.iter().map(|&b| E2A[b as usize]).collect()
}

/// Why text is not a value of a character field in `charset`, or `None`: a character the code
/// page does not have is refused, never replaced, so two keys never become one record
/// (OliviaDB/oliviadb#938). Both code pages hold exactly U+0000 to U+00FF. The caller says which
/// field.
pub fn outside_code_page(text: &str, charset: Charset) -> Option<String> {
    let c = text.chars().find(|c| *c as u32 > 0xFF)?;
    let page = match charset {
        Charset::Ebcdic => "IBM037",
        Charset::Ascii => "ISO-8859-1",
    };
    Some(format!("\"{text}\": U+{:04X} is not in code page {page}", c as u32))
}

/// The character set of a program's storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Charset {
    /// EBCDIC (code page 037): data byte for byte as on the source system.
    Ebcdic,
    /// ASCII / ISO-8859-1.
    Ascii,
}

impl Charset {
    /// Program bytes to ISO-8859-1 (for names and codes).
    pub fn decode(self, b: &[u8]) -> Vec<u8> {
        match self {
            Charset::Ebcdic => from_ebcdic(b),
            Charset::Ascii => b.to_vec(),
        }
    }

    /// ISO-8859-1 to program bytes.
    pub fn encode(self, b: &[u8]) -> Vec<u8> {
        match self {
            Charset::Ebcdic => to_ebcdic(b),
            Charset::Ascii => b.to_vec(),
        }
    }

    pub fn encode_byte(self, b: u8) -> u8 {
        match self {
            Charset::Ebcdic => A2E[b as usize],
            Charset::Ascii => b,
        }
    }

    pub fn decode_byte(self, b: u8) -> u8 {
        match self {
            Charset::Ebcdic => E2A[b as usize],
            Charset::Ascii => b,
        }
    }

    pub fn space(self) -> u8 {
        self.encode_byte(b' ')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_known_points() {
        for i in 0..=255u8 {
            assert_eq!(E2A[A2E[i as usize] as usize], i);
        }
        assert_eq!(to_ebcdic(b"A1 "), vec![0xC1, 0xF1, 0x40]);
        assert_eq!(to_ebcdic(b"|+&*()="), vec![0x4F, 0x4E, 0x50, 0x5C, 0x4D, 0x5D, 0x7E]);
        // Digits sort after letters in EBCDIC: the reason keys are kept as raw bytes.
        assert!(to_ebcdic(b"9") > to_ebcdic(b"Z"));
    }
}
