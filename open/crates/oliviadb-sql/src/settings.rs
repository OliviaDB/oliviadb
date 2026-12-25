// SPDX-License-Identifier: Apache-2.0
//! The session's settings and its transaction block: `SET`, `RESET`, `BEGIN` and `START TRANSACTION` as PostgreSQL 16
//! documents them (SET, SET TRANSACTION, BEGIN and chapter 20 "Server Configuration"). A setting is honoured, refused,
//! or accepted without effect (docs/sql.md, "Settings"); one that protects something (read-only, isolation, a time
//! limit, row security) is never of the last kind.

use std::collections::HashMap;

use crate::exec::Session;

/// The transaction block of a session.
#[derive(Debug, Default)]
pub(crate) struct Txn {
    /// The block is READ ONLY.
    read_only: bool,
    /// The block has run a query: from now on it cannot become READ WRITE.
    queried: bool,
    /// Writes the block has made, and each savepoint with the writes made before it.
    writes: u64,
    savepoints: Vec<(String, u64)>,
    /// The settings at the start of the block, restored by a rollback.
    saved: HashMap<String, String>,
    /// What `SET LOCAL` changed, restored at the end of the block.
    locals: Vec<(String, Option<String>)>,
    /// The settings the connection was opened with: `RESET` returns to them.
    startup: HashMap<String, String>,
}

/// Settings that are not provided, but whose zero or `off` asks for nothing.
const TIMEOUTS: [&str; 4] = ["lock_timeout", "idle_in_transaction_session_timeout", "idle_session_timeout", "transaction_timeout"];

/// A boolean as PostgreSQL reads one (documentation 20.1.1 "Parameter Names and Values").
fn boolean(name: &str, v: &str) -> Result<bool, String> {
    let v = v.trim_matches('\'').to_ascii_lowercase();
    let is = |w: &str| !v.is_empty() && w.starts_with(&v);
    match v.as_str() {
        "on" | "1" => Ok(true),
        "of" | "off" | "0" => Ok(false),
        _ if is("true") || is("yes") => Ok(true),
        _ if is("false") || is("no") => Ok(false),
        _ => Err(format!("22023:parameter \"{name}\" requires a Boolean value")),
    }
}

/// A time in milliseconds: a number with an optional unit (20.1.1; the unit of these settings is `ms`).
fn millis(name: &str, v: &str) -> Result<u64, String> {
    let t = v.trim_matches('\'').trim();
    let at = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
    let (n, unit) = t.split_at(at);
    let bad = || format!("22023:invalid value for parameter \"{name}\": \"{v}\"");
    let n: u64 = n.parse().map_err(|_| bad())?;
    let ms = match unit.trim() {
        "" | "ms" => Some(n),
        "us" => Some(n.div_ceil(1000)),
        "s" => n.checked_mul(1000),
        "min" => n.checked_mul(60_000),
        "h" => n.checked_mul(3_600_000),
        "d" => n.checked_mul(86_400_000),
        _ => None,
    };
    ms.ok_or_else(bad)
}

/// Whether PostgreSQL 16 has a parameter of this name (a name with a dot is an extension's, and any is taken).
fn known(name: &str) -> bool {
    name.contains('.')
        || matches!(name, "all" | "role" | "session_authorization")
        || include_str!("pg_settings.txt").lines().any(|l| l.eq_ignore_ascii_case(name))
}

/// A name PostgreSQL has no parameter of is refused (42704, as PostgreSQL does).
fn unrecognized(name: &str) -> Result<(), String> {
    if known(&name.to_ascii_lowercase()) { Ok(()) } else { Err(format!("42704:unrecognized configuration parameter \"{name}\"")) }
}

/// The refusal of a setting that asks for what is not there.
fn not_provided(what: &str) -> String {
    format!("0A000:{what} is not provided by the SQL projection")
}

/// The refusal of a stronger isolation level. The reads of one transaction are not from one snapshot: each statement
/// reads the newest committed data.
pub(crate) const ISOLATION: &str = "0A000:REPEATABLE READ and SERIALIZABLE are not provided: each statement reads the newest committed data (READ COMMITTED)";

impl Session {
    /// Whether a new transaction is READ ONLY: a projection that takes no writes always is.
    pub(crate) fn default_read_only(&self) -> bool {
        !self.writes() || self.vars.get("default_transaction_read_only").is_some_and(|v| v == "on")
    }

    /// Whether the current transaction is READ ONLY.
    pub fn read_only(&self) -> bool {
        if self.in_txn { self.txn.read_only } else { self.default_read_only() }
    }

    pub(crate) fn wrote(&mut self) {
        self.txn.writes += 1;
    }

