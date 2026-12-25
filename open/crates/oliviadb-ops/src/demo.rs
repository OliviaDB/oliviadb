// SPDX-License-Identifier: Apache-2.0
//! The demo database (`oliviadb demo`): a synthetic retail bank, generated from a seed. No
//! reference or customer data: names, tax ids and amounts are drawn from small invented
//! lists and a deterministic random source, so the same seed gives the same database.
//!
//! `BANKDB` (HIDAM): customers (`CUST`), their accounts (`ACCT`), the accounts'
//! transactions (`TXN`). Amounts are packed decimal in cents. The database is built the
//! way a replica is: as a change stream applied in source-time order, so that reads "as
//! of" a source time show the bank on that day:
//!
//! * day 0: each customer with their accounts, each account opened with a deposit;
//! * each later day: a few transactions per day on random open accounts (one unit of work
//!   each: the transaction inserted, the account's balance replaced), now and then an
//!   account closed after its balance was paid out.
//!
//! What holds by construction (the generator's model, checked by the tests from the
//! database read back): an account's `BALCENTS` is the sum of its transactions'
//! `AMTCENTS`, at every source time; a closed account has balance zero.
//!
//! Written to the output directory: `library/BANKDB.dbd` and `library/BANKPSB.psb` (a
//! DL/I PSB that reads everything), `psb/teller.psb` (an agent PSB: everything, the tax id
//! masked) and `psb/branch.psb` (one branch's customers, from the caller's `branch`
//! attribute), and the store `replica/`.

use oliviadb_core::rng::Rng;
use oliviadb_core::vfs::{OsVfs, UnsyncedOsVfs, Vfs};
use oliviadb_dli::capture::{Change, ChangeKind, ChangeSource, Unit};
use oliviadb_dli::ebcdic::to_ebcdic;
use oliviadb_dli::{Runtime, System};
use std::path::Path;
use std::sync::Arc;

pub const DBD: &str = "         DBD   NAME=BANKDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CUST,PARENT=0,BYTES=60
         FIELD NAME=(CUSTNO,SEQ,U),BYTES=8,START=1,TYPE=C
         FIELD NAME=NAME,BYTES=24,START=9,TYPE=C
         FIELD NAME=BRANCH,BYTES=6,START=33,TYPE=C
         FIELD NAME=TAXID,BYTES=9,START=39,TYPE=C
         FIELD NAME=SINCE,BYTES=8,START=48,TYPE=C
         FIELD NAME=SEGMENT,BYTES=5,START=56,TYPE=C
         SEGM  NAME=ACCT,PARENT=CUST,BYTES=32
         FIELD NAME=(ACCTNO,SEQ,U),BYTES=10,START=1,TYPE=C
         FIELD NAME=KIND,BYTES=3,START=11,TYPE=C
         FIELD NAME=STATUS,BYTES=1,START=14,TYPE=C
         FIELD NAME=BALCENTS,BYTES=8,START=15,TYPE=P
         FIELD NAME=OPENED,BYTES=8,START=23,TYPE=C
         SEGM  NAME=TXN,PARENT=ACCT,BYTES=48
         FIELD NAME=(TXNNO,SEQ,U),BYTES=12,START=1,TYPE=C
         FIELD NAME=AMTCENTS,BYTES=6,START=13,TYPE=P
         FIELD NAME=CODE,BYTES=3,START=19,TYPE=C
         FIELD NAME=MEMO,BYTES=26,START=22,TYPE=C
         DBDGEN
         FINISH
         END
";

pub const PSB: &str = "         PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT=G,KEYLEN=30
         SENSEG NAME=CUST,PARENT=0
         SENSEG NAME=ACCT,PARENT=CUST
         SENSEG NAME=TXN,PARENT=ACCT
         PSBGEN LANG=COBOL,PSBNAME=BANKPSB
         END
";

