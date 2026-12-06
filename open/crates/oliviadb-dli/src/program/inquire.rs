// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! INQY (through the AIB) and the data availability statuses INQY DBQUERY and INIT DBQUERY
//! set (Application Programming APIs, IMS 15.5, "INQY call", p.47-59 and p.129-143; "INIT
//! call", p.41-44). Page numbers are the manuals' printed pages.

use super::Program;
use crate::dbd::Access;
use crate::inqy::{EnvFacts, Environment, Inquiry, Subfunction, environ};
use crate::pcb::DbMask;
use crate::psb::PcbKind;
use crate::status::Status;
use crate::system::System;

/// A status (and, for INIT DBQUERY, the database organization in the segment-name field)
/// for the mask of PCB `pcb` (0 the I/O PCB, `i + 1` PCB `i` of the PSB).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaskUpdate {
    pub pcb: usize,
    pub status: Status,
    pub segname: Option<&'static str>,
}

impl Program {
    /// The availability status of DB PCB `i` for DBQUERY: NA when its database is one the
    /// host marked unavailable (the same test a call on the PCB makes before it gets BA or
    /// ends U3303), else blank; DEDBs and MSDBs always blank (Application Programming APIs,
    /// IMS 15.5, "INIT call", p.43). `None` for PCBs DBQUERY does not set: alternate PCBs and
    /// GSAM PCBs (INQY DBQUERY's BJ counts "all database PCBs (excluding GSAM)": same manual,
    /// "INQY call", p.49).
    pub(super) fn availability(&self, sys: &System, i: usize) -> Option<Status> {
        let p = self.pcbs.get(i)?;
        if p.def.kind != PcbKind::Db || p.gsam.is_some() {
            return None;
        }
        if self.pcb_store(i).is_some_and(|s| matches!(s.dbd.access, Access::Dedb | Access::Msdb)) {
            return Some(Status::OK);
        }
        Some(if sys.unavailable.contains(&p.def.dbd) { Status::NA } else { Status::OK })
    }

    /// DBQUERY: queue a status for every DB PCB and return the I/O PCB's status for INQY:
    /// BJ when the PSB has no DB PCBs or none is available, BK when some PCB got NA, blank
    /// otherwise (Application Programming APIs, IMS 15.5, "INQY call", p.49).
    pub(super) fn dbquery(&mut self, sys: &System) -> Status {
        let mut seen = 0;
        let mut na = 0;
        for i in 0..self.pcbs.len() {
            let Some(st) = self.availability(sys, i) else { continue };
            seen += 1;
            if st == Status::NA {
                na += 1;
            }
            self.mask_updates.push(MaskUpdate { pcb: i + 1, status: st, segname: self.pcbs[i].db_type });
        }
        if seen == 0 || na == seen {
            Status::BJ
        } else if na > 0 {
            Status::BK
        } else {
            Status::OK
        }
    }

    /// INQY through the AIB, with the AIB in program storage (`aib`, its 128-byte fixed
    /// part) and the I/O area of AIBOALEN bytes (`io`, `None` when the call list has none):
    /// the PCB AIBRSNM1 names (`IOPCB` the I/O PCB), [`Program::inquire`], then AIBRETRN and
    /// AIBREASN, AIBOALEN and AIBOAUSE, AIBRSA1 (the PCB as its number plus 1: a host
    /// address does not fit the fullword) and AIBRSA2 written into `aib`. The status goes
    /// into the PCB the inquiry names as a mask update ([`Program::take_mask_updates`]),
    /// after those DBQUERY sets. Returns the status as the C ABI does (0, or the two status
    /// characters), or -1 when the call was not made (AIBRETRN X'104'), with the reason.
    /// Offsets: Application Programming, SC19-3646-04, "AIB mask", PDF p.250.
    pub fn inquire_aib(&mut self, sys: &mut System, aib: &mut [u8], io: Option<&mut [u8]>) -> (i32, Option<String>) {
        const SFUNC: usize = 12;
        const RSNM1: usize = 20;
        const OALEN: usize = 44;
        const OAUSE: usize = 48;
        const RETRN: usize = 64;
        const REASN: usize = 68;
        const RSA1: usize = 76;
        const RSA2: usize = 80;
        let rt = self.rt;
        if aib.len() < 128 {
            return (-1, Some("INQY: an AIB shorter than its 128-byte fixed part".into()));
        }
        let put = |aib: &mut [u8], off: usize, v: i32| aib[off..off + 4].copy_from_slice(&rt.fullword(v));
        let sfunc: [u8; 8] = aib[SFUNC..SFUNC + 8].try_into().unwrap();
        let name = String::from_utf8_lossy(&rt.charset.decode(&aib[RSNM1..RSNM1 + 8])).trim_end().to_string();
        let Some(pi) = (if name == "IOPCB" { Some(0) } else { self.pcb_by_name(&name).map(|i| i + 1) }) else {
            put(aib, RETRN, 0x104);
            put(aib, REASN, 0x208);
            return (-1, Some("AIBTDLI: no PCB has the resource name".into()));
        };
        let r = self.inquire(sys, &sfunc, pi, io);
        put(aib, RETRN, r.retrn as i32);
        if let Some(x) = r.reasn {
            put(aib, REASN, x as i32);
        }
        if r.retrn == 0x104 {
            // No call (Messages and Codes, Volume 4, IMS 15.5, chapter 19).
            return (-1, r.error);
        }
        if r.status == Status::AG {
            put(aib, OALEN, r.returned as i32);
            put(aib, OAUSE, r.needed as i32);
        } else {
            put(aib, OAUSE, r.returned as i32);
        }
        if let Some(x) = r.rsa1 {
            put(aib, RSA1, x as i32 + 1);
        }
        if let Some(x) = r.rsa2 {
            put(aib, RSA2, x);
        }
        if let Some(at) = r.status_pcb {
            self.mask_updates.push(MaskUpdate { pcb: at, status: r.status, segname: None });
        }
        let rc = if r.status.is_ok() { 0 } else { ((r.status.0[0] as i32) << 8) | r.status.0[1] as i32 };
        (rc, r.error)
    }

