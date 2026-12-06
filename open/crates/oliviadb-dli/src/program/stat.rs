// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! STAT and SNAP on a full-function DB PCB (Application Programming APIs, IMS 15.5, "SNAP
//! call" and "STAT call", printed pages 66-71; the statistics formats: Application
//! Programming, IMS 15.5, "Retrieving database statistics: the STAT call", printed pages
//! 139-150). Both are product-sensitive interfaces of IMS.
//!
//! **The buffer pool.** OliviaDB has one buffer pool, the storage engine's block cache, which
//! all databases share. STAT reports it as the OSAM buffer pool (DBAS, DBES: one subpool) and
//! as one VSAM data subpool (VBAS, VBES); both views show the same counters:
//!
//! | OliviaDB counter | OSAM fields | VSAM fields |
//! |---|---|---|
//! | block cache lookups (hits + misses) | BLOCK REQ, LOCATE-REQ, BUFRS-SRCH, REQ1 | RET KEY, RETURN-KEY, GETS, VSAM-GETS, RKEY |
//! | block cache hits | FOUND IN POOL, FND-IN-POOL, INPOOL | FOUND, VSAM-FOUND |
//! | block cache misses (reads from the data files) | READS ISSUED, READ-REQS, READ, READS | READS, VSAM-READS, VRDS |
//! | successful ISRT, REPL and DLET calls | BUFF ALTS, ALTER-REQ, BUFALT | BFR ALT, BUFFRS-ALT, BFALT |
//! | successful ISRT calls | | ISRT KS, KSDS-INSRT, NREC |
//! | table writes (flushes and compactions) | OSAM WRITES, WRITES | BGWRT, BKGRND-WRT |
//! | blocks written (bytes flushed and compacted / block size) | BLOCKS WRITTEN, PURGE-WRTS, BLKWRT | USR WTS, USER-WRITS, VWTS |
//! | blocks of new data (bytes flushed / block size) | NEW BLOCKS, WRITTEN AS NEW, NEW-BLOCKS, NEWBLK, WRTNEW | |
//! | commits (sync points) | PURGE REQ, PURGE-REQ, PURG, PURGRQ | SYN PTS, SYNC-POINT |
//! | block size | BSIZ, SIZE (pool size: blocks x size) | BSIZ, BSIZE |
//! | cache capacity / block size | NBUFS | NBUF, NBUFFRS, NMBUFS |
//!
//! Every other field (chained writes, logical cylinder formats, release requests, waits,
//! coupling facility, hiperspace, sequential buffering, RBA retrievals, ESDS inserts, errors)
//! has no counterpart and is 0; POOLID is blank and the fix options are N.
//!
//! **Calls.** DBAS answers in one call. DBES, VBAS and VBES are iterative: the first call
//! returns the subpool, the next STAT of the same type on the PCB returns the totals (BSIZ
//! `ALL`) with GA, and the call after that starts over; any other call on the PCB also starts
//! over (p.141, p.143, p.148). A function that is not one of the defined ones, or ` E1 ` on
//! another function than DBESF, DBESO or DBESU, gets AC (APIs p.70-71). STAT on the I/O PCB,
//! a GSAM PCB or a Fast Path PCB gets AD (the PCB "must reference a full-function database",
//! p.70). An I/O area shorter than the function's minimum gets AO (OliviaDB's choice, as for
//! every I/O area too short for a call).
//!
//! **Record layouts.** The unformatted functions (U) follow the manual's word lists: word 1
//! the count of words that follow, then the values in the order of the formatted function.
//! The manual's word counts exceed the values its formatted functions show for DBASU (17
//! words, 14 values) and VBESU (22 words, 21 values): the values come first and the rest is 0.
//! The formatted functions (F, S, O) give records of the documented number and length; the
//! manual shows their content as figures without byte positions, so the text inside each
//! record is OliviaDB's layout: `LABEL value` pairs in the figure's order, left-aligned and
//! padded with blanks.

use super::Program;
use crate::dbd::Access;
use crate::status::Status;
use crate::system::System;