/// Everything, the tax id masked.
pub const TELLER: &str = "         PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT=G,KEYLEN=30
         SENSEG NAME=CUST,PARENT=0
         SENSEG NAME=ACCT,PARENT=CUST
         SENSEG NAME=TXN,PARENT=ACCT
         PSBGEN LANG=COBOL,PSBNAME=TELLER
         ROWS  DBDNAME=BANKDB,ALL=YES
         MASK  DBDNAME=BANKDB,SEGMENT=CUST,FIELD=TAXID,HOW=REDACT
         END
";

/// The customers of the caller's branch (user attribute `branch`), without tax ids.
pub fn branch_psb() -> String {
    format!(
        "         PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT=G,KEYLEN=30
         SENSEG NAME=CUST,PARENT=0
         SENFLD NAME=CUSTNO,START=1
         SENFLD NAME=NAME,START=9
         SENFLD NAME=BRANCH,START=33
         SENSEG NAME=ACCT,PARENT=CUST
         SENSEG NAME=TXN,PARENT=ACCT
         PSBGEN LANG=COBOL,PSBNAME=BRANCH
{:<71}X
               VALUE=$USER.BRANCH
         END
",
        "         ROWS  DBDNAME=BANKDB,SEGMENT=CUST,FIELD=BRANCH,OP=EQ,"
    )
}

/// The branches customers belong to.
pub const BRANCHES: [&str; 4] = ["NORTH", "SOUTH", "EAST", "WEST"];

const FIRST: [&str; 16] =
    ["ALVA", "BRENN", "CORA", "DALEN", "EVIA", "FARO", "GILDA", "HOLT", "IRIS", "JORAN", "KESTA", "LIOR", "MAREN", "NILO", "ORLA", "PERRIN"];
const LAST: [&str; 16] = [
    "ASHWORTH", "BRAMLEY", "CALDER", "DUNMORE", "ELSWICK", "FENWAY", "GARROD", "HALLAM", "INGLEBY", "JARROW", "KILBRIDE", "LANGDON", "MERRICK", "NORTHAM",
    "OAKES", "PELHAM",
];
const MEMO: [(&str, &str); 6] =
    [("PAY", "SALARY"), ("PAY", "GROCERIES"), ("WDR", "CASH WITHDRAWAL"), ("PAY", "UTILITY BILL"), ("DEP", "TRANSFER IN"), ("FEE", "MONTHLY FEE")];

/// Source time of the first day, 2026-01-01T00:00:00Z (milliseconds since 1970).
pub const DAY0_MS: u64 = 1_767_225_600_000;
pub const DAY_MS: u64 = 86_400_000;

/// The largest bank: the change stream is made in memory before it is applied.
pub const MAX_CUSTOMERS: u32 = 100_000;

/// What to generate.
#[derive(Debug, Clone, Copy)]
pub struct DemoSpec {
    pub customers: u32,
    /// Days of transactions after day 0 (at most 364: the year 2026).
    pub days: u32,
    pub seed: u64,
}

impl Default for DemoSpec {
    fn default() -> DemoSpec {
        DemoSpec { customers: 200, days: 60, seed: 1 }
    }
}

/// `YYYYMMDD` of day `d` of 2026 (0-based).
pub fn date(d: u32) -> String {
    let months = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut left = d;
    for (m, len) in months.iter().enumerate() {
        if left < *len {
            return format!("2026{:02}{:02}", m + 1, left + 1);
        }
        left -= len;
    }
    format!("2026{:02}{:02}", 12, 31)
}

/// The part of a day that units of work of that day are spread over (milliseconds). Every
/// unit must be later than the one before it: the replica takes one that is not for a
/// unit applied already. A day starts at 08:00, so the spread stays under 16 hours.
const DAY_SPREAD_MS: u64 = 55_000_000;

/// From this many customers on, a day can hold more transactions than four decimal digits
/// number.
const WIDE_SEQ_CUSTOMERS: u32 = 36_000;