    /// The statuses a call set in PCB masks other than its own (INIT DBQUERY), oldest first.
    /// A host that owns the masks writes them with [`Program::write_status`].
    pub fn take_mask_updates(&mut self) -> Vec<MaskUpdate> {
        std::mem::take(&mut self.mask_updates)
    }

    /// Write a status (and a segment-name field) into the mask of PCB `pcb` (0 the I/O PCB,
    /// `i + 1` PCB `i`), in the program's character set.
    pub fn write_status(&self, pcb: usize, mem: &mut [u8], status: Status, segname: Option<&str>) {
        let keylen = if pcb == 0 { 0 } else { self.pcbs.get(pcb - 1).map_or(0, |p| p.def.keylen) };
        let mut m = DbMask { mem, rt: self.rt, keylen };
        m.status(status);
        if let Some(n) = segname
            && pcb > 0
        {
            m.segname(n);
        }
    }

    /// The application program's name (the PSB name unless the host set one).
    pub fn program_name(&self) -> &str {
        self.program_name.as_deref().unwrap_or(&self.psb.name)
    }

    /// INQY, the AIB call (Application Programming APIs, IMS 15.5, "INQY call"): `sfunc` is AIBSFUNC as the program has it, `pcb` the PCB that
    /// AIBRSNM1 named (0 the I/O PCB, `i + 1` PCB `i`), `io` the I/O area of AIBOALEN bytes
    /// (`None`: no I/O area address in the call list). The caller writes the status into
    /// the mask [`Inquiry::status_pcb`] names, the AIB fields from the [`Inquiry`] and, after
    /// DBQUERY, the DB PCB statuses of [`Program::take_mask_updates`].
    ///
    /// | subfunction | answer |
    /// |---|---|
    /// | not in the manual's list | AIBRETRN X'104', AIBREASN X'218', no call (Messages and Codes, Volume 4, IMS 15.5, chapter 19, 0104/0218, p.315) |
    /// | ENVIRON, ENVIRON2, PROGRAM without an I/O area | X'104'/X'610' (0104/0610, p.320) |
    /// | the same with AIBOALEN zero or negative | X'104'/X'210' (0104/0210, p.315) |
    /// | a PCB type Table 22 (p.59) marks "NO" | AD in that PCB, X'900' ("AD": the function is not supported for the type of PCB, p.137-138) |
    /// | output longer than the I/O area | the part that fits, AG in the I/O PCB, X'100'/X'00C' (Table 98, p.304; "AG", p.139) |
    /// | DBQUERY | blank, BJ or BK in the I/O PCB, NA or blank in each DB PCB (p.49) |
    /// | ENVIRON, ENVIRON2 | the output of [`crate::inqy`] (p.50-53) |
    /// | FIND | AIBRSA1 the PCB, no PCB changed (p.55) |
    /// | LERUNOPT online | AIBRSA2 0: OliviaDB keeps no Language Environment overrides (p.58, p.143) |
    /// | LERUNOPT in a batch program | AD: the subfunction is for the DB/DC, DBCTL and DCCTL environments (p.143); OliviaDB's choice of status |
    /// | PROGRAM | the program name in 8 bytes (p.59) |
    /// | null, MSGINFO | AQ in the I/O PCB: they report on messages, and OliviaDB has no transaction manager (a batch program cannot use the null subfunction at all, p.130) |
    pub fn inquire(&mut self, sys: &mut System, sfunc: &[u8], pcb: usize, io: Option<&mut [u8]>) -> Inquiry {
        let t0 = std::time::Instant::now();
        let r = self.inquire_once(sys, sfunc, pcb, io);
        let key = crate::stats::CallKey { program: self.psb.name.clone(), pcb: "IO".to_string(), func: "INQY".to_string() };
        sys.stats.record(self.id, &key, r.status, t0.elapsed());
        self.calls += 1;
        r
    }

