// SPDX-License-Identifier: Apache-2.0
//! How a physical database is laid out in OliviaDB's key space.
//!
//! Every database gets a two-byte namespace number; a segment occurrence is stored under
//! `[namespace][path key]`, where the path key has one component per level (see
//! `oliviadb_core::pathkey`): the segment type code (DBD order with gaps), for HDAM roots the
//! placement bucket (relative block number, anchor point) from the randomizer, the
//! sequence field as raw bytes, and an ordinal for non-unique or unkeyed segments. The
//! value is the segment data, byte for byte. Hierarchic sequence is key order, so GN is
//! "next key"; for HDAM it is (block, anchor point, root key), which is the order of
//! unqualified GN over the root addressable area for unique root keys (roots of one
//! anchor point are chained in ascending key sequence, Database Administration,
//! SC19-3652-04, "When not enough root storage room exists", PDF p.171; sequential
//! retrieval follows the anchor points, Application Programming, SC19-3646-04, "HDAM
//! characteristics", PDF p.91).
//!
//! Manuals cited (IMS 13, public):
//! SC19-3652-04 <https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_Database_Administration.pdf>
//! SC19-3646-04 <https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_Application_Programming.pdf>
//! SC19-3662-04 <https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_System_Utilities.pdf>

use crate::dbd::{Access, Dbd, Rmname};
use crate::ext::Partitions;
use crate::keyorder::{KeyOrder, Mask};
use crate::randomizer::{Randomizer, Registry};
use oliviadb_core::pathkey::{self, Comp};
use oliviadb_core::schema::{Schema, Twins, TypeDecl};
use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

pub const NS_LEN: usize = 2;
pub const HDAM_BUCKET: u8 = 6;

/// Whether a sequence field's raw bytes are plain printable ASCII/Latin-1 (no control
/// characters `< 0x20` or `0x7F..=0x9F`, and not starting with `x:`), so Format-1 raw byte
/// order (`spec/path-keys.md`, "# Hierarchical path keys, format 1", "## Components" and
/// "## Order") matches SQL `character(n)` order when the runtime charset is ASCII.
pub fn is_plain_ascii_key(keybytes: &[u8]) -> bool {
    !keybytes.iter().any(|&b| b < 0x20 || (0x7F..0xA0).contains(&b)) && !keybytes.starts_with(b"x:")
}

/// Finds a logical parent's key: (its DBD, its segment, its concatenated key).
pub type LpKeyFn<'a> = dyn Fn(&str, &str, &[u8]) -> Option<Vec<u8>> + 'a;

/// What every refusal of a damaged read names ([`Store::damaged`]).
pub const BAD_PATH_KEY: &str = "bad-path-key";

pub struct Store {
    pub dbd: Arc<Dbd>,
    pub ns: u16,
    pub schema: Schema,
    pub randomizer: Option<(Arc<dyn Randomizer>, Rmname)>,
    /// Secondary indexes whose target is in this database.
    pub indexes: Vec<std::sync::Arc<crate::index::SecIndex>>,
    /// Which of the system's stores holds the database (0: the default one).
    pub db_ix: usize,
    /// Per segment: a logical child's link to its logical parent.
    pub lc_links: Vec<Option<LcLink>>,
    /// Per segment: the logical children whose logical parent it is.
    pub lp_links: Vec<Vec<LpLink>>,
    /// DEDB subset pointers: the namespace of their entries (kept by the Fast Path
    /// extension).
    pub ssp_ns: Option<u16>,
    /// Data set groups: the namespace of each secondary group (group g at index g-1); empty
    /// when the database is clustered.
    pub group_ns: Vec<u16>,
    /// Logical relationships: the namespace of segments deleted from their physical path
    /// that stay reachable through a logical relationship (see [`Store::ghost_key`]).
    pub ghost_ns: Option<u16>,
    /// HALDB: the partitions (PHIDAM, PHDAM).
    pub part: Option<Arc<dyn Partitions>>,
    /// Stored roots start with their partition's ordinal (PHDAM, and PHIDAM selected by
    /// an exit); a PHIDAM selected by high keys needs none (key order is partition
    /// order).
    pub part_prefixed: bool,
    /// PHDAM: the randomizer of each partition (by ordinal), RMNAME= with the partition's
    /// RANDOMZR, ANCHOR, HIBLOCK and BYTES overrides.
    part_randomizers: Vec<(Arc<dyn Randomizer>, Rmname)>,
    /// Stored segments carry a version header (writer layout, variant) in front of their
    /// data (`oliviadb_core::meta`; stores created before it existed have none).
    pub meta: bool,
    /// Whether inserts into this store record non-plain ASCII keys (`knonplain:`), so SQL
    /// scans can trust Format-1 raw byte order (`spec/path-keys.md`, "# Hierarchical path
    /// keys, format 1") for ASCII `character(n)` keys when no marker is set. Stores created
    /// before this marker existed have `false` and fall back to sorting in SQL.
    pub keys_tracked: bool,
    /// The database keeps its keys in EBCDIC order ([`crate::keyorder`]): set when the store
    /// is opened, or once on an empty database, and seen by every holder of the store.
    pub order: OnceLock<KeyOrder>,
}

