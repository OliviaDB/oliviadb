// SPDX-License-Identifier: Apache-2.0
//! The native typed-node API: trees of node types whose keys are format-2 typed parts
//! (`spec/path-keys.md`, "Format 2"), stored under a namespace prefix in one OliviaDB tree.
//! A node is addressed by its path (type name and key values per level, root first); its
//! data is bytes (described by a layout of the registry, `spec/schema.md` 4). Reads and
//! writes go through a [`Txn`], so they see the transaction's own writes, commit
//! atomically, and read "as of" a version with `Txn::new(version)`.
//!
//! Only node types with unique keys are served here (duplicates and unkeyed types, which
//! need ordinals, are refused for now); every node type must be format 2.

use crate::db::Db;
use crate::error::{Error, Result};
use crate::pathkey::{self, Comp};
use crate::schema::{Schema, Twins};
use crate::txn::Txn;
use crate::typedkey::KeyValue;

/// One level of a path: a node type (by name) and its key values.
pub type Step<'a> = (&'a str, Vec<KeyValue>);

/// Which children to read: the first key parts equal to `prefix` (empty: all), after the
/// child whose key is `after`, at most `limit`.
#[derive(Debug, Clone, Copy)]
pub struct Select<'a> {
    pub prefix: &'a [KeyValue],
    pub after: Option<&'a [KeyValue]>,
    pub limit: usize,
}

impl Select<'_> {
    /// Every child, up to `limit`.
    pub fn all(limit: usize) -> Select<'static> {
        Select { prefix: &[], after: None, limit }
    }
}

/// A node read back: its path and its data.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeRec {
    pub path: Vec<(String, Vec<KeyValue>)>,
    pub data: Vec<u8>,
}

/// What a commit did to a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeOp {
    Insert,
    Replace,
    Delete,
}

/// One node changed by one commit, from the tree's change journal ([`crate::journal`]).
#[derive(Debug, Clone, PartialEq)]
pub struct TypedChange {
    pub version: u64,
    pub path: Vec<(String, Vec<KeyValue>)>,
    pub op: ChangeOp,
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
}

pub struct TypedTree {
    schema: Schema,
    ns: Vec<u8>,
}

fn bad<T>(what: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(format!("typed tree: {}", what.into())))
}

impl TypedTree {
    /// A tree of `schema`'s types under the key prefix `ns`. Every type must be format 2
    /// with a unique key.
    pub fn new(schema: Schema, ns: &[u8]) -> Result<TypedTree> {
        for t in &schema.types {
            if t.parts.is_empty() || t.twins != Twins::UniqueKey || t.bucket_len != 0 {
                return bad(format!("{}: node types here have typed (format 2) unique keys and no bucket", t.name));
            }
        }
        Ok(TypedTree { schema, ns: ns.to_vec() })
    }

    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// The stored key of a path, checked against the schema (each type the child of the
    /// previous one, the first a root).
    pub fn key(&self, path: &[Step]) -> Result<Vec<u8>> {
        let mut k = self.ns.clone();
        let mut parent = None;
        for (name, vals) in path {
            let Some(ty) = self.schema.by_name(name) else { return bad(format!("no node type {name}")) };
            if self.schema.types[ty].parent != parent {
                return bad(format!("{name} is not a child of the previous level"));
            }
            pathkey::push_typed(&self.schema, &mut k, ty, &[], vals, &[])?;
            parent = Some(ty);
        }
        if path.is_empty() {
            return bad("an empty path");
        }
        Ok(k)
    }

    /// The path of a stored key.
    pub fn path_of(&self, key: &[u8]) -> Result<Vec<(String, Vec<KeyValue>)>> {
        let body = key.strip_prefix(self.ns.as_slice()).ok_or_else(|| Error::Invalid("typed tree: a key outside the namespace".into()))?;
        let mut comps: Vec<Comp> = vec![];
        pathkey::split(&self.schema, body, &mut comps)?;
        comps.iter().map(|c| Ok((self.schema.types[c.ty].name.clone(), pathkey::typed_key(&self.schema, body, c)?))).collect()
    }