/// The STAT function's type (bytes 1-4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Dbas,
    Dbes,
    Vbas,
    Vbes,
}

/// A parsed stat function: type, format byte, extended (` E1 `).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Func {
    kind: Kind,
    form: u8,
    ext: bool,
}

impl Func {
    /// The 9-byte stat function, already in ASCII; `None` for an undefined one (AC: Application
    /// Programming APIs, IMS 15.5, "STAT call", p.70).
    fn parse(f: &[u8]) -> Option<Func> {
        if f.len() < 5 {
            return None;
        }
        let kind = match &f[..4] {
            b"DBAS" => Kind::Dbas,
            b"DBES" => Kind::Dbes,
            b"VBAS" => Kind::Vbas,
            b"VBES" => Kind::Vbes,
            _ => return None,
        };
        let form = f[4];
        let ok = match kind {
            Kind::Dbes => matches!(form, b'F' | b'S' | b'U' | b'O'),
            _ => matches!(form, b'F' | b'S' | b'U'),
        };
        let tail: Vec<u8> = f[5..f.len().min(9)].to_vec();
        let ext = tail == b" E1 ";
        let blank = tail.iter().all(|&b| b == b' ' || b == 0);
        if !ok || !(blank || ext) || (ext && !(kind == Kind::Dbes && matches!(form, b'F' | b'O' | b'U'))) {
            return None;
        }
        Some(Func { kind, form, ext })
    }

    /// The I/O area the function needs (APIs p.70; Application Programming p.139-150).
    pub(super) fn min_len(self) -> usize {
        match (self.kind, self.form) {
            (Kind::Dbas, b'F') | (Kind::Vbas, b'F') => 360,
            (Kind::Dbas, b'S') | (Kind::Vbas, b'S') => 180,
            (Kind::Dbas, _) | (Kind::Vbas, _) => 72,
            (Kind::Dbes, b'F') => 600 + if self.ext { 240 } else { 0 },
            (Kind::Dbes, b'O') => 360 + if self.ext { 180 } else { 0 },
            (Kind::Dbes, b'S') => 360,
            (Kind::Dbes, _) => 84 + if self.ext { 36 } else { 0 },
            (Kind::Vbes, b'F') => 600,
            (Kind::Vbes, b'S') => 360,
            (Kind::Vbes, _) => 104,
        }
    }
}

/// The I/O area a STAT call with this 9-byte function (as the program has it) writes, for a
/// host that does not know the I/O area's length (0 for an undefined function).
pub fn stat_io_len(rt: crate::Runtime, function: &[u8]) -> usize {
    Func::parse(&rt.charset.decode(&function[..function.len().min(9)])).map_or(0, |f| f.min_len())
}

/// The counters STAT reports (see the module table).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PoolCounters {
    pub block_size: u64,
    pub buffers: u64,
    pub lookups: u64,
    pub hits: u64,
    pub misses: u64,
    pub alters: u64,
    pub inserts: u64,
    pub writes: u64,
    pub blocks_written: u64,
    pub new_blocks: u64,
    pub commits: u64,
}

impl PoolCounters {
    /// The counters of `sys` now.
    pub fn of(sys: &System) -> PoolCounters {
        let db0 = sys.db_at(0);
        let bs = db0.options().block_size.max(1) as u64;
        let (hits, misses) = db0.cache_stats();
        let mut c = PoolCounters { block_size: bs, buffers: db0.options().cache_bytes as u64 / bs, hits, misses, lookups: hits + misses, ..Default::default() };
        let (mut flushed, mut compacted) = (0u64, 0u64);
        for ix in 0..sys.db_count() {
            let s = sys.db_at(ix).stats;
            c.writes += s.flushes + s.compactions;
            c.commits += s.commits;
            flushed += s.bytes_flushed;
            compacted += s.bytes_compacted;
        }
        c.blocks_written = (flushed + compacted) / bs;
        c.new_blocks = flushed / bs;
        let snapshot = sys.stats.snapshot();
        for (k, n) in &snapshot.rows {
            let ok = n.statuses.get("  ").copied().unwrap_or(0);
            match k.func.as_str() {
                "ISRT" => {
                    c.alters += ok;
                    c.inserts += ok;
                }
                "REPL" | "DLET" => c.alters += ok,
                _ => {}
            }
        }
        c
    }
}