/// A root key with no partition (above the highest high key, or refused by the
/// partition selection exit): the call gets FM. A root belongs to the partition with the
/// lowest high key not below its key (Database Administration, SC19-3652-04, "Partition
/// selection using high keys", PDF p.191).
pub const NO_PARTITION: &str = "no HALDB partition for the root key";

/// Why [`Store::user_len`] refused a size field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserLen {
    /// Status V1.
    V1,
    /// A size field below 2 on a segment without a sequence field: Messages and Codes,
    /// Volume 4, GC19-4243-03, "V1", PDF p.157, gives no status for it, so the call is
    /// refused.
    Unsupported(String),
}

/// A logical child segment type's relationship (the child side).
#[derive(Debug, Clone)]
pub struct LcLink {
    pub lp_dbd: String,
    pub lp_seg: String,
    /// Length of the logical parent's concatenated key at the start of the child's data.
    pub lpck_len: usize,
    /// Namespace of the parent-to-child entries, in the logical child's store (this one).
    pub ns: u16,
    /// That store's index in the system (namespace numbers are per store).
    pub ns_ix: usize,
    /// The segment paired with this logical child (LCHILD ...,PAIR= of the logical
    /// parent), in the logical parent's database: physical pairing when it is a stored
    /// logical child itself, virtual pairing when it is a virtual logical child.
    pub pair: Option<Pair>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pair {
    /// Physical pairing: the paired logical child stored under the logical parent.
    Physical { seg: usize },
    /// Virtual pairing: the virtual logical child seen under the logical parent.
    Virtual { seg: usize },
}

/// The value of a parent-to-child entry of a logical child that was deleted through its
/// logical path only (virtual pairing, delete rule P or L): the child stays in its
/// physical database but is no longer seen from its logical parent (the LD bit of
/// Database Administration, SC19-3652-04, "Bits in the delete byte", PDF p.329, and
/// "Accessibility of deleted segments", PDF p.317).
pub const LCX_LOGICALLY_DELETED: &[u8] = b"D";

/// A logical parent segment type's relationship to one logical child type.
#[derive(Debug, Clone)]
pub struct LpLink {
    pub lc_dbd: String,
    pub lc_seg: String,
    /// Namespace of the parent-to-child entries, in the logical child's store, which may be
    /// another store than the logical parent's.
    pub ns: u16,
    /// The logical child's store index in the system.
    pub ns_ix: usize,
    /// The child's delete rule (b'P', b'L', b'V').
    pub delete_rule: u8,
}

/// The key of a parent-to-child entry: the logical parent's key, then the child's.
///
/// The logical parent's key carries a `u16` length prefix: a concatenated key over 65,535
/// bytes is refused (docs/limits.md), where the prefix used to wrap and the entry of one
/// parent could read as another's.
pub fn lcx_key(ns: u16, lp: &[u8], lc: &[u8]) -> Result<Vec<u8>, String> {
    let n = u16::try_from(lp.len())
        .map_err(|_| format!("the concatenated key of a logical parent is {} bytes: the limit is {} (a length prefix of 16 bits)", lp.len(), u16::MAX))?;
    let mut k = ns.to_be_bytes().to_vec();
    k.extend_from_slice(&n.to_be_bytes());
    k.extend_from_slice(lp);
    k.extend_from_slice(lc);
    Ok(k)
}

/// The prefix of every entry of logical parent `lp`.
pub fn lcx_prefix(ns: u16, lp: &[u8]) -> Result<Vec<u8>, String> {
    lcx_key(ns, lp, &[])
}

/// The length of the placement bucket in front of a database's root keys: the HDAM
/// bucket of hashed databases, plus the partition number of partitioned ones whose
/// partitions are not chosen by high key.
pub fn root_bucket(dbd: &Dbd, part: Option<&dyn Partitions>) -> u8 {
    let hashed = matches!(dbd.access, Access::Hdam | Access::Phdam | Access::Dedb);
    let part_prefixed = part.is_some_and(|p| hashed || !p.key_ordered());
    (if hashed { HDAM_BUCKET } else { 0 }) + if part_prefixed { 2 } else { 0 }
}

/// The engine's tree schema of a database: one node type per segment, the sequence
/// field the (format-1) key.
pub fn engine_schema(dbd: &Dbd, root_bucket: u8) -> Result<Schema, String> {
    let mut decls = vec![];
    for (i, s) in dbd.segments.iter().enumerate() {
        let twins = match s.seq_field() {
            Some(f) if f.seq == Some(true) => Twins::UniqueKey,
            Some(_) => Twins::DuplicateKey,
            None => Twins::Unkeyed,
        };
        // Dbd::parse refuses longer sequence fields; a Dbd built otherwise is checked here.
        let key_len = u16::try_from(s.key_len()).map_err(|_| format!("{}: key of {} bytes, at most {} allowed", s.name, s.key_len(), u16::MAX))?;
        decls.push(TypeDecl { name: s.name.clone(), parent: s.parent, bucket_len: if i == 0 { root_bucket } else { 0 }, key_len, twins });
    }
    Schema::new(decls).map_err(|e| e.to_string())
}

/// A write to an index or relationship entry: the stored key and its value (`None`: delete).
pub type IndexWrite = (Vec<u8>, Option<Vec<u8>>);

impl Store {
    pub fn new(dbd: Arc<Dbd>, ns: u16, reg: &Registry) -> Result<Store, String> {
        Store::new_partitioned(dbd, ns, reg, None)
    }

