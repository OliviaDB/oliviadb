// SPDX-License-Identifier: Apache-2.0
//! The INQY call (Inquiry): what a program can ask about its environment, its PCBs and the
//! availability of its databases. INQY exists only through the AIB (Application
//! Programming APIs, IMS 15.5, "INQY call", p.47-59 and p.129-143); the call itself is
//! [`crate::Program::inquire`], this module holds its subfunctions, the environment a host
//! reports and the layout of the ENVIRON and ENVIRON2 output.
//!
//! ENVIRON output (Table 18, p.50-52), then ENVIRON2's additions (Table 19, p.52-53):
//!
//! | offset | length | field | OliviaDB |
//! |-------:|-------:|-------|----------|
//! | 0 | 8 | IMS identifier | [`Environment::ims_id`] (blank unless the host sets it) |
//! | 8 | 4 | IMS release level (binary) | [`Environment::release`] (0 unless set) |
//! | 12 | 8 | control region type | `BATCH` for a batch program, `DB` online (OliviaDB has no transaction manager) |
//! | 20 | 8 | application region type | `BATCH`; online `BMP` for a BMP, else `DRA` |
//! | 28 | 4 | region identifier (binary) | [`Environment::region_id`] |
//! | 32 | 8 | application program name | [`crate::Program::set_program_name`], else the PSB name |
//! | 40 | 8 | PSB name | the scheduled PSB |
//! | 48 | 8 | transaction name | blank: no transaction |
//! | 56 | 8 | user ID | [`Environment::user_id`]; a BMP: the PSB name (note 1) |
//! | 64 | 8 | group name | blank: unavailable |
//! | 72 | 4 | status group indicator | `A`, `B` or blank (INIT STATUS GROUPA/B) |
//! | 76 | 4 | address of the recovery token | 0: not available |
//! | 80 | 4 | address of the application parameter string | 0: no APARM |
//! | 84 | 4 | shared queues indicator | blank: no shared queues |
//! | 88 | 8 | user ID of the address space | [`Environment::address_space_user`] |
//! | 96 | 1 | user ID indicator | `P` for a BMP (the PSB name), else blank (see below) |
//! | 97 | 3 | RRS indicator | blank: no interest in RRS |
//! | 100 | 8 | IMS catalog indicator | blank: no IMS catalog |
//! | 108 | 4 | ENVIRON2 output version (binary) | 1 |
//! | 112 | 4 | IMS installed version (binary) | [`Environment::release`] |
//! | 116 | 4 | IMS function level (binary) | [`Environment::function_level`] |
//! | 120 | 32 | functions enabled bitmap | zeros |
//! | 152 | 2 | primary LE enclave addressing mode (binary) | 0 |
//! | 154 | 2 | LE enclave addressing mode for a JVM (binary) | 0: no JVM |
//! | 156 | 4 | managed ACBs indicator | blank: disabled |
//!
//! Where the manual gives no value for OliviaDB's case these are OliviaDB's choices: the
//! user ID indicator has the values U, L, P and O only (p.51) and none for "no user ID";
//! the ENVIRON2 output version number is not given (p.52); the manual places ENVIRON2's
//! fields after "all the information provided by the ENVIRON subfunction" (p.52) without
//! offsets, so they follow the ENVIRON fields in table order; OliviaDB runs no Language
//! Environment enclave of its own, so both addressing modes are 0.

use crate::pcb::Runtime;

/// The INQY subfunctions (AIBSFUNC, Application Programming APIs, IMS 15.5, "INQY call",
/// Parameters, p.48).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subfunction {
    /// Blanks: destination and session of the I/O PCB or an alternate PCB (p.130).
    Null,
    DbQuery,
    Environ,
    Environ2,
    Find,
    LeRunOpt,
    MsgInfo,
    Program,
}

impl Subfunction {
    /// The subfunction in AIBSFUNC (8 bytes, already in ASCII); `None` for a code the
    /// manual does not list.
    pub fn parse(code: &[u8]) -> Option<Subfunction> {
        let s: Vec<u8> = code.iter().map(|&b| if b == 0 { b' ' } else { b }).collect();
        let s = std::str::from_utf8(&s).ok()?.trim_end();
        Some(match s {
            "" => Subfunction::Null,
            "DBQUERY" => Subfunction::DbQuery,
            "ENVIRON" => Subfunction::Environ,
            "ENVIRON2" => Subfunction::Environ2,
            "FIND" => Subfunction::Find,
            "LERUNOPT" => Subfunction::LeRunOpt,
            "MSGINFO" => Subfunction::MsgInfo,
            "PROGRAM" => Subfunction::Program,
            _ => return None,
        })
    }

    /// Whether the subfunction needs an I/O area (p.48: ENVIRON, ENVIRON2, MSGINFO and
    /// PROGRAM; Table 22, p.59).
    pub fn needs_io(self) -> bool {
        matches!(self, Subfunction::Environ | Subfunction::Environ2 | Subfunction::MsgInfo | Subfunction::Program)
    }
}

/// What INQY ENVIRON reports that only the host knows. Defaults: blank names and zero
/// numbers ("not known"), see the module table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Environment {
    /// The IMS identifier of the execution parameters (IMSID).
    pub ims_id: String,
    /// The release level and installed version, e.g. `0x0000_1550`.
    pub release: u32,
    /// The IMS function level (ENVIRON2).
    pub function_level: u32,
    /// The region identifier.
    pub region_id: u32,
    /// The user ID of the program's user.
    pub user_id: String,
    /// The user ID of the address space.
    pub address_space_user: String,
}