/// `TXNNO`: the date, then the number of the transaction in the day in four characters.
/// Decimal for a small bank. For a large one base 36 with the letters before the digits,
/// which is how EBCDIC orders them, so that the keys ascend with the number.
fn txn_no(day: u32, seq: u32, customers: u32) -> String {
    if customers < WIDE_SEQ_CUSTOMERS {
        return format!("{}{seq:04}", date(day));
    }
    const DIGITS: &[u8; 36] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let tail: String = [36 * 36 * 36, 36 * 36, 36, 1].iter().map(|w| DIGITS[(seq / w % 36) as usize] as char).collect();
    format!("{}{tail}", date(day))
}

/// Packed decimal of `v` in `n` bytes (sign C or D).
pub fn packed(v: i64, n: usize) -> Vec<u8> {
    let digits: Vec<u8> = format!("{:0w$}", v.unsigned_abs(), w = 2 * n - 1).bytes().map(|b| b - b'0').collect();
    let mut out = vec![0u8; n];
    for (i, d) in digits.iter().enumerate() {
        out[i / 2] |= if i % 2 == 0 { d << 4 } else { *d };
    }
    out[n - 1] |= if v < 0 { 0x0D } else { 0x0C };
    out
}

fn text(s: &str, n: usize) -> Vec<u8> {
    to_ebcdic(format!("{s:<n$}").as_bytes())
}

struct Acct {
    cust: String,
    no: String,
    kind: &'static str,
    open: bool,
    bal: i64,
    opened: String,
}

impl Acct {
    fn data(&self) -> Vec<u8> {
        let mut d = text(&self.no, 10);
        d.extend(text(self.kind, 3));
        d.extend(text(if self.open { "O" } else { "C" }, 1));
        d.extend(packed(self.bal, 8));
        d.extend(text(&self.opened, 8));
        d.extend(text("", 2));
        d
    }
    fn ckey(&self) -> Vec<u8> {
        let mut k = text(&self.cust, 8);
        k.extend(text(&self.no, 10));
        k
    }
}

fn change(segment: &str, kind: ChangeKind, ckey: Vec<u8>, data: Vec<u8>, time: u64) -> Change {
    Change { dbd: "BANKDB".into(), segment: segment.into(), kind, ckey, data, before: None, time }
}