/// `LABEL value` pairs as one record of `len` bytes.
fn record(pairs: &[(&str, String)], len: usize) -> Vec<u8> {
    let mut s = pairs.iter().map(|(l, v)| if l.is_empty() { v.clone() } else { format!("{l} {v}") }).collect::<Vec<_>>().join("  ");
    s.truncate(len);
    let mut b = s.into_bytes();
    b.resize(len, b' ');
    b
}

fn n(v: u64) -> String {
    v.to_string()
}

impl Program {
    /// GSCD and GUR, which OliviaDB does not serve, get AD with the reason in
    /// [`Program::last_error`]. GSCD returns the addresses of the IMS system contents
    /// directory and the PST (Application Programming APIs, IMS 15.5, "GSCD call", p.39-40),
    /// control blocks OliviaDB does not have; AD is the status for a function "not supported"
    /// (Messages and Codes, Volume 4, IMS 15.5, "AD", p.137-138). GUR reads the IMS catalog
    /// database and is served through the AIB only (same manual, "GUR call", p.19-22): through a
    /// PCB it is AD, and through the AIB the library answers X'104'/X'248' (no PCB for the
    /// catalog), because OliviaDB has no IMS catalog database.
    pub(super) fn unserved_call(&mut self, f: &str) -> Status {
        self.last_error = Some(match f {
            "GSCD" => "GSCD: OliviaDB has no IMS system contents directory or PST to return".to_string(),
            _ => "GUR: OliviaDB has no IMS catalog database, and GUR is served through the AIB only".to_string(),
        });
        self.stat_pos = None;
        Status::AD
    }

    /// STAT on DB PCB `i` (see the module documentation).
    pub(super) fn stat(&mut self, sys: &System, i: usize, io: &mut [u8], function: Option<&[u8]>) -> Status {
        let full_function = self.pcbs[i].gsam.is_none() && self.pcb_store(i).is_some_and(|s| !matches!(s.dbd.access, Access::Dedb | Access::Msdb));
        if !full_function {
            return Status::AD;
        }
        let f = function.map(|f| self.rt.charset.decode(&f[..f.len().min(9)]));
        let Some(f) = f.as_deref().and_then(Func::parse) else {
            self.stat_pos = None;
            return Status::AC;
        };
        if io.len() < f.min_len() {
            self.stat_pos = None;
            self.last_error = Some(format!("STAT: the I/O area has {} bytes, the function needs {}", io.len(), f.min_len()));
            return Status::AO;
        }
        // Iterative types: the second call of a series returns the totals with GA (Application
        // Programming, IMS 15.5, "Retrieving database statistics: the STAT call", p.141, p.143, p.148).
        let totals = f.kind != Kind::Dbas && self.stat_pos == Some((i, f.kind));
        self.stat_pos = if f.kind == Kind::Dbas || totals { None } else { Some((i, f.kind)) };
        let c = PoolCounters::of(sys);
        let out = self.stat_output(f, &c, totals);
        io[..out.len()].copy_from_slice(&out);
        self.set_io_used(out.len());
        if totals { Status::GA } else { Status::OK }
    }