    /// A store of a HALDB database with its partitions.
    pub fn new_partitioned(dbd: Arc<Dbd>, ns: u16, reg: &Registry, part: Option<Arc<dyn Partitions>>) -> Result<Store, String> {
        Store::new_from(dbd, ns, reg, part, None)
    }

    /// A store whose tree schema is built from the aggregate `ir` the DBD came from
    /// (`oliviadb_schema::core::core_schema`, spec/schema.md 8 item 4) instead of from the DBD.
    pub fn new_from(
        dbd: Arc<Dbd>,
        ns: u16,
        reg: &Registry,
        part: Option<Arc<dyn Partitions>>,
        ir: Option<&oliviadb_schema::ir::Aggregate>,
    ) -> Result<Store, String> {
        let hashed = matches!(dbd.access, Access::Hdam | Access::Phdam | Access::Dedb);
        let part_prefixed = part.as_ref().is_some_and(|p| hashed || !p.key_ordered());
        let rb = root_bucket(&dbd, part.as_deref());
        let schema = match ir {
            Some(a) if dbd.access.is_hierarchic() && !dbd.segments.is_empty() => {
                oliviadb_schema::core::core_schema(a, rb).map_err(|e| format!("{}: {e}", dbd.name))?
            }
            _ => engine_schema(&dbd, rb)?,
        };
        let randomizer = if hashed {
            let rm = dbd.rmname.clone().unwrap_or(Rmname { module: "OLVHASH1".into(), anchors: 1, blocks: 1, bytes: 0 });
            let r = reg.get(&rm.module).map_err(|e| format!("DBD {}: {e}", dbd.name))?;
            Some((r, rm))
        } else {
            None
        };
        let mut part_randomizers = vec![];
        if let (Some(p), Some((r, rm))) = (&part, &randomizer) {
            for o in 0..p.len() {
                let pt = p.placement(o);
                let mut prm = rm.clone();
                if let Some(m) = &pt.module {
                    prm.module = m.clone();
                }
                prm.anchors = pt.anchors.unwrap_or(prm.anchors);
                prm.blocks = pt.blocks.unwrap_or(prm.blocks);
                prm.bytes = pt.bytes.unwrap_or(prm.bytes);
                let pr =
                    if pt.module.is_some() { reg.get(&prm.module).map_err(|e| format!("DBD {} (RANDOMZR of a partition): {e}", dbd.name))? } else { r.clone() };
                part_randomizers.push((pr, prm));
            }
        }
        let n = dbd.segments.len();
        Ok(Store {
            dbd,
            ns,
            schema,
            randomizer,
            indexes: vec![],
            db_ix: 0,
            lc_links: vec![None; n],
            lp_links: vec![vec![]; n],
            ssp_ns: None,
            group_ns: vec![],
            ghost_ns: None,
            meta: false,
            keys_tracked: false,
            order: OnceLock::new(),
            part,
            part_prefixed,
            part_randomizers,
        })
    }

