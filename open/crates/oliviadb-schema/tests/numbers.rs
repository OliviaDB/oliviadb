// SPDX-License-Identifier: Apache-2.0
//! Field numbers without writing them (spec/schema.md 4.22, OliviaDB/oliviadb#877). The expected
//! numbers follow the four steps and the refusals of that section.

use oliviadb_schema::canon::canonical;
use oliviadb_schema::ir::Schema;
use oliviadb_schema::numbers::{Lock, assign};
use oliviadb_schema::plan::plan;
use std::collections::{BTreeMap, HashMap, HashSet};

fn src(body: &str) -> String {
    format!("schema s version 1\naggregate A {{\n  key id: string(4)\n{body}}}\n")
}

fn load(body: &str) -> Schema {
    oliviadb_schema::load(&src(body)).unwrap_or_else(|d| panic!("{body}: {d:?}"))
}

/// Load `body` and settle it against a lock and a deployed schema.
fn settle(body: &str, lock: &Lock, deployed: Option<&Schema>) -> Result<Schema, String> {
    let mut sc = oliviadb_schema::load_with(&src(body), lock).map_err(|d| format!("{d:?}"))?;
    assign(&mut sc, lock, deployed, &|_| 0).map_err(|r| r.iter().map(|x| x.msg.clone()).collect::<Vec<_>>().join("; "))?;
    Ok(sc)
}

fn numbers(sc: &Schema) -> BTreeMap<String, u32> {
    sc.aggregates[0].root.all_fields().map(|f| (f.name.clone(), f.number)).collect()
}

fn want(n: &[(&str, u32)]) -> BTreeMap<String, u32> {
    n.iter().map(|(a, b)| (a.to_string(), *b)).collect()
}

/// What `apply` does: settle, plan, and record the plan's schema and the lock.
fn apply(body: &str, store: &mut Option<Schema>, lock: &mut Lock) -> Result<(), String> {
    let mut new = settle(body, lock, store.as_ref())?;
    new.version = store.as_ref().map_or(1, |s| s.version + 1);
    let empty = Schema { name: new.name.clone(), version: new.version - 1, aggregates: vec![], indexes: vec![], profiles: vec![], views: vec![] };
    let p = plan(store.as_ref().unwrap_or(&empty), &new);
    if p.breaking() {
        return Err(p.to_text());
    }
    *lock = Lock::updated(lock, &p.deployed, store.as_ref());
    // The store keeps the canonical JSON.
    *store = Some(oliviadb_schema::load(&canonical(&p.deployed)).unwrap());
    Ok(())
}

#[test]
fn written_and_unwritten_numbers() {
    assert_eq!(numbers(&load("  a: string(4)\n  b: int32 optional\n")), want(&[("a", 1), ("b", 2)]));
    assert_eq!(numbers(&load("  a: string(4)\n  7 b: int32\n  c: bool\n")), want(&[("a", 8), ("b", 7), ("c", 9)]));
    // The canonical JSON of a file without numbers is that of the file with them.
    assert_eq!(canonical(&load("  a: string(4)\n  b: int32 optional\n")), canonical(&load("  1 a: string(4)\n  2 b: int32 optional\n")));
    // Words of the grammar are names before a colon.
    assert_eq!(numbers(&load("  ref: string(4)\n  child: string(4)\n  optional: int32 optional\n  group: int32\n")).len(), 4);
}

