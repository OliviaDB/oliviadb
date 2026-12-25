// SPDX-License-Identifier: Apache-2.0
//! The scenario of ../check_more.py on the Rust written from ../../more/.

use crate::log::logdb::{Cust, Line, Note, Visit};
use crate::log::psb::logcity::{Logcity, LogcityCustView};
use crate::log::psb::logupd::Logupd;
use crate::log::psb::logview::{Logview, LogviewCustView};
use crate::log::runtime::Error;
use oliviadb_dli::{Runtime, System};

pub fn run(system: &System) -> Result<(), Error> {
    let cust = |n: &str, c: &str| Cust { custno: n.into(), city: c.into() };
    let note = |t: &str| Note { notex: t.into() };
    let line = |n: &str, t: &str| Line { lineno: n.into(), linetx: t.into() };
    let visit = |t: &str| Visit { vdate: "20260101".into(), vtext: t.into() };
    let notes = |v: Vec<Note>| v.into_iter().map(|n| n.notex).collect::<Vec<_>>();
    let lines = |v: Vec<Line>| v.into_iter().map(|n| n.linetx).collect::<Vec<_>>();
    let visits = |v: Vec<Visit>| v.into_iter().map(|n| n.vtext).collect::<Vec<_>>();
    Logupd::run(system, Runtime::Ebcdic, |db| {
        db.cust().insert(&cust("C001", "BERLIN"))?;
        db.cust().insert(&cust("C002", "ROME"))?;
        db.note().insert("C001", &note("n0"))?;
        db.note().insert("C001", &note("n1"))?;
        assert_eq!(notes(db.note().list("C001", None)?), ["n0", "n1"]);
        db.line().insert("C001", 1, &line("01", "a"))?;
        db.line().insert("C001", 1, &line("02", "b"))?;
        assert_eq!(lines(db.line().list("C001", 1, None)?), ["a", "b"]);
        assert!(db.line().list("C001", 0, None)?.is_empty() && db.line().list("C001", 5, None)?.is_empty());
        assert_eq!(db.line().get("C001", 1, "02")?, Some(line("02", "b")));
        assert_eq!(db.line().get("C001", 0, "02")?, None);
        db.line().replace("C001", 1, &line("02", "B"))?;
        db.line().delete("C001", 1, "01")?;
        assert_eq!(lines(db.line().list("C001", 1, None)?), ["B"]);
        assert!(matches!(db.line().insert("C001", 7, &line("09", "z")), Err(Error::NotFound { .. })));
        db.visit().insert("C001", &visit("A"))?;
        db.visit().insert("C001", &visit("B"))?;
        assert_eq!(visits(db.visit().list("C001", None)?), ["A", "B"]);
        assert_eq!(db.visit().get("C001", 1)?, Some(visit("B")));
        assert_eq!(db.visit().get("C001", 2)?, None);
        db.visit().replace("C001", 1, &visit("B2"))?;
        db.visit().delete("C001", 0)?;
        assert_eq!(visits(db.visit().list("C001", None)?), ["B2"]);
        db.note().replace("C001", 0, &note("x0"))?;
        assert_eq!(notes(db.note().list("C001", None)?), ["x0", "n1"]);
        db.note().delete("C001", 0)?;
        assert_eq!(notes(db.note().list("C001", None)?), ["n1"]);
        assert_eq!(lines(db.line().list("C001", 0, None)?), ["B"]);
        Ok(())
    })?;
    let seen = |city: &str, custno: &str| LogviewCustView { city: city.into(), custno: custno.into() };
    Logview::run(system, Runtime::Ebcdic, |view| {
        assert_eq!(view.cust().get("C001")?, Some(seen("BERLIN", "C001")));
        view.cust().replace(&seen("PARIS", "C001"))?;
        view.cust().insert(&seen("OSLO", "C003"))
    })?;
    Logcity::run(system, Runtime::Ebcdic, |db| {
        let cities: Vec<String> = db.cust().list(None)?.into_iter().map(|c| c.city).collect();
        assert_eq!(cities, ["PARIS", "ROME", "OSLO"]);
        assert_eq!(db.cust().get("C002")?, Some(LogcityCustView { city: "ROME".into() }));
        Ok(())
    })?;
    Logupd::run(system, Runtime::Ebcdic, |db| {
        assert_eq!(db.cust().get("C001")?, Some(cust("C001", "PARIS")));
        assert_eq!(db.cust().get("C003")?, Some(cust("C003", "OSLO")));
        Ok(())
    })
}