    /// The changes to this tree's nodes by commits after version `after`, read from the
    /// change journal kept under `journal` ([`Db::set_change_journal`]): whole commits, in
    /// version order, until at least `limit` changes, and the version reached (the
    /// position to resume after). Keys of other trees in the same commits are skipped; a
    /// write that left a node as it was is not a change. Each node's data before and
    /// after is read from the tree's versions, so a position older than the versions kept
    /// is refused.
    pub fn changes(&self, db: &Db, journal: &[u8], after: u64, limit: usize) -> Result<(Vec<TypedChange>, u64)> {
        let mut out = vec![];
        let mut reached = after;
        let upto = db.last_ts();
        let mut from = after;
        loop {
            let es = crate::journal::entries(db, journal, from, upto, 64)?;
            if es.is_empty() {
                return Ok((out, reached));
            }
            for e in es {
                for k in e.keys.iter().filter(|k| k.starts_with(&self.ns)) {
                    let (b, a) = crate::journal::before_after(db, k, e.version)?;
                    let op = match (&b, &a) {
                        (None, Some(_)) => ChangeOp::Insert,
                        (Some(_), None) => ChangeOp::Delete,
                        (Some(x), Some(y)) if x != y => ChangeOp::Replace,
                        _ => continue,
                    };
                    out.push(TypedChange { version: e.version, path: self.path_of(k)?, op, before: b, after: a });
                }
                reached = e.version;
                from = e.version;
                if out.len() >= limit.max(1) {
                    return Ok((out, reached));
                }
            }
        }
    }

    /// Write a node's data (its parent must exist).
    pub fn put(&self, txn: &mut Txn, db: &Db, path: &[Step], data: &[u8]) -> Result<()> {
        let k = self.key(path)?;
        if path.len() > 1 && txn.get(db, &self.key(&path[..path.len() - 1])?)?.is_none() {
            return bad("the parent does not exist");
        }
        txn.put(&k, data);
        Ok(())
    }

    /// Insert a node that must not exist yet.
    pub fn insert(&self, txn: &mut Txn, db: &Db, path: &[Step], data: &[u8]) -> Result<()> {
        if txn.get(db, &self.key(path)?)?.is_some() {
            return bad("the node exists");
        }
        self.put(txn, db, path, data)
    }

    pub fn get(&self, txn: &Txn, db: &Db, path: &[Step]) -> Result<Option<Vec<u8>>> {
        txn.get(db, &self.key(path)?)
    }

    /// Delete a node and its subtree: the number of nodes deleted.
    pub fn delete(&self, txn: &mut Txn, db: &Db, path: &[Step]) -> Result<u64> {
        let k = self.key(path)?;
        let mut keys = vec![];
        {
            let mut it = txn.iter(db);
            it.seek(&k)?;
            while it.valid() && it.key().starts_with(&k) {
                keys.push(it.key().to_vec());
                it.next()?;
            }
        }
        for key in &keys {
            txn.delete(key);
        }
        Ok(keys.len() as u64)
    }