#[test]
fn a_lock_keeps_numbers_over_add_remove_rename_and_reorder() {
    let (mut store, mut lock) = (None, Lock::default());
    apply("  a: string(4)\n  b: string(4) optional\n", &mut store, &mut lock).unwrap();
    apply("  new: int32 optional\n  b: string(4) optional\n  a: string(4)\n", &mut store, &mut lock).unwrap();
    assert_eq!(numbers(store.as_ref().unwrap()), want(&[("a", 1), ("b", 2), ("new", 3)]));
    apply("  new: int32 optional\n  full: string(4) renamed from a\n  removed b\n", &mut store, &mut lock).unwrap();
    assert_eq!(numbers(store.as_ref().unwrap()), want(&[("full", 1), ("new", 3)]));
    assert_eq!(store.as_ref().unwrap().aggregates[0].root.retired, vec![2]);
    assert_eq!(Lock::parse(&lock.text()).unwrap(), lock);
    assert!(lock.text().contains("  1 full was a\n  2 retired b\n  3 new\n"), "{}", lock.text());
    // A removed name that comes back is another field.
    apply("  new: int32 optional\n  full: string(4)\n  b: string(4) optional\n", &mut store, &mut lock).unwrap();
    assert_eq!(numbers(store.as_ref().unwrap())["b"], 4);
    // A written number that was retired, or that would exchange two fields' data, is refused.
    assert!(
        apply("  new: int32 optional\n  full: string(4)\n  2 z: string(4) optional\n  b: string(4) optional\n", &mut store, &mut lock)
            .unwrap_err()
            .contains("never used again")
    );
    let e = apply("  3 full: string(4)\n  new: int32 optional\n  b: string(4) optional\n", &mut store, &mut lock).unwrap_err();
    assert!(e.contains("A.full") && e.contains("exchange"), "{e}");
}

#[test]
fn a_rename_that_does_not_say_so_is_refused() {
    let (mut store, mut lock) = (None, Lock::default());
    apply("  name: string(4)\n  memo: string(4) optional\n", &mut store, &mut lock).unwrap();
    for (l, s) in [(lock.clone(), store.clone()), (Lock::default(), store.clone())] {
        let (mut s, mut l) = (s, l);
        let e = apply("  full_name: string(4) optional\n  memo: string(4) optional\n", &mut s, &mut l).unwrap_err();
        assert!(e.contains("full_name: string(4) renamed from name") && e.contains("removed name"), "{e}");
        apply("  full_name: string(4) optional\n  removed name\n  memo: string(4) optional\n", &mut s, &mut l).unwrap();
        assert_eq!(numbers(s.as_ref().unwrap())["full_name"], 3);
    }
    // A removal alone and an addition alone are what they were.
    apply("  name: string(4)\n", &mut store.clone(), &mut lock.clone()).unwrap();
    assert!(oliviadb_schema::load(&src("  a: string(4)\n  removed a\n")).is_err());
}

#[test]
fn renamed_from_stays_in_the_file_without_harm() {
    let (mut store, mut lock) = (None, Lock::default());
    apply("  a: string(4)\n", &mut store, &mut lock).unwrap();
    let renamed = "  b: string(4) renamed from a\n";
    apply(renamed, &mut store, &mut lock).unwrap();
    // On every later run, with and without the lock.
    for l in [lock.clone(), Lock::default()] {
        assert_eq!(numbers(&settle(renamed, &l, store.as_ref()).unwrap()), want(&[("b", 1)]));
    }
    // On a fresh store: nothing to rename.
    assert_eq!(numbers(&settle(renamed, &Lock::default(), None).unwrap()), want(&[("b", 1)]));
    // When a new field takes the old name later.
    let later = "  b: string(4) renamed from a\n  a: int32 optional\n";
    apply(later, &mut store, &mut lock).unwrap();
    apply(later, &mut store, &mut lock).unwrap();
    assert_eq!(numbers(store.as_ref().unwrap()), want(&[("b", 1), ("a", 2)]));
    for l in [lock.clone(), Lock::default()] {
        assert_eq!(numbers(&settle(later, &l, store.as_ref()).unwrap()), want(&[("b", 1), ("a", 2)]));
    }
    assert_eq!(numbers(&settle(later, &lock, None).unwrap()), want(&[("b", 1), ("a", 2)]));
}

#[test]
fn a_chain_of_renames_from_a_store_that_is_still_at_the_first_name() {
    let (mut old, mut lock) = (None, Lock::default());
    apply("  a: string(4)\n", &mut old, &mut lock).unwrap();
    let (mut dev, mut lock) = (old.clone(), lock);
    apply("  b: string(4) renamed from a\n", &mut dev, &mut lock).unwrap();
    apply("  c: string(4) renamed from b\n", &mut dev, &mut lock).unwrap();
    // With the lock, the history is known.
    let mut s = old.clone();
    apply("  c: string(4) renamed from b\n", &mut s, &mut lock.clone()).unwrap();
    assert_eq!(numbers(s.as_ref().unwrap()), want(&[("c", 1)]));
    // Without it, the file states each rename.
    assert!(apply("  c: string(4) renamed from b\n", &mut old.clone(), &mut Lock::default()).unwrap_err().contains("renamed from a"));
    let mut s = old.clone();
    apply("  c: string(4) renamed from b renamed from a\n", &mut s, &mut Lock::default()).unwrap();
    assert_eq!(numbers(s.as_ref().unwrap()), want(&[("c", 1)]));
}