    fn stat_output(&self, f: Func, c: &PoolCounters, totals: bool) -> Vec<u8> {
        let rt = self.rt;
        let word = |v: u64| rt.fullword(v.min(i32::MAX as u64) as i32).to_vec();
        let bsiz = if totals { "ALL".to_string() } else { format!("{}K", c.block_size / 1024) };
        let text = |s: &str| rt.charset.encode(s.as_bytes());
        let words = |vals: &[u64], total: usize| -> Vec<u8> {
            let mut o = word(total as u64 - 1);
            for k in 0..total - 1 {
                o.extend(word(vals.get(k).copied().unwrap_or(0)));
            }
            o
        };
        let pool_bytes = c.buffers * c.block_size;
        match (f.kind, f.form) {
            (Kind::Dbas, b'U') => {
                let v = [c.lookups, c.hits, c.misses, c.alters, c.writes, c.blocks_written, c.new_blocks, 0, c.new_blocks, 0, c.commits, 0, 0, 0];
                words(&v, 18)
            }
            (Kind::Dbas, b'F') => {
                let r1 = record(
                    &[
                        ("BLOCK REQ", n(c.lookups)),
                        ("FOUND IN POOL", n(c.hits)),
                        ("READS ISSUED", n(c.misses)),
                        ("BUFF ALTS", n(c.alters)),
                        ("OSAM WRITES", n(c.writes)),
                        ("BLOCKS WRITTEN", n(c.blocks_written)),
                    ],
                    120,
                );
                let r2 = record(
                    &[
                        ("NEW BLOCKS", n(c.new_blocks)),
                        ("CHAIN WRITES", n(0)),
                        ("WRITTEN AS NEW", n(c.new_blocks)),
                        ("LOGICAL CYL FORMAT", n(0)),
                        ("PURGE REQ", n(c.commits)),
                    ],
                    120,
                );
                let r3 = record(&[("RELEASE REQ", n(0)), ("ERRORS", "0/0".into())], 120);
                text(&String::from_utf8([r1, r2, r3].concat()).unwrap())
            }
            (Kind::Dbas, _) => {
                let r1 = record(&[("DATA BASE BUFFER POOL: SIZE", n(pool_bytes))], 60);
                let r2 =
                    record(&[("REQ1", n(c.lookups)), ("REQ2", n(c.hits + c.new_blocks)), ("READ", n(c.misses)), ("WRITES", n(c.writes)), ("LCYL", n(0))], 60);
                let r3 = record(&[("PURG", n(c.commits)), ("OWNRR", n(0)), ("ERRORS", "0/0".into())], 60);
                text(&String::from_utf8([r1, r2, r3].concat()).unwrap())
            }
            (Kind::Dbes, b'U') => {
                // Words 2-19 the DBESF values (BSIZ, NBUFS, 14 counts, ERRORS as two words),
                // 20 POOLID, 21 the fix options (totals: the pool size), 22-30 extended.
                let mut o = word(if f.ext { 29 } else { 20 });
                o.extend(if totals { text("ALL ") } else { word(c.block_size) });
                for v in [c.buffers, c.lookups, c.new_blocks, c.alters, c.commits, c.hits, c.lookups, c.misses, 0, c.blocks_written, 0, 0, 0, 0, 0, 0, 0] {
                    o.extend(word(v));
                }
                o.extend(text("    "));
                o.extend(if totals { word(pool_bytes) } else { vec![0; 4] });
                if f.ext {
                    o.extend(std::iter::repeat_n(0u8, 36));
                }
                o
            }
            (Kind::Dbes, b'F') => {
                let head = if totals { format!("OSM={pool_bytes}") } else { "FIXOPT=N/N  POOLID:".to_string() };
                let mut recs = vec![
                    record(&[("", "BUFFER HANDLER OSAM STATISTICS".into()), ("", head)], 120),
                    record(&[("", "BSIZ NBUFS LOCATE-REQ NEW-BLOCKS ALTER-REQ PURGE-REQ FND-IN-POOL BUFRS-SRCH READ-REQS BUFSTL-WRT".into())], 120),
                    record(&[("", "PURGE-WRTS WT-BUSY-ID WT-BUSY-WR WT-BUSY-RD WT-RLSEOWN WT-NO-BFRS ERRORS".into())], 120),
                    record(
                        &[
                            ("", bsiz.clone()),
                            ("", n(c.buffers)),
                            ("", n(c.lookups)),
                            ("", n(c.new_blocks)),
                            ("", n(c.alters)),
                            ("", n(c.commits)),
                            ("", n(c.hits)),
                            ("", n(c.lookups)),
                            ("", n(c.misses)),
                            ("", n(0)),
                        ],
                        120,
                    ),
                    record(&[("", n(c.blocks_written)), ("", n(0)), ("", n(0)), ("", n(0)), ("", n(0)), ("", n(0)), ("", "0/0".into())], 120),
                ];
                if f.ext {
                    recs.push(record(&[("", "CF-READS EXPCTD-NF CFWRT-PRI CFWRT-CHG STGCLS-FULL XI-CNT VECTR-XI SB-SEQRD SB-ANTICIP".into())], 120));
                    recs.push(record(&[("", "0 0 0 0 0 0 0 0 0".into())], 120));
                }
                text(&String::from_utf8(recs.concat()).unwrap())
            }
            (Kind::Dbes, b'S') => {
                let recs = [
                    record(&[("DATA BASE BUFFER POOL: NSUBPL", n(1)), ("NBUFS", n(c.buffers))], 60),
                    record(&[("BLKREQ", n(c.lookups)), ("INPOOL", n(c.hits)), ("READS", n(c.misses))], 60),
                    record(&[("BUFALT", n(c.alters)), ("WRITES", n(c.writes)), ("BLKWRT", n(c.blocks_written))], 60),
                    record(&[("NEWBLK", n(c.new_blocks)), ("CHNWRT", n(0)), ("WRTNEW", n(c.new_blocks))], 60),
                    record(&[("LCYLFM", n(0)), ("PURGRQ", n(c.commits)), ("RLSERQ", n(0))], 60),
                    record(&[("FRCWRT", n(0)), ("ERRORS", "0/0".into())], 60),
                ];
                text(&String::from_utf8(recs.concat()).unwrap())
            }
            (Kind::Dbes, _) => {
                let head = if totals { format!("OSAM={pool_bytes}") } else { "FX=N/N".to_string() };
                let mut recs = vec![
                    record(&[("OSAM DB BUFFER POOL:ID", "    ".into()), ("BSIZE", bsiz.clone()), ("NBUF", n(c.buffers)), ("", head)], 60),
                    record(&[("LCTREQ", n(c.lookups)), ("NEWBLK", n(c.new_blocks)), ("ALTREQ", n(c.alters))], 60),
                    record(&[("PURGRQ", n(c.commits)), ("FNDIPL", n(c.hits)), ("BFSRCH", n(c.lookups))], 60),
                    record(&[("RDREQ", n(c.misses)), ("BFSTLW", n(0)), ("PURGWR", n(c.blocks_written))], 60),
                    record(&[("WBSYID", n(0)), ("WBSYWR", n(0)), ("WBSYRD", n(0))], 60),
                    record(&[("WRLSEO", n(0)), ("WNOBFR", n(0)), ("ERRORS", "0/0".into())], 60),
                ];
                if f.ext {
                    recs.push(record(&[("CFREAD", n(0)), ("CFEXPC", n(0)), ("CFWRPR", "0/0".into())], 60));
                    recs.push(record(&[("CFWRCH", n(0)), ("STGCLF", n(0)), ("XIINV", "0/0".into())], 60));
                    recs.push(record(&[("XICLCT", n(0)), ("SBSEQR", n(0)), ("SBANTR", "0/0".into())], 60));
                }
                text(&String::from_utf8(recs.concat()).unwrap())
            }
            (Kind::Vbas, b'U') => {
                let mut o = word(17);
                o.extend(if totals { text("ALL ") } else { word(c.block_size) });
                for v in [c.buffers, 0, c.lookups, 0, c.inserts, c.alters, c.writes, c.commits, c.lookups, 0, c.hits, c.misses, c.blocks_written, 0, 0, 0] {
                    o.extend(word(v));
                }
                o
            }
            (Kind::Vbas, b'F') => {
                let recs = [
                    record(&[("", "BUFFER HANDLER STATISTICS".into())], 120),
                    record(
                        &[
                            ("BSIZ", bsiz.clone()),
                            ("NBUF", n(c.buffers)),
                            ("RET RBA", n(0)),
                            ("RET KEY", n(c.lookups)),
                            ("ISRT ES", n(0)),
                            ("ISRT KS", n(c.inserts)),
                            ("BFR ALT", n(c.alters)),
                            ("BGWRT", n(c.writes)),
                            ("SYN PTS", n(c.commits)),
                        ],
                        120,
                    ),
                    record(
                        &[
                            ("VSAM STATISTICS POOLID:", "    ".into()),
                            ("GETS", n(c.lookups)),
                            ("SCHBFR", n(0)),
                            ("FOUND", n(c.hits)),
                            ("READS", n(c.misses)),
                            ("USR WTS", n(c.blocks_written)),
                            ("NUR WTS", n(0)),
                            ("ERRORS", "0/0".into()),
                        ],
                        120,
                    ),
                ];
                text(&String::from_utf8(recs.concat()).unwrap())
            }
            (Kind::Vbas, _) => {
                let recs = [
                    record(&[("DATA BASE BUFFER POOL: BSIZE", bsiz.clone()), ("POOLID", "    ".into()), ("Type", "D".into())], 60),
                    record(&[("RRBA", n(0)), ("RKEY", n(c.lookups)), ("BFALT", n(c.alters)), ("NREC", n(c.inserts)), ("SYN PTS", n(c.commits))], 60),
                    record(
                        &[("NMBUFS", n(c.buffers)), ("VRDS", n(c.misses)), ("FOUND", n(c.hits)), ("VWTS", n(c.blocks_written)), ("ERRORS", "0/0".into())],
                        60,
                    ),
                ];
                text(&String::from_utf8(recs.concat()).unwrap())
            }
            (Kind::Vbes, b'U') => {
                // Words 2-23 the VBESF values, 24 POOLID, 25 subpool type and fix options
                // (totals: 25 and 26 the virtual and hiperspace pool sizes).
                let mut o = word(if totals { 25 } else { 24 });
                o.extend(if totals { text("ALL ") } else { word(c.block_size) });
                for v in [
                    c.buffers,
                    0,
                    0,
                    c.lookups,
                    0,
                    c.inserts,
                    c.alters,
                    c.writes,
                    c.commits,
                    0,
                    0,
                    c.lookups,
                    0,
                    c.hits,
                    c.misses,
                    c.blocks_written,
                    0,
                    0,
                    0,
                    0,
                    0,
                ] {
                    o.extend(word(v));
                }
                o.extend(text("    "));
                if totals {
                    o.extend(word(pool_bytes));
                    o.extend(word(0));
                } else {
                    let mut t = text("D");
                    t.extend([0, 0, 0]);
                    o.extend(t);
                }
                o
            }
            (Kind::Vbes, b'F') => {
                let head = if totals { format!("VS={pool_bytes} HS=0") } else { "FIXOPT=N/N/N  POOLID:".to_string() };
                let recs = [
                    record(&[("", "BUFFER HANDLER STATISTICS/VSAM STATISTICS".into()), ("", head)], 120),
                    record(&[("", "BSIZ NBUFFRS HS-NBUF RETURN-RBA RETURN-KEY ESDS-INSRT KSDS-INSRT BUFFRS-ALT BKGRND-WRT SYNC-POINT ERRORS".into())], 120),
                    record(&[("", "VSAM-GETS SCHED-BUFR VSAM-FOUND VSAM-READS USER-WRITS VSAM-WRITS HSRDS-SUCC HSWRT-SUCC HSR/W-FAIL".into())], 120),
                    record(
                        &[
                            ("", bsiz.clone()),
                            ("", n(c.buffers)),
                            ("", n(0)),
                            ("", n(0)),
                            ("", n(c.lookups)),
                            ("", n(0)),
                            ("", n(c.inserts)),
                            ("", n(c.alters)),
                            ("", n(c.writes)),
                            ("", n(c.commits)),
                            ("", "0/0".into()),
                        ],
                        120,
                    ),
                    record(
                        &[
                            ("", n(c.lookups)),
                            ("", n(0)),
                            ("", n(c.hits)),
                            ("", n(c.misses)),
                            ("", n(c.blocks_written)),
                            ("", n(0)),
                            ("", n(0)),
                            ("", n(0)),
                            ("", "0/0".into()),
                        ],
                        120,
                    ),
                ];
                text(&String::from_utf8(recs.concat()).unwrap())
            }
            (Kind::Vbes, _) => {
                let recs = [
                    record(&[("VSAM DB BUFFER POOL:ID", "    ".into()), ("BSIZE", bsiz.clone()), ("TYPE", "D".into()), ("FX", "N/N/N".into())], 60),
                    record(&[("RRBA", n(0)), ("RKEY", n(c.lookups)), ("BFALT", n(c.alters))], 60),
                    record(&[("NREC", n(c.inserts)), ("SYNC PT", n(c.commits)), ("NBUFS", n(c.buffers))], 60),
                    record(&[("VRDS", n(c.misses)), ("FOUND", n(c.hits)), ("VWTS", n(c.blocks_written))], 60),
                    record(&[("HSR-S", n(0)), ("HSW-S", n(0)), ("HS NBUFS", n(0))], 60),
                    record(&[("HS-R/W-FAIL", "0/0".into()), ("ERRORS", "0/0".into())], 60),
                ];
                text(&String::from_utf8(recs.concat()).unwrap())
            }
        }
    }