    /// The partition (ordinal) of a root key: `Ok(None)` when no partition takes it (FM);
    /// `Ok(Some(0))` for an unpartitioned database.
    pub fn partition_of(&self, key: &[u8]) -> Result<Option<usize>, String> {
        match &self.part {
            None => Ok(Some(0)),
            Some(p) => p.select(key),
        }
    }

    /// The stored keys `[lo, hi)` of one partition.
    pub fn partition_range(&self, ordinal: usize) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
        let p = self.part.as_ref()?;
        let tp = self.type_prefix(&self.prefix(), 0);
        Some(p.stored_range(&tp, ordinal, self.part_prefixed))
    }

    /// Where a segment physically deleted but still reachable through a logical
    /// relationship keeps its data: its full key under the ghost namespace. IMS keeps such
    /// segments in the database, marked deleted from the physical path (Database
    /// Administration, "Accessibility of deleted segments"); OliviaDB moves them aside so that
    /// physical paths never see them.
    pub fn ghost_key(&self, full: &[u8]) -> Option<Vec<u8>> {
        self.ghost_ns.map(|g| {
            let mut k = g.to_be_bytes().to_vec();
            k.extend_from_slice(full);
            k
        })
    }

    /// Whether some segment types are stored in secondary data set groups.
    pub fn grouped(&self) -> bool {
        !self.group_ns.is_empty()
    }

    /// The groups (bit g) that hold segment types in `segs`.
    pub fn group_mask(&self, segs: impl IntoIterator<Item = usize>) -> u64 {
        segs.into_iter().fold(0, |m, s| m | 1 << self.dbd.segments[s].group)
    }

    pub fn prefix(&self) -> [u8; NS_LEN] {
        self.ns.to_be_bytes()
    }

    /// Catalog key recording that segment `seg` of this store has received at least one key
    /// whose bytes are not plain printable ASCII (`is_plain_ascii_key`).
    pub fn nonplain_key(&self, seg: usize) -> Vec<u8> {
        let mut k = Vec::with_capacity(2 + 10 + 2 + 4);
        k.extend_from_slice(&crate::system::CATALOG_NS);
        k.extend_from_slice(b"knonplain:");
        k.extend_from_slice(&self.ns.to_be_bytes());
        k.extend_from_slice(&(seg as u32).to_be_bytes());
        k
    }

    /// Whether every stored key of segment `seg` in this store is known to be plain printable
    /// ASCII (`is_plain_ascii_key`), so Format-1 raw byte order (`spec/path-keys.md`,
    /// "# Hierarchical path keys, format 1") agrees with SQL `character(n)` order.
    ///
    /// Markers are monotonic (never cleared), so checking `u64::MAX` covers both `AS OF`
    /// snapshots taken before a reload and sorted bulk loads whose marker commits right after
    /// `finish_bulk_load`.
    pub fn plain_ascii_keys(&self, db: &oliviadb_core::Db, seg: usize, own: Option<&oliviadb_core::Txn>) -> bool {
        if !self.keys_tracked {
            return false;
        }
        let k = self.nonplain_key(seg);
        if let Some(t) = own
            && t.writes().get(&k).is_some_and(|v| v.is_some())
        {
            return false;
        }
        // A marker that cannot be read may be there: the keys are not taken for plain ASCII.
        matches!(db.get(&k, u64::MAX), Ok(None))
    }