/// The change stream of the demo bank, in source-time order.
pub fn units(spec: DemoSpec) -> Vec<Unit> {
    let mut rng = Rng::new(spec.seed);
    let mut out = vec![];
    let mut accts: Vec<Acct> = vec![];
    let mut seq_of_day: u32 = 0;
    let txn = |a: &mut Acct, day: u32, seq: &mut u32, amt: i64, code: &str, memo: &str, time: u64| -> Vec<Change> {
        *seq += 1;
        a.bal += amt;
        let no = txn_no(day, *seq, spec.customers);
        let mut d = text(&no, 12);
        d.extend(packed(amt, 6));
        d.extend(text(code, 3));
        d.extend(text(memo, 27));
        let mut k = a.ckey();
        k.extend(text(&no, 12));
        vec![change("TXN", ChangeKind::Insert, k, d, time)]
    };
    // Day 0: customers and their accounts.
    let mut time = DAY0_MS + 8 * 3_600_000;
    let day0_step = (DAY_SPREAD_MS / spec.customers.max(1) as u64).clamp(1, 1000);
    let per_day = (spec.customers / 4).max(1);
    let step = (DAY_SPREAD_MS / per_day as u64).clamp(1, 60_000);
    for c in 0..spec.customers {
        let cust = format!("C{:07}", c + 1);
        let name = format!("{} {}", FIRST[rng.below(16) as usize], LAST[rng.below(16) as usize]);
        let branch = BRANCHES[rng.below(4) as usize];
        let tax = format!("9{:08}", rng.below(100_000_000));
        let since = format!("{}", 1990 + rng.below(36));
        let seg = if rng.chance(1, 5) { "PRIV" } else { "RETL" };
        let mut d = text(&cust, 8);
        d.extend(text(&name, 24));
        d.extend(text(branch, 6));
        d.extend(text(&tax, 9));
        d.extend(text(&format!("{since}0101"), 8));
        d.extend(text(seg, 5));
        time += day0_step;
        let mut changes = vec![change("CUST", ChangeKind::Insert, text(&cust, 8), d, time)];
        for k in 0..1 + rng.below(3) {
            let kind = ["CHK", "SAV", "CRD"][k as usize];
            let mut a = Acct { cust: cust.clone(), no: format!("A{}{:02}", &cust[1..], k + 1), kind, open: true, bal: 0, opened: date(0) };
            let first = 10_000 + rng.below(500_000) as i64;
            let t = txn(&mut a, 0, &mut seq_of_day, first, "DEP", "OPENING DEPOSIT", time);
            changes.push(change("ACCT", ChangeKind::Insert, a.ckey(), a.data(), time));
            changes.extend(t);
            accts.push(a);
        }
        out.push(Unit { time, changes });
    }
    // Later days: transactions; now and then an account is paid out and closed.
    for day in 1..=spec.days.min(364) {
        let mut seq = 0;
        let mut time = DAY0_MS + day as u64 * DAY_MS + 8 * 3_600_000;
        for _ in 0..per_day {
            let i = rng.below(accts.len() as u64) as usize;
            if !accts[i].open {
                continue;
            }
            time += 1 + rng.below(step);
            let a = &mut accts[i];
            let (code, memo) = MEMO[rng.below(MEMO.len() as u64) as usize];
            let amt = match code {
                "DEP" => 1_000 + rng.below(200_000) as i64,
                "FEE" => -(500.min(a.bal)),
                _ => -((100 + rng.below(50_000) as i64).min(a.bal)),
            };
            if amt == 0 {
                continue;
            }
            let mut changes = txn(a, day, &mut seq, amt, code, memo, time);
            if code != "DEP" && rng.chance(1, 40) && a.bal > 0 {
                let rest = -a.bal;
                time += 1;
                changes.extend(txn(a, day, &mut seq, rest, "WDR", "CLOSING PAYOUT", time));
                a.open = false;
            }
            changes.push(change("ACCT", ChangeKind::Replace, a.ckey(), a.data(), time));
            out.push(Unit { time, changes });
        }
    }
    out
}

struct All(Option<Vec<Unit>>);

impl ChangeSource for All {
    fn units(&mut self) -> oliviadb_dli::system::Result<Vec<Unit>> {
        Ok(self.0.take().unwrap_or_default())
    }
}

/// The directory in the output one where the replica is made, before it is renamed to `replica`.
const PARTIAL: &str = ".replica.partial";

/// Write the demo into `out` (which must not hold a store yet): library, agent PSBs and
/// the replica. Returns (units, segment changes) applied.
///
/// The replica is made in a directory of its own without a sync per unit of work, synced
/// once when it is whole and then renamed to `replica`: a generation stopped in the middle
/// leaves no `replica`, and the next one starts over.
pub fn generate(out: &Path, spec: DemoSpec) -> Result<(u64, u64), String> {
    generate_on(UnsyncedOsVfs::arc(), OsVfs::arc(), out, spec)
}