    /// `SAVEPOINT`, `RELEASE`, `ROLLBACK TO SAVEPOINT` (PostgreSQL 16 documentation, the pages of these commands).
    /// A part of a transaction cannot be undone, so going back to a savepoint is taken only where there is nothing
    /// to undo: no write since it, and in a failed block, whose writes are already backed out, none at all. Drivers
    /// and ORMs set savepoints around reads, which this serves.
    pub(crate) fn savepoint(&mut self, tag: &str, name: &str) -> Result<(), String> {
        if !self.in_txn {
            return match tag {
                "SAVEPOINT" => Ok(()),
                _ => Err(format!("25P01:{tag} SAVEPOINT can only be used in transaction blocks")),
            };
        }
        if tag == "SAVEPOINT" {
            self.txn.savepoints.push((name.to_string(), self.txn.writes));
            return Ok(());
        }
        let at = self.txn.savepoints.iter().rposition(|(n, _)| n == name).ok_or_else(|| format!("3B001:savepoint \"{name}\" does not exist"))?;
        if tag == "RELEASE" {
            self.txn.savepoints.truncate(at);
            return Ok(());
        }
        if self.txn.writes > self.txn.savepoints[at].1 || (self.failed && self.txn.writes > 0) {
            return Err("0A000:cannot roll back to the savepoint: the transaction has written, and a part of it cannot be undone".into());
        }
        self.txn.savepoints.truncate(at + 1);
        self.failed = false;
        Ok(())
    }

    /// Accepted without effect: the client is told.
    pub(crate) fn warn(&mut self, message: String) {
        self.warnings.push(("01000", message));
    }

    pub(crate) fn queried(&mut self) {
        self.txn.queried = true;
    }

    pub(crate) fn begin_block(&mut self, read_only: Option<bool>) {
        // BEGIN inside a block leaves it as it is (PostgreSQL 16, BEGIN).
        if self.in_txn {
            return;
        }
        self.txn.read_only = !self.writes() || read_only.unwrap_or_else(|| self.default_read_only());
        self.txn.queried = false;
        self.txn.writes = 0;
        self.txn.savepoints.clear();
        self.txn.saved = self.vars.clone();
        self.txn.locals.clear();
        self.in_txn = true;
    }

    /// The block ends: a rollback takes back what was set in it, a commit what `SET LOCAL` set.
    pub(crate) fn end_block(&mut self, commit: bool) {
        if !self.in_txn {
            return;
        }
        if commit {
            for (name, old) in std::mem::take(&mut self.txn.locals).into_iter().rev() {
                match old {
                    Some(v) => self.vars.insert(name, v),
                    None => self.vars.remove(&name),
                };
            }
        } else {
            self.vars = std::mem::take(&mut self.txn.saved);
        }
        self.in_txn = false;
    }

    /// What the connection was opened with: `RESET` goes back to it.
    pub(crate) fn keep_as_startup(&mut self) {
        self.txn.startup = self.vars.clone();
    }

    /// `SET LOCAL`: outside a block it has no effect (PostgreSQL 16, SET).
    pub(crate) fn set_local(&mut self, name: &str, value: Option<&str>) -> Result<(), String> {
        let n = name.to_ascii_lowercase();
        unrecognized(name)?;
        if !self.in_txn {
            return Ok(());
        }
        let keys: &[&str] = if n == "timezone" { &["timezone", "oliviadb.tz"] } else { &[] };
        let old: Vec<(String, Option<String>)> =
            keys.iter().map(|k| k.to_string()).chain(keys.is_empty().then(|| n.clone())).map(|k| (k.clone(), self.vars.get(&k).cloned())).collect();
        self.set(name, value)?;
        self.txn.locals.extend(old);
        Ok(())
    }