    /// A stored segment's data (its version header stripped).
    pub fn data<'a>(&self, stored: &'a [u8]) -> &'a [u8] {
        if self.meta { oliviadb_core::meta::data(stored) } else { stored }
    }

    /// A stored segment's version header (none for a store without headers).
    pub fn meta_of(&self, stored: &[u8]) -> oliviadb_core::meta::Meta {
        if self.meta { oliviadb_core::meta::Meta::decode(stored).map(|m| m.0).unwrap_or_default() } else { Default::default() }
    }

    /// Why a read that meets a key [`Store::split`] cannot decode is refused: the same damage a
    /// DL/I call answers AO for.
    pub fn damaged(&self) -> String {
        format!(
            "{}: a stored segment's path key does not parse by the DBD ({BAD_PATH_KEY}): the database is damaged and nothing is answered from this read; run `oliviadb check` and see docs/runbooks/incidents.md, \"A DL/I database damaged by a path insert\"",
            self.dbd.name
        )
    }

    /// Where entries of type `seg` would be if they had been stored above their parent (the
    /// node at `parent`): under the database or a higher ancestor. Any entry there is damage, and
    /// a listing of `seg` that does not look would answer without it.
    pub fn misplaced_prefixes(&self, parent: &[u8], seg: usize) -> Vec<Vec<u8>> {
        let mut comps = vec![];
        if parent.len() <= NS_LEN || !self.split(parent, &mut comps) {
            return vec![];
        }
        let above = comps.len() - 1;
        std::iter::once(NS_LEN).chain(comps.iter().take(above).map(|c| c.end)).map(|end| self.type_prefix(&parent[..end], seg)).collect()
    }

    /// The character positions of the sequence field of `seg` whose stored bytes differ
    /// from the program's (none without EBCDIC key order).
    pub fn key_mask(&self, seg: usize) -> Mask {
        self.order.get().and_then(|o| o.segs.get(seg)).map_or_else(Mask::default, |s| s.key.clone())
    }

    /// The same of the segment's data.
    pub fn data_mask(&self, seg: usize) -> Mask {
        self.order.get().and_then(|o| o.segs.get(seg)).map_or_else(Mask::default, |s| s.data.clone())
    }

    /// The same of the concatenated key of `seg`.
    pub fn ckey_mask(&self, seg: usize) -> Mask {
        let mut m = Mask::default();
        if self.order.get().is_some() {
            let mut at = 0;
            for s in self.dbd.path(seg) {
                m.append(at, &self.key_mask(s));
                at += self.dbd.segments[s].key_len();
            }
        }
        m
    }

    /// A sequence field of `seg` as it is stored.
    pub fn encode_key<'a>(&self, seg: usize, key: &'a [u8]) -> Cow<'a, [u8]> {
        match self.order.get().and_then(|o| o.segs.get(seg)) {
            Some(o) => o.key.encode(key),
            None => Cow::Borrowed(key),
        }
    }

    /// The sequence field of the component `c` of the full key `key`, as programs see it: the
    /// one way to read a key back.
    pub fn key_bytes<'a>(&self, key: &'a [u8], c: &Comp) -> Cow<'a, [u8]> {
        let stored = &key[c.key_start..c.key_end];
        match self.order.get().and_then(|o| o.segs.get(c.ty)) {
            Some(o) => o.key.decode(stored),
            None => Cow::Borrowed(stored),
        }
    }

    /// Decode the components of a full key; offsets are into the full key.
    pub fn split(&self, key: &[u8], out: &mut Vec<Comp>) -> bool {
        if key.len() < NS_LEN || key[..NS_LEN] != self.prefix() {
            return false;
        }
        if pathkey::split(&self.schema, &key[NS_LEN..], out).is_err() {
            return false;
        }
        for c in out.iter_mut() {
            c.start += NS_LEN;
            c.key_start += NS_LEN;
            c.key_end += NS_LEN;
            c.end += NS_LEN;
        }
        true
    }

    /// End of the root component of a full key (the database record), without decoding
    /// the rest.
    pub fn root_end(&self, key: &[u8]) -> Option<usize> {
        if key.len() < NS_LEN + 2 || key[..NS_LEN] != self.prefix() {
            return None;
        }
        let code = u16::from_be_bytes([key[NS_LEN], key[NS_LEN + 1]]);
        let t = &self.schema.types[self.schema.by_code(code)?];
        let mut end = NS_LEN + 2 + t.bucket_len as usize + t.key_len as usize;
        if t.ordinal {
            end += key.get(end..)?.iter().position(|&b| b == 0)? + 1;
        }
        (end <= key.len()).then_some(end)
    }

    /// Concatenated key (key feedback) of the segment at `key`, down to component `upto`
    /// inclusive.
    pub fn concat_key(&self, key: &[u8], comps: &[Comp]) -> Vec<u8> {
        let mut v = vec![];
        for c in comps {
            v.extend_from_slice(&self.key_bytes(key, c));
        }
        v
    }

    /// The concatenated key of the segment at full key `key` (empty for the store prefix).
    pub fn ckey_of(&self, key: &[u8]) -> Vec<u8> {
        let mut c = vec![];
        if !self.split(key, &mut c) {
            return vec![];
        }
        self.concat_key(key, &c)
    }

    /// The bucket of a root key (HDAM), empty otherwise; `Err` when the randomizing
    /// module failed. `key` is the stored one ([`Store::encode_key`]): the module is given the
    /// bytes it would be given with EBCDIC data.
    pub fn bucket(&self, seg: usize, key: &[u8]) -> Result<Vec<u8>, String> {
        if seg != 0 {
            return Ok(vec![]);
        }
        let mut b = vec![];
        let mut rz = self.randomizer.as_ref().map(|(r, rm)| (r, rm));
        if self.part_prefixed
            && let Some(p) = &self.part
        {
            let o = p.select(key)?.ok_or_else(|| NO_PARTITION.to_string())?;
            b.extend_from_slice(&(o as u16).to_be_bytes());
            if let Some((r, rm)) = self.part_randomizers.get(o) {
                rz = Some((r, rm));
            }
        }
        match rz {
            Some((r, rm)) => {
                let (rbn, rap) = r.try_randomize(key, rm)?;
                // Zero becomes 1, a value above the limit the highest block or anchor point
                // (System Utilities, SC19-3662-04, "DBD statement", RMNAME= anch and rbn,
                // PDF p.54-55). Differs from the manual where rbn is omitted: IMS checks no
                // upper limit then, OliviaDB takes the blocks of the DBD (default 1).
                let rbn = rbn.clamp(1, rm.blocks.max(1));
                let rap = rap.clamp(1, rm.anchors.max(1));
                b.extend_from_slice(&rbn.to_be_bytes());
                b.extend_from_slice(&(rap.min(0xFFFF) as u16).to_be_bytes());
                Ok(b)
            }
            None => Ok(b),
        }
    }

    /// `parent` (a full key, or the namespace prefix for roots) followed by the type code
    /// of `seg`: the prefix of all occurrences of `seg` under that parent.
    pub fn type_prefix(&self, parent: &[u8], seg: usize) -> Vec<u8> {
        let mut v = parent.to_vec();
        v.extend_from_slice(&self.schema.types[seg].code.to_be_bytes());
        v
    }

    /// The full key prefix down to (bucket and) sequence field of `seg` under `parent`.
    ///
    /// Every new segment's key is built here: a `parent` that is not an occurrence of the
    /// parent type the DBD gives `seg` is refused, so that nothing can be stored under the
    /// wrong type of segment.
    pub fn key_prefix(&self, parent: &[u8], seg: usize, keybytes: &[u8]) -> Result<Vec<u8>, String> {
        let under = if parent == self.prefix() { Some(None) } else { self.split_last_type(parent).map(Some) };
        if under != Some(self.dbd.segments[seg].parent) {
            let name = |t: Option<usize>| t.map_or("no segment".into(), |t| self.dbd.segments[t].name.clone());
            return Err(format!(
                "{}: segment {} was not stored: it belongs under {}, not under {}",
                self.dbd.name,
                self.dbd.segments[seg].name,
                name(self.dbd.segments[seg].parent),
                under.map_or("a key that does not parse".into(), name)
            ));
        }
        let mut v = self.type_prefix(parent, seg);
        let stored = self.encode_key(seg, keybytes);
        v.extend_from_slice(&self.bucket(seg, &stored)?);
        v.extend_from_slice(&stored);
        Ok(v)
    }

    /// The secondary-index writes a change of the segment at `key` needs: `old` and `new`
    /// are its data before and after (`None`: did not exist / deleted); `cs` decides the
    /// NULLVAL character.
    pub fn index_writes(
        &self,
        key: &[u8],
        old: Option<&[u8]>,
        new: Option<&[u8]>,
        cs: crate::ebcdic::Charset,
        lp_key: &LpKeyFn,
    ) -> Result<Vec<IndexWrite>, String> {
        let mut out = vec![];
        if self.indexes.is_empty() && self.lc_links.iter().all(|l| l.is_none()) {
            return Ok(out);
        }
        let mut comps = vec![];
        if !self.split(key, &mut comps) || comps.is_empty() {
            return Ok(out);
        }
        let seg = comps.last().unwrap().ty;
        if let Some(l) = &self.lc_links[seg] {
            // Logical child: the entry under its logical parent (found from the parent's
            // concatenated key at the start of the data: the symbolic LP pointer of
            // Database Administration, SC19-3652-04, "Logical parent pointer", PDF p.256-257).
            let lp_of = |d: &[u8]| d.get(..l.lpck_len).and_then(|ck| lp_key(&l.lp_dbd, &l.lp_seg, ck));
            let (o, n) = (old.and_then(lp_of), new.and_then(lp_of));
            if o != n {
                if let Some(o) = o {
                    out.push((lcx_key(l.ns, &o, key)?, None));
                }
                if let Some(n) = n {
                    out.push((lcx_key(l.ns, &n, key)?, Some(vec![])));
                }
            }
        }
        for ix in self.indexes.iter().filter(|x| x.source_seg == seg) {
            let ck = self.concat_key(key, &comps);
            let Some(tc) = comps.iter().find(|c| c.ty == ix.target_seg).copied() else { continue };
            let target = &key[..tc.end];
            let oe = match old {
                Some(d) => ix.entry_key(d, &ck, cs)?,
                None => None,
            };
            let ne = match new {
                Some(d) => ix.entry_key(d, &ck, cs)?,
                None => None,
            };
            if oe == ne {
                continue;
            }
            let mask = ix.mask(self);
            let (oe, ne) = (oe.map(|e| mask.encode(&e).into_owned()), ne.map(|e| mask.encode(&e).into_owned()));
            if let Some(e) = oe {
                out.push((ix.stored_key(&e, key), None));
            }
            if let Some(e) = ne {
                out.push((ix.stored_key(&e, key), Some(crate::index::SecIndex::stored_value(target, key))));
            }
        }
        Ok(out)
    }

    /// The key of the occurrence of `seg` with concatenated key `ckey` (every segment on
    /// its path must have a unique sequence field: OliviaDB's requirement, which the manuals do
    /// not state).
    pub fn key_from_ckey(&self, seg: usize, ckey: &[u8]) -> Result<Vec<u8>, String> {
        let mut parent = self.prefix().to_vec();
        let mut off = 0;
        for s in self.dbd.path(seg) {
            if self.schema.types[s].twins != Twins::UniqueKey {
                return Err(format!("{}: logical parent path segment {} has no unique sequence field", self.dbd.name, self.dbd.segments[s].name));
            }
            let kl = self.dbd.segments[s].key_len();
            let k = ckey.get(off..off + kl).ok_or("concatenated key too short")?;
            parent = self.key_prefix(&parent, s, k)?;
            off += kl;
        }
        Ok(parent)
    }

    /// Length of the concatenated key of `seg`.
    pub fn ckey_len(&self, seg: usize) -> usize {
        self.dbd.path(seg).iter().map(|&s| self.dbd.segments[s].key_len()).sum()
    }

    /// The segment type of the last component of a full key.
    pub fn split_last_type(&self, key: &[u8]) -> Option<usize> {
        let mut c = vec![];
        if self.split(key, &mut c) { c.last().map(|x| x.ty) } else { None }
    }

    /// The sequence field of a segment, from its data.
    pub fn key_of<'d>(&self, seg: usize, data: &'d [u8]) -> &'d [u8] {
        match self.dbd.segments[seg].seq_field() {
            Some(f) => data.get(f.start..f.start + f.len).unwrap_or(&[]),
            None => &[],
        }
    }

    /// The length of a segment the program gives in its I/O area (ISRT, REPL, DLET):
    /// BYTES for a fixed-length segment, the size field (LL) for a variable-length one.
    /// `Err(Status::V1)` when the size field is longer than the maximum of BYTES= or does
    /// not reach the end of the sequence field (Messages and Codes, Volume 4,
    /// GC19-4243-03, "V1", PDF p.157: "The length of the segment must be equal to or less
    /// than the maximum length specified in the DBD", and V1 for "a length field (LL) that
    /// is less than the specified minimum length" that cannot hold "the complete sequence
    /// field"; Database Administration, SC19-3652-04, "How to specify variable-length
    /// segments", PDF p.391: the size field must reach "the end of the sequence field").
    /// A size field below 2 on a segment without a sequence field: the manuals give no
    /// status for it, so OliviaDB refuses the call with an error naming the segment.
    pub fn user_len(&self, seg: usize, data: &[u8], big_endian: bool) -> std::result::Result<usize, UserLen> {
        let s = &self.dbd.segments[seg];
        if !s.is_variable() || data.len() < 2 {
            return Ok(s.bytes);
        }
        let ll = if big_endian { u16::from_be_bytes([data[0], data[1]]) } else { u16::from_le_bytes([data[0], data[1]]) } as usize;
        let seq_end = s.seq_field().map_or(0, |f| f.start + f.len);
        if ll > s.bytes || ll < seq_end {
            return Err(UserLen::V1);
        }
        if ll < 2 {
            return Err(UserLen::Unsupported(format!(
                "{}: size field {ll} is shorter than the size field itself (no status code is documented for it)",
                s.name
            )));
        }
        Ok(ll)
    }

    /// Length of segment data as stored: BYTES for fixed-length segments, the LL prefix
    /// (clipped to BYTES) for variable-length ones.
    pub fn data_len(&self, seg: usize, data: &[u8], big_endian: bool) -> usize {
        let s = &self.dbd.segments[seg];
        if s.is_variable() && data.len() >= 2 {
            let ll = if big_endian { u16::from_be_bytes([data[0], data[1]]) } else { u16::from_le_bytes([data[0], data[1]]) } as usize;
            ll.clamp(2, s.bytes)
        } else {
            s.bytes
        }
    }
}

#[cfg(test)]
mod lcx_key_limit_tests {
    use super::{lcx_key, lcx_prefix};

    #[test]
    fn a_logical_parent_key_at_the_16_bit_bound_is_kept_and_one_byte_more_is_refused() {
        // Boundary of the length prefix (docs/limits.md, concatenated key): 65,535 fits, 65,536
        // used to wrap to 0, so the entries of two parents read as one.
        let at = vec![7u8; 65_535];
        let k = lcx_key(1, &at, b"c").unwrap();
        assert_eq!(&k[2..4], &[0xFF, 0xFF]);
        assert_eq!(k.len(), 4 + 65_535 + 1);
        let over = vec![7u8; 65_536];
        assert!(lcx_key(1, &over, b"c").unwrap_err().contains("65536 bytes"));
        assert!(lcx_prefix(1, &over).is_err());
        assert!(lcx_prefix(1, &at).is_ok());
    }
}