    /// SNAP on DB PCB `i` (Application Programming APIs, IMS 15.5, "SNAP call", p.66-69): AD unless the PCB is a full-function DB PCB, AB
    /// without an I/O area; else blank, and a [`crate::system::Snap`] for the host. The I/O
    /// area's LL picks which parameters the program gave (X'16' all, X'12' destination and
    /// identification, X'10' destination, else none: Table 26); the others take the
    /// defaults LOG, NOTGIVEN and YYYN. OliviaDB writes no SNAP dump (the manual leaves its
    /// format to the operating system): the record holds the parameters and OliviaDB's text of the PCB's
    /// state and the pool counters.
    pub(super) fn snap(&mut self, sys: &mut System, i: usize, io: &[u8]) -> Status {
        let full_function = self.pcbs[i].gsam.is_none() && self.pcb_store(i).is_some_and(|s| !matches!(s.dbd.access, Access::Dedb | Access::Msdb));
        if !full_function {
            return Status::AD;
        }
        if io.len() < 2 {
            return Status::AB;
        }
        let ll = if self.rt.big_endian { u16::from_be_bytes([io[0], io[1]]) } else { u16::from_le_bytes([io[0], io[1]]) } as usize;
        let field = |from: usize, len: usize, given: bool, default: &str| -> String {
            if given && io.len() >= from + len {
                String::from_utf8_lossy(&self.rt.charset.decode(&io[from..from + len])).trim_end().to_string()
            } else {
                default.to_string()
            }
        };
        let (dest, id, opts) = (matches!(ll, 0x10 | 0x12 | 0x16), matches!(ll, 0x12 | 0x16), ll == 0x16);
        let mut destination = field(2, 8, dest, "LOG");
        if destination.is_empty() {
            destination = "LOG".into();
        }
        let ident = field(10, 8, id, "NOTGIVEN");
        let options = field(18, 4, opts, "YYYN");
        let p = &self.pcbs[i];
        let pos = p.cur.as_ref().map_or("none".to_string(), |k| k.iter().map(|b| format!("{b:02X}")).collect());
        let c = PoolCounters::of(sys);
        let text = format!(
            "SNAP {ident} PSB {} PCB {} DBD {} position {pos} pool lookups {} hits {} misses {} commits {}",
            self.psb.name,
            i + 1,
            p.def.dbd,
            c.lookups,
            c.hits,
            c.misses,
            c.commits
        );
        sys.record_snap(crate::system::Snap { psb: self.psb.name.clone(), pcb: i + 1, destination, id: ident, options, text });
        Status::OK
    }
}