    /// `SET name TO value`, or `RESET name` (`value` none).
    pub(crate) fn set(&mut self, name: &str, value: Option<&str>) -> Result<(), String> {
        let n = name.to_ascii_lowercase();
        unrecognized(name)?;
        if n == "all" {
            self.vars = self.txn.startup.clone();
            return Ok(());
        }
        if n == "transaction_read_only" {
            let ro = match value {
                Some(v) => boolean(&n, v)?,
                None => self.default_read_only(),
            };
            if !ro && !self.writes() {
                return Err("25006:the SQL projection is read-only".into());
            }
            // Outside a block it lasts for this statement only.
            if self.in_txn {
                if !ro && self.txn.read_only && self.txn.queried {
                    return Err("25001:transaction read-write mode must be set before any query".into());
                }
                self.txn.read_only = ro;
            }
            return Ok(());
        }
        let Some(value) = value else {
            match self.txn.startup.get(&n) {
                Some(v) => self.vars.insert(n.clone(), v.clone()),
                None => self.vars.remove(&n),
            };
            if n == "timezone" {
                match self.txn.startup.get("oliviadb.tz") {
                    Some(v) => self.vars.insert("oliviadb.tz".into(), v.clone()),
                    None => self.vars.remove("oliviadb.tz"),
                };
            }
            return Ok(());
        };
        let v = value.trim_matches('\'');
        let lower = v.to_ascii_lowercase();
        let invalid = || format!("22023:invalid value for parameter \"{name}\": \"{v}\"");
        let mut stored = v.to_string();
        match n.as_str() {
            "oliviadb.as_of" => {
                let a = crate::exec::parse_as_of(value)?;
                self.version_of(&a, None)?;
                stored = value.to_string();
            }
            "default_transaction_read_only" => {
                let ro = boolean(&n, v)?;
                if !ro && !self.writes() {
                    return Err("25006:the SQL projection is read-only".into());
                }
                stored = if ro { "on".into() } else { "off".into() };
            }
            "transaction_isolation" | "default_transaction_isolation" => match lower.as_str() {
                "read committed" | "read uncommitted" => stored = lower.clone(),
                "serializable" | "repeatable read" => return Err(ISOLATION.into()),
                _ => return Err(invalid()),
            },
            "transaction_deferrable" | "default_transaction_deferrable" => {
                boolean(&n, v)?;
            }
            "statement_timeout" => stored = millis(&n, v)?.to_string(),
            t if TIMEOUTS.contains(&t) => {
                if millis(&n, v)? != 0 {
                    return Err(not_provided(&format!("{n} = {v}")));
                }
            }
            // The rows a profile hides stay hidden: `off` (which pg_dump sends) lifts nothing.
            "row_security" => {
                if !boolean(&n, v).unwrap_or(false) {
                    self.warn("row_security = off has no effect: a profile's row rules always filter".into());
                }
            }
            "role" => {
                if lower != "none" && v != self.user {
                    return Err("0A000:SET ROLE is not supported".into());
                }
            }
            "session_authorization" => return Err("0A000:SET SESSION AUTHORIZATION is not supported".into()),
            "datestyle" => {
                // A style, an order of the fields, or both (PostgreSQL 16 documentation, 8.5.2); the order only
                // says how input is read.
                for w in lower.split(',').map(str::trim) {
                    match w {
                        "iso" | "mdy" | "dmy" | "ymd" | "us" | "noneuro" | "euro" | "european" => {}
                        "sql" | "postgres" | "german" => return Err(not_provided(&format!("DateStyle {v} (dates are written in the ISO style)"))),
                        _ => return Err(invalid()),
                    }
                }
            }
            "standard_conforming_strings" => {
                if !boolean(&n, v)? {
                    return Err(not_provided("standard_conforming_strings = off (a backslash in a string is a character)"));
                }
            }
            "bytea_output" => match lower.as_str() {
                "hex" => {}
                "escape" => return Err(not_provided("bytea_output = escape")),
                _ => return Err(invalid()),
            },
            // PostgreSQL 16 documentation, 20.11.2 "Locale and Formatting" (TimeZone) and SET ("SET TIME ZONE"): a
            // name of the IANA database or an offset; anything else is 22023. Applied to what reads it.
            "timezone" => {
                let z = if v.starts_with(['+', '-']) { v.replace(' ', "") } else { v.to_string() };
                let z = crate::datetime::Zone::parse_setting(&z).ok_or_else(|| format!("22023:invalid value for parameter \"TimeZone\": \"{z}\""))?;
                self.vars.insert("oliviadb.tz".into(), z.key());
                stored = z.show();
            }
            // Only UTF8 is spoken; any other name of PostgreSQL's table is accepted (drivers set it at connect), an
            // unknown one is 22023 (documentation 24.3.1).
            "client_encoding" => {
                if !crate::encodings::known(v) {
                    return Err(format!("22023:invalid value for parameter \"client_encoding\": \"{v}\""));
                }
            }
            // The output styles other than postgres are not written: a client that sets one and parses by it would
            // misread every interval (20.11.2, IntervalStyle; docs/sql.md).
            "intervalstyle" if lower != "postgres" => {
                if ["sql_standard", "iso_8601", "postgres_verbose"].contains(&lower.as_str()) {
                    return Err(format!("0A000:IntervalStyle {v} is not supported by the SQL projection; intervals are written in the postgres style"));
                }
                return Err(format!("22023:invalid value for parameter \"IntervalStyle\": \"{v}\""));
            }
            _ => {}
        }
        self.vars.insert(n, stored);
        Ok(())
    }

    /// `SHOW` of a transaction's characteristics.
    pub(crate) fn show_read_only(&self, name: &str) -> Option<String> {
        let on = match name {
            "transaction_read_only" => self.read_only(),
            "default_transaction_read_only" => self.default_read_only(),
            _ => return None,
        };
        Some(if on { "on".into() } else { "off".into() })
    }
}
