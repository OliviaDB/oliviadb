// SPDX-License-Identifier: Apache-2.0
//! DL/I status codes (two characters, ISO-8859-1 here; written to the PCB in the
//! program's character set). Meanings as in the IMS "Messages and Codes" manual.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Status(pub [u8; 2]);

impl Status {
    /// Blank: the call completed.
    pub const OK: Status = Status(*b"  ");
    /// Unqualified GN/GNP moved to a higher level.
    pub const GA: Status = Status(*b"GA");
    /// End of database (GN).
    pub const GB: Status = Status(*b"GB");
    /// Segment not found.
    pub const GE: Status = Status(*b"GE");
    /// Unqualified GN/GNP returned a segment of another type at the same level.
    pub const GK: Status = Status(*b"GK");
    /// GNP without parentage, or with an SSA at or above the parent's level.
    pub const GP: Status = Status(*b"GP");
    /// Insert of a segment that already exists.
    pub const II: Status = Status(*b"II");
    /// REPL or DLET changed the key field.
    pub const DA: Status = Status(*b"DA");
    /// REPL or DLET without a preceding successful get hold call.
    pub const DJ: Status = Status(*b"DJ");
    /// ISRT of a logical child whose logical parent does not exist (or violates the
    /// insert rule).
    pub const IX: Status = Status(*b"IX");
    /// DLET of a segment whose logical relationship delete rule forbids it.
    pub const DX: Status = Status(*b"DX");
    /// INIT STATUS GROUPA/B: the call needed data that is unavailable.
    pub const BA: Status = Status(*b"BA");
    /// REPL of a segment whose logical relationship replace rule forbids it.
    pub const RX: Status = Status(*b"RX");
    /// SSA names a segment that is not in the PCB, or SSAs out of hierarchic order.
    pub const AC: Status = Status(*b"AC");
    /// Invalid function code.
    pub const AD: Status = Status(*b"AD");
    /// Invalid SSA format, operator or command code.
    pub const AJ: Status = Status(*b"AJ");
    /// Field name not defined for the segment.
    pub const AK: Status = Status(*b"AK");
    /// Call not allowed by the processing options (PROCOPT).
    pub const AM: Status = Status(*b"AM");
    /// Load: segment already exists.
    pub const LB: Status = Status(*b"LB");
    /// Load: key out of sequence.
    pub const LC: Status = Status(*b"LC");
    /// Load: no parent for the segment.
    pub const LD: Status = Status(*b"LD");
    /// Load: segment types out of hierarchic sequence.
    pub const LE: Status = Status(*b"LE");
    /// Call needs SSAs it did not get / a required argument is missing.
    pub const AH: Status = Status(*b"AH");
    /// ROLB, ROLS or SETS in a batch region without a log on disk and dynamic backout
    /// (Messages and Codes, Volume 4, GC19-4243-03, "AL", PDF p.134).
    pub const AL: Status = Status(*b"AL");
    /// DEQ: the first byte of the I/O area is not a valid class (Messages and Codes,
    /// Volume 4, GC19-4243-03, "GL", PDF p.147).
    pub const GL: Status = Status(*b"GL");
    /// Data management OPEN error (Messages and Codes, Volume 4, GC19-4243-03, "DL/I
    /// status codes", Table 14 "Database calls", AI, PDF p.118). OliviaDB does not return it.
    pub const AI: Status = Status(*b"AI");
    /// HALDB: no partition for the root key, or a partition other than the one the PCB is
    /// restricted to.
    pub const FM: Status = Status(*b"FM");
    /// HALDB: a logical child inserted by a load.
    pub const LF: Status = Status(*b"LF");
    /// I/O error (Messages and Codes, Volume 4, GC19-4243-03, "DL/I status codes", Table
    /// 14 "Database calls", AO, PDF p.118). OliviaDB returns it for an error of its storage
    /// (the call is not done, the reason is kept for the host), and, its own choice, for
    /// an I/O area shorter than the segment length the call needs (IMS has no I/O area
    /// length).
    pub const AO: Status = Status(*b"AO");
    /// ISRT, REPL or DLET of a variable-length segment whose size field (LL) in the I/O
    /// area is longer than BYTES= allows or too short to hold the sequence field
    /// (Messages and Codes, Volume 4, GC19-4243-03, "V1", PDF p.157, and Table 14, PDF
    /// p.123: DLET/REPL, ISRT; the same text in IMS 10, GC18-9715-01, PDF p.175).
    pub const V1: Status = Status(*b"V1");