    fn inquire_once(&mut self, sys: &mut System, sfunc: &[u8], pcb: usize, io: Option<&mut [u8]>) -> Inquiry {
        self.mask_updates.clear();
        let code = self.rt.charset.decode(&sfunc[..sfunc.len().min(8)]);
        let Some(sub) = Subfunction::parse(&code) else {
            return Inquiry::aib(0x104, 0x218, format!("INQY: unknown subfunction {:?}", String::from_utf8_lossy(&code).trim_end()));
        };
        if pcb > self.pcbs.len() {
            return Inquiry::aib(0x104, 0x208, "INQY: no such PCB");
        }
        let io = if sub.needs_io() {
            match io {
                None => return Inquiry::aib(0x104, 0x610, format!("INQY {sub:?}: no I/O area address in the call list")),
                Some([]) => return Inquiry::aib(0x104, 0x210, format!("INQY {sub:?}: AIBOALEN is zero or negative")),
                Some(a) => Some(a),
            }
        } else {
            None
        };
        let kind = if pcb == 0 { None } else { Some(self.pcbs[pcb - 1].def.kind) };
        let done = |status: Status, at: Option<usize>| Inquiry {
            status,
            status_pcb: at,
            retrn: if status == Status::OK { 0 } else { 0x900 },
            reasn: if status == Status::OK { Some(0) } else { None },
            returned: 0,
            needed: 0,
            rsa1: None,
            rsa2: None,
            error: None,
        };
        // Table 22 (p.59): FIND takes any PCB; the null subfunction the I/O PCB or an
        // alternate PCB (p.130); the others only the I/O PCB.
        let allowed = match sub {
            Subfunction::Find => true,
            Subfunction::Null => kind.is_none() || kind == Some(PcbKind::Tp),
            _ => kind.is_none(),
        };
        if !allowed {
            let mut r = done(Status::AD, Some(pcb));
            r.error = Some(format!("INQY {sub:?} is not valid for this PCB (only the I/O PCB)"));
            return r;
        }
        match sub {
            Subfunction::Find => Inquiry { rsa1: Some(pcb), ..done(Status::OK, None) },
            Subfunction::DbQuery => done(self.dbquery(sys), Some(0)),
            Subfunction::LeRunOpt if !sys.online => {
                let mut r = done(Status::AD, Some(0));
                r.error = Some("INQY LERUNOPT: a batch program has no Language Environment overrides to ask for".into());
                r
            }
            Subfunction::LeRunOpt => Inquiry { rsa2: Some(0), ..done(Status::OK, Some(0)) },
            Subfunction::Null | Subfunction::MsgInfo => {
                let mut r = done(Status::AQ, Some(pcb));
                r.error = Some(format!("INQY {sub:?}: message and destination information needs a transaction manager, which OliviaDB does not have"));
                r
            }
            Subfunction::Environ | Subfunction::Environ2 | Subfunction::Program => {
                let out = match sub {
                    Subfunction::Program => self.rt.text(self.program_name(), 8),
                    _ => {
                        let env: Environment = sys.environment.clone();
                        let group = if self.status_groupb {
                            Some('B')
                        } else if self.status_groupa {
                            Some('A')
                        } else {
                            None
                        };
                        let f = EnvFacts { online: sys.online, bmp: self.bmp, program: self.program_name(), psb: &self.psb.name, group };
                        environ(self.rt, &env, &f, sub == Subfunction::Environ2)
                    }
                };
                let io = io.expect("checked above");
                let n = out.len().min(io.len());
                io[..n].copy_from_slice(&out[..n]);
                if n < out.len() {
                    // Partial data: AIBOALEN gets what was returned, AIBOAUSE what all of it
                    // needs ("AG", p.139; 0100/000C, p.311).
                    Inquiry { retrn: 0x100, reasn: Some(0x00C), returned: n, needed: out.len(), ..done(Status::AG, Some(0)) }
                } else {
                    Inquiry { returned: n, needed: n, ..done(Status::OK, Some(0)) }
                }
            }
        }
    }
}