/// The facts of one program the ENVIRON output reports.
pub(crate) struct EnvFacts<'a> {
    pub online: bool,
    pub bmp: bool,
    pub program: &'a str,
    pub psb: &'a str,
    pub group: Option<char>,
}

pub(crate) const ENVIRON_LEN: usize = 108;
pub(crate) const ENVIRON2_LEN: usize = 160;

/// The ENVIRON (or, with `v2`, ENVIRON2) output in the program's character set and byte
/// order.
pub(crate) fn environ(rt: Runtime, env: &Environment, f: &EnvFacts, v2: bool) -> Vec<u8> {
    let mut o = Vec::with_capacity(ENVIRON2_LEN);
    let half = |v: u16| if rt.big_endian { v.to_be_bytes() } else { v.to_le_bytes() };
    o.extend(rt.text(&env.ims_id, 8));
    o.extend(rt.fullword(env.release as i32));
    o.extend(rt.text(if f.online { "DB" } else { "BATCH" }, 8));
    o.extend(rt.text(
        if !f.online {
            "BATCH"
        } else if f.bmp {
            "BMP"
        } else {
            "DRA"
        },
        8,
    ));
    o.extend(rt.fullword(env.region_id as i32));
    o.extend(rt.text(f.program, 8));
    o.extend(rt.text(f.psb, 8));
    o.extend(rt.text("", 8));
    // Note 1 (p.52): a non-message-driven BMP's user ID is derived from its PSB name.
    let (user, ind) = if f.online && f.bmp { (f.psb, "P") } else { (env.user_id.as_str(), "") };
    o.extend(rt.text(user, 8));
    o.extend(rt.text("", 8));
    o.extend(rt.text(&f.group.map(String::from).unwrap_or_default(), 4));
    o.extend(rt.fullword(0));
    o.extend(rt.fullword(0));
    o.extend(rt.text("", 4));
    o.extend(rt.text(&env.address_space_user, 8));
    o.extend(rt.text(ind, 1));
    o.extend(rt.text("", 3));
    o.extend(rt.text("", 8));
    debug_assert_eq!(o.len(), ENVIRON_LEN);
    if v2 {
        o.extend(rt.fullword(1));
        o.extend(rt.fullword(env.release as i32));
        o.extend(rt.fullword(env.function_level as i32));
        o.extend([0u8; 32]);
        o.extend(half(0));
        o.extend(half(0));
        o.extend(rt.text("", 4));
        debug_assert_eq!(o.len(), ENVIRON2_LEN);
    }
    o
}

/// The outcome of an INQY call beyond its status code and the I/O area (Application
/// Programming APIs, IMS 15.5, "INQY call", p.47-59).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inquiry {
    /// The call's status (the table of [`crate::Program::inquire`]).
    pub status: crate::Status,
    /// The PCB the status was written to: 0 the I/O PCB, `i + 1` PCB `i` of the PSB; `None`
    /// when no PCB was changed (FIND leaves the named PCB as it was, p.55).
    pub status_pcb: Option<usize>,
    /// AIBRETRN, and AIBREASN (`None`: left as it was, as with X'900': Messages and Codes,
    /// Volume 4, IMS 15.5, chapter 19, Table 98, 0900, p.309).
    pub retrn: u32,
    pub reasn: Option<u32>,
    /// The bytes written to the I/O area (AIBOAUSE; on AG it goes to AIBOALEN).
    pub returned: usize,
    /// The bytes all the output needs (on AG it goes to AIBOAUSE).
    pub needed: usize,
    /// AIBRSA1: FIND's PCB, as 0 (I/O PCB) or `i + 1`.
    pub rsa1: Option<usize>,
    /// AIBRSA2: LERUNOPT's parameter string address (0: no overrides).
    pub rsa2: Option<i32>,
    /// Why the call did not do what the program asked (for the host's error text).
    pub error: Option<String>,
}

impl Inquiry {
    pub(crate) fn aib(retrn: u32, reasn: u32, why: impl Into<String>) -> Inquiry {
        Inquiry {
            status: crate::Status::OK,
            status_pcb: None,
            retrn,
            reasn: Some(reasn),
            returned: 0,
            needed: 0,
            rsa1: None,
            rsa2: None,
            error: Some(why.into()),
        }
    }
}

#[cfg(test)]
mod environ_tests {
    use super::*;
    use crate::pcb::Runtime;

    /// The user ID field of ENVIRON (bytes 56..64 of the output, its indicator byte at 96, as
    /// `environ` lays them out): Note 1 (IMS 15.5 Application Programming APIs, "INQY call", ENVIRON, p.52): a
    /// BMP that is not message driven reads a user ID derived from its PSB name, marked in the
    /// indicator byte; every other program, and a batch program, the user ID of the environment.
    #[test]
    fn only_an_online_bmp_takes_its_user_id_from_the_psb() {
        let env = Environment { user_id: "REALUSER".into(), ..Default::default() };
        let user = |online: bool, bmp: bool| {
            let f = EnvFacts { online, bmp, program: "PROG", psb: "PSBNAME", group: None };
            let o = environ(Runtime::ASCII_BE, &env, &f, false);
            (String::from_utf8_lossy(&o[56..64]).trim_end().to_string(), o[96])
        };
        assert_eq!(user(true, true), ("PSBNAME".to_string(), b'P'));
        assert_eq!(user(true, false), ("REALUSER".to_string(), b' '));
        assert_eq!(user(false, true), ("REALUSER".to_string(), b' '));
        assert_eq!(user(false, false), ("REALUSER".to_string(), b' '));
    }
}