/// [`generate`] through the given file systems: `build` for the store while it is made,
/// `disk` for what makes it durable.
#[doc(hidden)]
pub fn generate_on(build: Arc<dyn Vfs>, disk: Arc<dyn Vfs>, out: &Path, spec: DemoSpec) -> Result<(u64, u64), String> {
    let io = |e: std::io::Error| e.to_string();
    let engine = |e: oliviadb_core::Error| e.to_string();
    let lib = out.join("library");
    let psb = out.join("psb");
    let replica = out.join("replica");
    let partial = out.join(PARTIAL);
    if out.exists() && !out.is_dir() {
        return Err(format!("{}: not a directory; --out of `demo` names a directory", out.display()));
    }
    if replica.exists() {
        return Err(format!("{}: a store is there already", replica.display()));
    }
    let files = [
        (lib.join("BANKDB.dbd"), DBD.to_string()),
        (lib.join("BANKPSB.psb"), PSB.to_string()),
        (psb.join("teller.psb"), TELLER.to_string()),
        (psb.join("branch.psb"), branch_psb()),
    ];
    // A file of one of these names that is not what `demo` writes is the user's own.
    for (path, text) in &files {
        if path.symlink_metadata().is_ok() && std::fs::read(path).map_err(io)? != text.as_bytes() {
            return Err(format!("{}: a file of yours that the demo would overwrite; nothing was changed", path.display()));
        }
    }
    std::fs::create_dir_all(&lib).map_err(io)?;
    std::fs::create_dir_all(&psb).map_err(io)?;
    for (path, text) in &files {
        std::fs::write(path, text).map_err(io)?;
    }
    if partial.symlink_metadata().is_ok() {
        // Only a store that a stopped generation left: its directory has the store's lock file,
        // or nothing yet. Anything else under the name is the user's own.
        let left = partial.symlink_metadata().is_ok_and(|m| m.is_dir())
            && (partial.join(oliviadb_core::vfs::LOCK_FILE).symlink_metadata().is_ok_and(|m| m.is_file())
                || std::fs::read_dir(&partial).map_err(io)?.next().is_none());
        if !left {
            return Err(format!("{}: not what a stopped `demo` leaves; nothing in it was removed", partial.display()));
        }
        // Left by a generation that was stopped. One that still runs holds it: refused.
        drop(disk.lock_store(path_str(&partial)?).map_err(engine)?);
        std::fs::remove_dir_all(&partial).map_err(io)?;
    }
    let options = oliviadb_core::Options { sync: false, ..Default::default() };
    let mut sys = System::open(build, path_str(&partial)?, options).map_err(|e| e.to_string())?;
    sys.load_library(&lib).map_err(|e| e.to_string())?;
    let r = sys.apply_changes(&mut All(Some(units(spec))), Runtime::EBCDIC).map_err(|e| e.to_string())?;
    if r.mismatches > 0 || r.skipped > 0 {
        return Err(format!("{} changes did not match the database and {} units of work were skipped", r.mismatches, r.skipped));
    }
    drop(sys);
    for (path, _) in &files {
        disk.open(path_str(path)?).and_then(|mut f| f.sync()).map_err(engine)?;
    }
    disk.sync_dir(path_str(&lib)?).map_err(engine)?;
    disk.sync_dir(path_str(&psb)?).map_err(engine)?;
    sync_tree(disk.as_ref(), &partial)?;
    disk.rename(path_str(&partial)?, path_str(&replica)?).map_err(engine)?;
    oliviadb_core::vfs::sync_ancestors(disk.as_ref(), path_str(&replica)?).map_err(engine)?;
    Ok((r.units as u64, r.changes as u64))
}

fn path_str(p: &Path) -> Result<&str, String> {
    p.to_str().ok_or_else(|| "path not UTF-8".to_string())
}

/// Sync every file under `dir`, then the directories that name them.
fn sync_tree(disk: &dyn Vfs, dir: &Path) -> Result<(), String> {
    for e in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
        let e = e.map_err(|e| e.to_string())?;
        let path = e.path();
        if e.file_type().map_err(|e| e.to_string())?.is_dir() {
            sync_tree(disk, &path)?;
        } else {
            disk.open(path_str(&path)?).and_then(|mut f| f.sync()).map_err(|e| e.to_string())?;
        }
    }
    disk.sync_dir(path_str(dir)?).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_packed() {
        assert_eq!(date(0), "20260101");
        assert_eq!(date(31), "20260201");
        assert_eq!(date(59), "20260301");
        assert_eq!(date(364), "20261231");
        // Packed decimal: digits in nibbles, sign C (+) or D (-) in the last nibble.
        assert_eq!(packed(12345, 3), vec![0x12, 0x34, 0x5C]);
        assert_eq!(packed(-7, 2), vec![0x00, 0x7D]);
    }
}