    /// FLD: a field search argument has a non-blank status (its status byte says why).
    pub const FE: Status = Status(*b"FE");
    /// FLD: a field search argument names a field the segment does not have.
    pub const FN: Status = Status(*b"FN");
    /// Sync point: an arithmetic overflow in a Fast Path database (the interval was backed
    /// out).
    pub const FA: Status = Status(*b"FA");
    /// MSDB: more SSAs than the database allows (one).
    pub const FT: Status = Status(*b"FT");

    /// An I/O area is required and the call did not give one (Messages and Codes, Volume 4,
    /// IMS 15.5, "DL/I status codes", AB, p.137; for SNAP: Application Programming APIs,
    /// IMS 15.5, "SNAP call", p.69).
    pub const AB: Status = Status(*b"AB");
    /// GSAM: a variable-length record with an invalid format (Application Programming,
    /// IMS 15.5, "GSAM status codes", p.288).
    pub const AF: Status = Status(*b"AF");
    /// INQY: the I/O area was too small for all the output; it holds partial data
    /// (Messages and Codes, Volume 4, IMS 15.5, "DL/I status codes", AG, p.139).
    pub const AG: Status = Status(*b"AG");
    /// INQY: a subfunction OliviaDB does not serve (Messages and Codes, Volume 4, IMS 15.5,
    /// "DL/I status codes", AQ, p.143: "The AIB contains an invalid subfunction").
    pub const AQ: Status = Status(*b"AQ");
    /// INQY DBQUERY on the I/O PCB: no database of the PSB is available, or the PSB has no
    /// database PCBs (Application Programming APIs, IMS 15.5, "INQY call", "Querying data
    /// availability: INQY DBQUERY", p.49).
    pub const BJ: Status = Status(*b"BJ");
    /// INQY DBQUERY on the I/O PCB: at least one database PCB got NA or NU (Application
    /// Programming APIs, IMS 15.5, "INQY call", p.49).
    pub const BK: Status = Status(*b"BK");
    /// INIT or INQY DBQUERY on a DB PCB: a database the PCB reads is not available
    /// (Application Programming APIs, IMS 15.5, "INIT call", p.43; "INQY call", p.49).
    pub const NA: Status = Status(*b"NA");
    /// INIT or INQY DBQUERY on a DB PCB: a database the PCB updates is unavailable for
    /// update (Application Programming APIs, IMS 15.5, "INIT call", p.43). OliviaDB marks a database unavailable as a whole, so it gives NA.
    pub const NU: Status = Status(*b"NU");

    /// Rollback to a token that was never set (ROLS).
    pub const RA: Status = Status(*b"RA");
    /// Deadlock victim after INIT STATUS GROUPB (the unit of work was backed out).
    pub const BC: Status = Status(*b"BC");
    /// Not an IMS status: the call needs a lock another program holds; nothing was done
    /// and nothing written to the PCB. The host retries the call later.
    pub const WAIT: Status = Status([0xFF, 0xFF]);
    /// Not an IMS status: the program was the victim of a deadlock and ended abnormally
    /// (`Program::abend_code` gives U0777, the 777 pseudoabend of Application Programming
    /// APIs, SC19-3647-04, "INIT call", PDF p.65); its unit of work was backed out.
    pub const DEADLOCK: Status = Status([0xFF, 0xFE]);

    pub fn is_ok(self) -> bool {
        self == Status::OK
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).unwrap_or("??")
    }
}

impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

#[cfg(test)]
mod display_tests {
    use super::*;

    #[test]
    fn a_status_prints_its_two_characters() {
        assert_eq!(Status::GE.to_string(), "GE");
        assert_eq!(format!("[{}]", Status::OK), "[  ]");
    }
}