    /// The children of type `ty` under `parent` (empty: the roots) in key order, as `sel`
    /// selects them.
    pub fn children(&self, txn: &Txn, db: &Db, parent: &[Step], ty: &str, sel: Select) -> Result<Vec<NodeRec>> {
        let Select { prefix, after, limit } = sel;
        let Some(t) = self.schema.by_name(ty) else { return bad(format!("no node type {ty}")) };
        let mut base = if parent.is_empty() { self.ns.clone() } else { self.key(parent)? };
        let pty = if parent.is_empty() { None } else { self.schema.by_name(parent.last().unwrap().0) };
        if self.schema.types[t].parent != pty {
            return bad(format!("{ty} is not a child type of the parent"));
        }
        let parts = &self.schema.types[t].parts;
        if prefix.len() > parts.len() || after.is_some_and(|a| a.len() != parts.len()) {
            return bad("too many key values");
        }
        base.extend_from_slice(&self.schema.types[t].code.to_be_bytes());
        for (p, v) in parts.iter().zip(prefix) {
            crate::typedkey::encode(&mut base, p, v)?;
        }
        let level = parent.len() + 1;
        let mut it = txn.iter(db);
        match after {
            Some(a) => {
                let mut k = if parent.is_empty() { self.ns.clone() } else { self.key(parent)? };
                pathkey::push_typed(&self.schema, &mut k, t, &[], a, &[])?;
                // Past that child and its subtree.
                match pathkey::prefix_successor(&k) {
                    Some(s) => it.seek(&s)?,
                    None => return Ok(vec![]),
                }
            }
            None => it.seek(&base)?,
        }
        let mut out = vec![];
        let mut comps: Vec<Comp> = vec![];
        while it.valid() && it.key().starts_with(&base) && out.len() < limit {
            let key = it.key().to_vec();
            pathkey::split(&self.schema, &key[self.ns.len()..], &mut comps)?;
            if comps.len() == level {
                out.push(NodeRec { path: self.path_of(&key)?, data: it.value().to_vec() });
                // Skip the child's subtree.
                match pathkey::prefix_successor(&key) {
                    Some(s) => it.seek(&s)?,
                    None => break,
                }
            } else {
                it.next()?;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Options;
    use crate::clock::ManualClock;
    use crate::schema::TypeDecl;
    use crate::sim::SimVfs;
    use crate::typedkey::{Collation, KeyPart, KeyValue as V, PartType};
    use std::sync::Arc;

    fn tree() -> TypedTree {
        let d = |n: &str, p: Option<usize>| TypeDecl { name: n.into(), parent: p, bucket_len: 0, key_len: 0, twins: Twins::UniqueKey };
        let mut s = Schema::new(vec![d("Customer", None), d("Account", Some(0)), d("Txn", Some(1))]).unwrap();
        s.set_key_parts(0, vec![KeyPart::asc(PartType::String(Collation::Binary))]).unwrap();
        s.set_key_parts(1, vec![KeyPart::asc(PartType::String(Collation::Binary))]).unwrap();
        // Newest first, then by sequence number.
        s.set_key_parts(2, vec![KeyPart::desc(PartType::Timestamp), KeyPart::asc(PartType::Int)]).unwrap();
        TypedTree::new(s, &[0x7F, 0x01]).unwrap()
    }

    fn s(x: &str) -> V {
        V::Str(x.into())
    }

    /// Hand-derived: three commits (insert two nodes; replace one, rewrite the other
    /// unchanged, write a key of another tree; delete a subtree) give, in order, two
    /// inserts, one replace, and the deletes of the account and of its customer.
    #[test]
    fn change_stream_from_the_journal() {
        let vfs: Arc<dyn crate::vfs::Vfs> = SimVfs::new(4);
        let mut db = Db::open(vfs, "cj", Options::tiny(), Arc::new(ManualClock::new(1000))).unwrap();
        let j = b"\x7F\xFFj".to_vec();
        db.set_change_journal(Some(j.clone()));
        let t = tree();
        let cust = vec![("Customer", vec![s("alice")])];
        let acct = vec![("Customer", vec![s("alice")]), ("Account", vec![s("A1")])];
        let mut x = Txn::latest();
        t.insert(&mut x, &db, &cust, b"Alice").unwrap();
        t.put(&mut x, &db, &acct, b"acct 1").unwrap();
        let v1 = x.commit(&mut db).unwrap();
        let mut x = Txn::latest();
        t.put(&mut x, &db, &cust, b"Alice B").unwrap();
        t.put(&mut x, &db, &acct, b"acct 1").unwrap();
        x.put(b"\x01other", b"x");
        let v2 = x.commit(&mut db).unwrap();
        let mut x = Txn::latest();
        assert_eq!(t.delete(&mut x, &db, &cust).unwrap(), 2);
        let v3 = x.commit(&mut db).unwrap();
        let (all, reached) = t.changes(&db, &j, 0, 100).unwrap();
        type Row<'a> = (u64, String, ChangeOp, Option<&'a [u8]>, Option<&'a [u8]>);
        let got: Vec<Row> = all.iter().map(|c| (c.version, c.path.last().unwrap().0.clone(), c.op, c.before.as_deref(), c.after.as_deref())).collect();
        assert_eq!(
            got,
            vec![
                (v1, "Customer".into(), ChangeOp::Insert, None, Some(&b"Alice"[..])),
                (v1, "Account".into(), ChangeOp::Insert, None, Some(&b"acct 1"[..])),
                (v2, "Customer".into(), ChangeOp::Replace, Some(&b"Alice"[..]), Some(&b"Alice B"[..])),
                (v3, "Customer".into(), ChangeOp::Delete, Some(&b"Alice B"[..]), None),
                (v3, "Account".into(), ChangeOp::Delete, Some(&b"acct 1"[..]), None),
            ]
        );
        assert_eq!(reached, v3);
        assert_eq!(all[1].path, vec![("Customer".to_string(), vec![s("alice")]), ("Account".to_string(), vec![s("A1")])]);
        // Resuming after v1 gives what came later; whole commits per call.
        let (rest, r) = t.changes(&db, &j, v1, 1).unwrap();
        assert_eq!((rest.len(), r), (1, v2));
        let (rest, r) = t.changes(&db, &j, v2, 100).unwrap();
        assert_eq!((rest.len(), r), (2, v3));
        assert_eq!(t.changes(&db, &j, v3, 100).unwrap(), (vec![], v3));
        // Versions no longer kept: refused.
        db.set_gc_watermark(v3).unwrap();
        assert!(t.changes(&db, &j, 0, 100).is_err());
        // Trimmed entries are gone; trimming journals nothing.
        // In portions: one entry per commit leaves the rest, oldest first; a second call goes on.
        assert_eq!(crate::journal::trim_some(&mut db, &j, v2, 1, usize::MAX).unwrap(), (1, true));
        assert_eq!(crate::journal::trim_some(&mut db, &j, v2, 1, usize::MAX).unwrap(), (1, false));
        assert_eq!(crate::journal::trim_some(&mut db, &j, v2, 1, usize::MAX).unwrap(), (0, false));
        assert_eq!(crate::journal::entries(&db, &j, 0, u64::MAX, 10).unwrap().iter().map(|e| e.version).collect::<Vec<_>>(), vec![v3]);
        assert_eq!(crate::journal::trim(&mut db, &j, v2).unwrap(), 0);
        assert_eq!(crate::journal::entries(&db, &j, 0, u64::MAX, 10).unwrap().iter().map(|e| e.version).collect::<Vec<_>>(), vec![v3]);
    }

    #[test]
    fn typed_nodes() {
        let vfs: Arc<dyn crate::vfs::Vfs> = SimVfs::new(3);
        let mut db = Db::open(vfs, "tn", Options::tiny(), Arc::new(ManualClock::new(1000))).unwrap();
        let t = tree();
        let mut x = Txn::latest();
        let cust = |c: &str| vec![("Customer", vec![s(c)])];
        let acct = |c: &str, a: &str| vec![("Customer", vec![s(c)]), ("Account", vec![s(a)])];
        let txn = |c: &str, a: &str, ts: i128, n: i128| vec![("Customer", vec![s(c)]), ("Account", vec![s(a)]), ("Txn", vec![V::Int(ts), V::Int(n)])];
        assert!(t.put(&mut x, &db, &acct("alice", "A1"), b"acct").is_err(), "no parent yet");
        t.insert(&mut x, &db, &cust("alice"), b"Alice").unwrap();
        t.insert(&mut x, &db, &cust("bob"), b"Bob").unwrap();
        assert!(t.insert(&mut x, &db, &cust("bob"), b"Bob again").is_err());
        t.put(&mut x, &db, &acct("alice", "A1"), b"acct 1").unwrap();
        t.put(&mut x, &db, &acct("alice", "A2"), b"acct 2").unwrap();
        for (ts, n) in [(100, 1), (300, 1), (200, 1), (300, 2)] {
            t.put(&mut x, &db, &txn("alice", "A1", ts, n), format!("{ts}/{n}").as_bytes()).unwrap();
        }
        let v1 = x.commit(&mut db).unwrap();
        let x = Txn::latest();
        assert_eq!(t.get(&x, &db, &cust("alice")).unwrap().as_deref(), Some(&b"Alice"[..]));
        // Roots and children in key order, subtrees skipped.
        let names = |r: Vec<NodeRec>| r.into_iter().map(|n| String::from_utf8(n.data).unwrap()).collect::<Vec<_>>();
        assert_eq!(names(t.children(&x, &db, &[], "Customer", Select::all(10)).unwrap()), ["Alice", "Bob"]);
        assert_eq!(names(t.children(&x, &db, &cust("alice"), "Account", Select::all(10)).unwrap()), ["acct 1", "acct 2"]);
        // Transactions newest first; within a timestamp by sequence; a prefix selects one timestamp.
        assert_eq!(names(t.children(&x, &db, &acct("alice", "A1"), "Txn", Select::all(10)).unwrap()), ["300/1", "300/2", "200/1", "100/1"]);
        assert_eq!(
            names(t.children(&x, &db, &acct("alice", "A1"), "Txn", Select { prefix: &[V::Int(300)], after: None, limit: 10 }).unwrap()),
            ["300/1", "300/2"]
        );
        // Paging: after a key, with a limit.
        let page = t.children(&x, &db, &acct("alice", "A1"), "Txn", Select { prefix: &[], after: Some(&[V::Int(300), V::Int(2)]), limit: 1 }).unwrap();
        assert_eq!(page[0].path[2], ("Txn".to_string(), vec![V::Int(200), V::Int(1)]));
        assert_eq!(page.len(), 1);
        // Delete a subtree; read as of the earlier version.
        let mut x = Txn::latest();
        assert_eq!(t.delete(&mut x, &db, &acct("alice", "A1")).unwrap(), 5);
        x.commit(&mut db).unwrap();
        let now = Txn::latest();
        assert_eq!(names(t.children(&now, &db, &cust("alice"), "Account", Select::all(10)).unwrap()), ["acct 2"]);
        let then = Txn::new(v1);
        assert_eq!(t.children(&then, &db, &acct("alice", "A1"), "Txn", Select::all(10)).unwrap().len(), 4);
        // Wrong types and shapes are refused.
        assert!(t.key(&[("Customer", vec![V::Int(1)])]).is_err());
        assert!(t.key(&[("Account", vec![s("A1")])]).is_err(), "not a root");
        assert!(t.children(&now, &db, &[], "Txn", Select::all(1)).is_err());
    }

    #[test]
    fn format_1_types_are_refused() {
        let s = Schema::new(vec![TypeDecl { name: "R".into(), parent: None, bucket_len: 0, key_len: 4, twins: Twins::UniqueKey }]).unwrap();
        assert!(TypedTree::new(s, &[1]).is_err());
    }
}