#[test]
fn a_rename_onto_an_existing_field_is_refused() {
    let (mut store, mut lock) = (None, Lock::default());
    apply("  a: string(4)\n  b: string(4)\n", &mut store, &mut lock).unwrap();
    let e = apply("  b: string(4) renamed from a\n", &mut store, &mut lock).unwrap_err();
    assert!(e.contains("cannot take over a"), "{e}");
}

#[test]
fn two_places_that_numbered_differently_are_refused() {
    let (mut store, mut lock) = (None, Lock::default());
    apply("  a: string(4)\n  x: int32 optional\n", &mut store, &mut lock).unwrap();
    // A lock made elsewhere gave the same names other numbers.
    let other = Lock::parse("oliviadb-lock 1\nA\n  1 x\n  2 a\n").unwrap();
    let e = settle("  a: string(4)\n  x: int32 optional\n", &other, store.as_ref()).unwrap_err();
    assert!(e.contains("A.a") && e.contains("two places"), "{e}");
    assert!(Lock::parse("oliviadb-lock 1\nA\n<<<<<<< ours\n  3 y\n=======\n  3 z\n>>>>>>> theirs\n").unwrap_err().contains("merge conflict"));
    assert!(Lock::parse("oliviadb-lock 1\nA\n  3 y\n  3 z\n").unwrap_err().contains("twice"));
}

/// Random add, remove, rename and reorder, with and without the lock: a number never gets a second
/// meaning, and the same history gives the same numbers.
#[test]
fn random_edits_never_give_a_number_a_second_meaning() {
    for seed in 1..=300u64 {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut rnd = move |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n as u64) as usize
        };
        let locked = seed % 3 != 0;
        let (mut store, mut lock) = (None, Lock::default());
        let (mut store2, mut lock2) = (None, Lock::default());
        // (name, identity); every identity is one field's data.
        let mut fields: Vec<(String, usize)> = vec![("f0".into(), 0)];
        let (mut next, mut meaning) = (1usize, HashMap::<u32, usize>::new());
        for _ in 0..25 {
            let mut lines: Vec<String> = vec![];
            let mut renamed: HashMap<usize, String> = HashMap::new();
            match rnd(4) {
                0 => {
                    fields.push((format!("f{next}"), next));
                    next += 1;
                }
                1 if fields.len() > 1 => {
                    let (name, _) = fields.remove(rnd(fields.len()));
                    lines.push(format!("  removed {name}\n"));
                }
                2 => {
                    let i = rnd(fields.len());
                    renamed.insert(fields[i].1, fields[i].0.clone());
                    fields[i].0 = format!("f{next}");
                    next += 1;
                }
                _ => {
                    let (i, j) = (rnd(fields.len()), rnd(fields.len()));
                    fields.swap(i, j);
                }
            }
            for (name, id) in &fields {
                let r = renamed.get(id).map_or(String::new(), |o| format!(" renamed from {o}"));
                lines.push(format!("  {name}: int32 optional{r}\n"));
            }
            let body = lines.concat();
            if !locked {
                lock = Lock::default();
            }
            apply(&body, &mut store, &mut lock).unwrap_or_else(|e| panic!("seed {seed}: {body}: {e}"));
            apply(&body, &mut store2, &mut lock2).unwrap();
            if !locked {
                lock2 = Lock::default();
            }
            let root = &store.as_ref().unwrap().aggregates[0].root;
            let mut seen = HashSet::new();
            for (name, id) in &fields {
                let n = root.field(name).unwrap().number;
                assert!(seen.insert(n), "seed {seed}: number {n} twice in {body}");
                assert_eq!(*meaning.entry(n).or_insert(*id), *id, "seed {seed}: number {n} got a second meaning by {body}");
            }
            if locked {
                assert_eq!(numbers(store.as_ref().unwrap()), numbers(store2.as_ref().unwrap()), "seed {seed}");
                assert_eq!(lock.text(), lock2.text(), "seed {seed}");
            }
        }
    }
}
