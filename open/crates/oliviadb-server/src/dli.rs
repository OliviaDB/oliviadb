// SPDX-License-Identifier: Apache-2.0
//! DL/I databases over the network API, read only (spec/native-protocol.md 6.4,
//! docs/network-api.md "DL/I databases"): `GET /v1/dli/{path}` and native route `0x07 DLI`.
//!
//! The server opens a DL/I system (the store directory, the database data sets mapped to
//! their own stores, the DBD and PSB library) at start and holds every store of the served
//! databases exclusively while it runs (spec/storage-format.md, "Store lock"): DL/I programs
//! in other processes cannot open them meanwhile, and the server does not start on a store a
//! program holds.
//!
//! Each principal reads through a view PSB: PSBGEN source with SENSEG, SENFLD and OliviaDB's
//! ROWS and MASK statements ([`oliviadb_dli_view::agentpsb`]). Segments are read by
//! [`ReplicaSource`] at one committed version. Fields are the DBD's FIELD statements, typed by
//! TYPE=, whose values are X, P, C, F and H (IMS 15 System Utilities, SC27-6798-00, chapter 2
//! "Database Description (DBD) Generation utility", FIELD statement, TYPE=, PDF p. 131:
//! <https://ibm.com/docs/SSEPH2_15.1.0/pdf/IMS_15_System_Utilities.pdf>): C characters, P
//! packed decimal, H binary halfword, F binary fullword, X hexadecimal. Any other type, and H
//! or F of another length than 2 or 4 bytes, is served as bytes. Both front ends are built
//! from one list of nodes (`Out`), so the row form is the JSON answer in binary.

use crate::Problem;
use crate::auth::Caller;
use crate::native::keys::{internal, inv, pct_encode};
use crate::native::rows::RowsOut;
use crate::native::{big, sv};
use crate::wire::{put_lp, put_varint};
use oliviadb_core::json::Json;
use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::dbd::Dbd;
use oliviadb_dli::{Runtime, System};
use oliviadb_dli_serve::Engine;
use oliviadb_dli_view::agentpsb::AgentPsb;
use oliviadb_dli_view::layout::{Enc, FieldLayout, SegLayout, decode};
use oliviadb_dli_view::replica::{After, RawNode, ReplicaSource};
use oliviadb_memory::Policy;
use oliviadb_memory::operational::{OperationalSource, PathElem};
use oliviadb_schema::codec::{Codec, decode_value, type_name};
use oliviadb_schema::ir::{Field, NodeType, Type};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[path = "dli_bulk.rs"]
mod bulk;
pub(crate) use bulk::BulkHow;

/// Default and largest page of a listing.
pub const DEFAULT_LIMIT: usize = 100;
pub const MAX_LIMIT: usize = 1000;
/// Largest subtree a `tree=true` read answers.
pub const MAX_TREE: usize = crate::native::MAX_TREE;

/// What the `next` of a listing of twins with ordinals begins with: no segment text does.
const CONTINUATION: &str = "c_";

/// Where the next page of the replica begins.
enum Resume {
    Start,
    Elem(PathElem),
    Key(Vec<u8>),
}

/// The `dli` section of the configuration:
///
/// ```json
/// "dli": {"store": "dli/system", "library": "dli/library", "runtime": "ebcdic",
///         "databases": {"PARTDB": "dli/PARTDB"},
///         "views": {"acme": {"parts-agent": "dli/PARTVIEW.psb"}}}
/// ```
///
/// `store`: the DL/I system's directory; `library`: the DBD and PSB sources
/// (`System::load_library`); `databases` (optional): databases kept in stores of their own
/// (a data set each), DBD name to directory; `runtime`: the data's representation, `ebcdic`
/// (default), `ascii-be` or `ascii-le`; `views`: tenant to principal to its view PSB's source file (`crate::dli_who`);
/// `randomizers` (optional): the installation's HDAM and PHDAM randomizing modules, the
/// module name as the DBD's RMNAME= gives it (or `*` for every module not named) to a shared
/// library exporting `oliviadb_randomizer` ([`oliviadb_dli_serve::rmlib`]), or `OLVHASH1` for
/// OliviaDB's own. A database whose module is registered neither way is refused when first
/// used (docs/integration.md, "HDAM and PHDAM root order").
#[derive(Debug, Clone)]
pub struct DliConfig {
    pub store: PathBuf,
    /// `store` as the configuration gives it: the name DL/I clients use for it.
    pub store_name: String,
    pub library: PathBuf,
    pub databases: Vec<(String, PathBuf)>,
    pub runtime: Runtime,
    /// Principal and view PSB, for entries that name no tenant (`crate::dli_who`).
    pub views: Vec<(String, PathBuf)>,
    /// Tenant, principal and view PSB.
    pub tenant_views: Vec<(String, String, PathBuf)>,
    /// Module name (or `*`) to its shared library, or `OLVHASH1`.
    pub randomizers: Vec<(String, PathBuf)>,
    /// DL/I programs run through the server ([`crate::dli_programs`]), when configured.
    pub programs: Option<crate::dli_programs::ProgramsConfig>,
    /// The segment mapping (`oliviadb codegen java --emit-json`): with it the replica shows every
    /// field of the mapped segments, not only the DBD's FIELD statements.
    pub mapping: Option<PathBuf>,
}

impl DliConfig {
    /// The section from the configuration's JSON; `rel` resolves its paths.
    pub fn from_json(v: &Value, rel: &dyn Fn(&str) -> PathBuf) -> Result<DliConfig, String> {
        let s = |k: &str| v[k].as_str().map(String::from).ok_or_else(|| format!("dli.{k} missing"));
        let runtime = match v["runtime"].as_str().unwrap_or("ebcdic") {
            "ebcdic" => Runtime::EBCDIC,
            "ascii-be" => Runtime::ASCII_BE,
            "ascii-le" => Runtime::ASCII_LE,
            o => return Err(format!("dli.runtime {o:?}: ebcdic, ascii-be or ascii-le")),
        };
        let pairs = |k: &str| -> Result<Vec<(String, PathBuf)>, String> {
            match &v[k] {
                Value::Null => Ok(vec![]),
                Value::Object(o) => o.iter().map(|(n, p)| p.as_str().map(|p| (n.clone(), rel(p))).ok_or_else(|| format!("dli.{k}.{n}: a path"))).collect(),
                _ => Err(format!("dli.{k}: an object")),
            }
        };
        let mut views = vec![];
        let mut tenant_views = vec![];
        match &v["views"] {
            Value::Null => {}
            Value::Object(o) => {
                for (name, entry) in o {
                    match entry {
                        Value::String(p) => views.push((name.clone(), rel(p))),
                        // A tenant: its principals.
                        Value::Object(principals) => {
                            for (principal, p) in principals {
                                let p = p.as_str().ok_or_else(|| format!("dli.views.{name}.{principal}: a path"))?;
                                tenant_views.push((name.clone(), principal.clone(), rel(p)));
                            }
                        }
                        _ => return Err(format!("dli.views.{name}: a path")),
                    }
                }
            }
            _ => return Err("dli.views: an object".into()),
        }
        // OLVHASH1 is OliviaDB's own module, not a path.
        let randomizers = match &v["randomizers"] {
            Value::Null => vec![],
            Value::Object(o) => o
                .iter()
                .map(|(n, p)| match p.as_str() {
                    Some("OLVHASH1") => Ok((n.clone(), PathBuf::from("OLVHASH1"))),
                    Some(p) if !p.is_empty() && !n.is_empty() => Ok((n.clone(), rel(p))),
                    _ => Err(format!("dli.randomizers.{n}: a shared library's path or \"OLVHASH1\"")),
                })
                .collect::<Result<_, _>>()?,
            _ => return Err("dli.randomizers: an object (module name or \"*\" to a library or \"OLVHASH1\")".into()),
        };
        let programs = match &v["programs"] {
            Value::Null => None,
            p => Some(crate::dli_programs::ProgramsConfig::from_json(p, rel)?),
        };
        if views.is_empty() && tenant_views.is_empty() && programs.is_none() {
            return Err("dli: views (principals and their view PSBs), programs, or both".into());
        }
        let store = s("store")?;
        Ok(DliConfig {
            store: rel(&store),
            store_name: store,
            library: rel(&s("library")?),
            databases: pairs("databases")?,
            runtime,
            views,
            tenant_views,
            randomizers,
            programs,
            mapping: match &v["mapping"] {
                Value::Null => None,
                Value::String(p) => Some(rel(p)),
                _ => return Err("dli.mapping: the path of a mapping file".into()),
            },
        })
    }
}

/// A field of a segment as served: its place in the stored segment and how it is read
/// there, its number and type in the layout of the schema language.
struct FieldDef {
    number: u32,
    lay: FieldLayout,
    ty: Type,
}

/// A segment type as served.
struct SegDef {
    name: String,
    /// The type's path from the root segment type (`PART/STOCK`).
    tpath: String,
    /// Its number in the DBD (SEGM statements from 1).
    code: u16,
    fields: Vec<FieldDef>,
    codec: Codec,
    /// The sequence field's name and length, if any.
    seq: Option<(String, usize)>,
    /// Segments carry an ordinal: no sequence field, or one that is not unique.
    ordinal: bool,
    parent: Option<usize>,
    children: Vec<usize>,
}

struct DbdDef {
    segs: Vec<SegDef>,
}

/// What one principal's view PSB grants in one database.
pub(crate) struct Grant {
    policy: Policy,
    /// Sensitive segment types (SENSEG) to their effective PROCOPT (SENSEG's, else PCB's).
    segs: HashMap<String, String>,
    /// Sensitive segment types with field-level sensitivity (SENFLD or PROCOPT=K).
    field_limited: HashSet<String>,
}

impl Grant {
    fn can_read(&self, seg: &str) -> bool {
        // As the DL/I engine reads PROCOPT: G, and R, D and A that include it. O (with G: GO) and
        // P (path calls) grant no read of their own.
        self.segs.get(seg).is_some_and(|o| o.chars().any(|c| matches!(c, 'G' | 'R' | 'D' | 'A')))
    }

    /// The key field of `d` when the view masks it: such a segment is addressed by a sealed name,
    /// never by its key.
    fn withheld_key<'a>(&self, d: &'a SegDef) -> Option<&'a str> {
        let (field, _) = d.seq.as_ref()?;
        self.policy.mask_of(&format!("{}.{field}", d.name)).is_some().then_some(field.as_str())
    }

    /// The key field of `d` when the view leaves it out of its SENFLD list. The key is answered
    /// all the same, as DL/I gives a program the concatenated key in the key feedback area whatever
    /// fields it is sensitive to (IMS 15.3 Application Programming, "Key sensitivity" and the DB PCB
    /// mask's "Key Feedback Area"; Database Administration, "Retrieving segments using field-level
    /// sensitivity",
    /// https://www.ibm.com/docs/en/SSEPH2_15.3.0/pdf/IMS_15.3_Application_Programming.pdf,
    /// https://www.ibm.com/docs/en/SSEPH2_15.3.0/pdf/IMS_15.3_Database_Administration.pdf).
    fn unlisted_key<'a>(&self, d: &'a SegDef) -> Option<&'a str> {
        let (field, _) = d.seq.as_ref()?;
        (!self.policy.sees_attr(&format!("{}.{field}", d.name))).then_some(field.as_str())
    }

    fn can_insert(&self, seg: &str) -> bool {
        self.segs.get(seg).is_some_and(|o| o.chars().any(|c| matches!(c, 'I' | 'A')))
    }
}

/// What a sealed name is made for and opened with: the caller's view of one database. A name
/// opens only for the same tenant, principal, database and segment type.
#[derive(Clone, Copy)]
struct Names<'a> {
    g: &'a Grant,
    tkey: &'a [u8; 32],
    principal: &'a str,
    dbd: &'a str,
}

impl Names<'_> {
    fn aad(&self, d: &SegDef) -> String {
        format!("dli-name\0{}\0{}\0{}", self.principal, self.dbd, d.name)
    }
}

/// What a sealed name begins with.
const SEALED: char = '~';

/// The served DL/I databases.
pub struct Dli {
    src: Arc<ReplicaSource>,
    /// The DL/I system, held for as long as the server runs (it holds its stores), with the
    /// programs scheduled on it.
    engine: Arc<Engine>,
    store_name: String,
    /// DL/I programs run through the server, when configured.
    pub programs: Option<crate::dli_programs::ProgramsConfig>,
    dbds: HashMap<String, DbdDef>,
    /// Principal to database to grant, for entries that name no tenant.
    views: HashMap<String, HashMap<String, Grant>>,
    /// (tenant, principal) to database to grant.
    tenant_views: HashMap<(String, String), HashMap<String, Grant>>,
    /// The old-form entries, as [`crate::dli_who::notices`] takes them.
    untenanted: Vec<(&'static str, String, String)>,
    rt: Runtime,
    /// `dli.mapping`: the columns of the SQL projection of the segments it covers.
    mapping: Option<oliviadb_dli_view::mapping::Mapping>,
    /// Last twin position per `(db_ix, key_prefix)` carried across bulk load batches,
    /// invalidated per store whenever `db.last_ts()` changes outside `bulk_load`.
    bulk_twins: Mutex<bulk::BulkTwinCache>,
    /// Cumulative iterator steps performed by bulk-load twin chain scans (for tests/diagnostics).
    bulk_twin_scans: AtomicU64,
}

/// The segments whose copybook is not as long as the segment (the bytes past its end are in no
/// field): the database and what to say. A mapping's `bytes` is the DBD's, or it is refused.
fn length_differences(m: &oliviadb_dli_view::mapping::Mapping) -> impl Iterator<Item = (&str, String)> {
    m.databases.iter().flat_map(|d| {
        d.segments.iter().filter_map(|s| {
            let n = s.record_bytes.filter(|n| *n != s.bytes)?;
            Some((d.dbd.as_str(), format!("dli.mapping: {}.{}: the copybook describes {n} bytes, the DBD's BYTES= is {}", d.dbd, s.name, s.bytes)))
        })
    })
}

/// The layout type of a character field of `n` bytes. A string's length in the layout is in
/// bytes of UTF-8, and a byte of either code page is up to two of them
/// (OliviaDB/oliviadb#996).
fn text_type(n: usize) -> Type {
    Type::String { len: 2 * n as u32, collation: None, chars: false }
}

/// How a field of TYPE= `t` and `n` bytes is read in the segment and typed in the layout.
fn typing(t: u8, n: usize) -> (Enc, Type) {
    match t {
        b'C' => (Enc::Char, text_type(n)),
        // Packed decimal of n bytes holds 2n-1 digits; i128 arithmetic holds 38.
        b'P' if (1..=19).contains(&n) => (Enc::Packed { scale: 0, signed: true }, Type::Decimal { precision: (2 * n - 1) as u8, scale: 0 }),
        b'H' if n == 2 => (Enc::Binary { scale: 0, signed: true, native: false }, Type::Int { bits: 16, signed: true }),
        b'F' if n == 4 => (Enc::Binary { scale: 0, signed: true, native: false }, Type::Int { bits: 32, signed: true }),
        _ => (Enc::Hex, Type::Bytes(n as u32)),
    }
}

/// The type of a field of the mapping (`oliviadb codegen java --emit-json`) in the layout of
/// the schema language.
fn mapped_type(dbd: &str, seg: &str, f: &FieldLayout) -> Result<Type, String> {
    let digits = |n: usize| -> Result<u8, String> {
        u8::try_from(n)
            .ok()
            .filter(|&d| (1..=38).contains(&d))
            .ok_or_else(|| format!("dli.mapping: {dbd}.{seg}.{}: {n} digits are more than the 38 a decimal holds", f.name))
    };
    Ok(match f.enc {
        Enc::Char => text_type(f.len),
        Enc::Hex => Type::Bytes(f.len as u32),
        Enc::Packed { scale, .. } => Type::Decimal { precision: digits(2 * f.len - 1)?, scale },
        // A separate sign is a byte of its own, not a digit.
        Enc::Zoned { scale, separate, .. } => Type::Decimal { precision: digits(f.len - usize::from(separate))?, scale },
        Enc::Binary { scale: 0, signed, .. } if matches!(f.len, 2 | 4 | 8) && (signed || f.len < 8) => Type::Int { bits: (f.len * 8) as u8, signed },
        Enc::Binary { scale, .. } => Type::Decimal { precision: digits(if f.len >= 8 { 19 + usize::from(f.len > 8) } else { f.len * 2 + 1 })?, scale },
    })
}

fn seg_def(dbd: &Dbd, i: usize, mapped: Option<&oliviadb_dli_view::mapping::SegMap>) -> Result<SegDef, String> {
    let s = &dbd.segments[i];
    let mut fields = vec![];
    let mut nt = NodeType::new(&s.name);
    let mut push = |fields: &mut Vec<FieldDef>, lay: FieldLayout, ty: Type| {
        let number = fields.len() as u32 + 1;
        nt.fields.push(Field {
            pin: Default::default(),
            renamed_from: vec![],
            former: vec![],
            number,
            name: lay.name.clone(),
            ty: ty.clone(),
            optional: false,
            backfill: None,
            auto_time: false,
            acyclic: false,
            pii: None,
            label: None,
            description: None,
            ims: None,
        });
        fields.push(FieldDef { number, lay, ty });
    };
    match mapped {
        Some(m) => {
            if m.bytes != s.bytes {
                return Err(format!(
                    "dli.mapping: {}.{} is {} bytes in the mapping and BYTES={} in the DBD: the mapping is out of date",
                    dbd.name, s.name, m.bytes, s.bytes
                ));
            }
            for lay in oliviadb_dli_view::mapping::seg_layout_with_variants(m).fields {
                let ty = mapped_type(&dbd.name, &s.name, &lay)?;
                push(&mut fields, lay, ty);
            }
        }
        None => {
            for f in s.fields.iter().filter(|f| !f.name.starts_with('/')) {
                let (enc, ty) = typing(f.ftype, f.len);
                push(&mut fields, FieldLayout { name: f.name.clone(), offset: f.start, len: f.len, enc, description: None, labels: vec![], cond: None }, ty);
            }
        }
    }
    let codec = Codec::of(&nt).map_err(|e| format!("{}.{}: {e}", dbd.name, s.name))?;
    let tpath = dbd.path(i).iter().map(|&j| dbd.segments[j].name.clone()).collect::<Vec<_>>().join("/");
    let children = (0..dbd.segments.len()).filter(|&j| dbd.segments[j].parent == Some(i)).collect();
    Ok(SegDef {
        name: s.name.clone(),
        tpath,
        code: i as u16 + 1,
        fields,
        codec,
        seq: s.seq_field().map(|f| (f.name.clone(), f.len)),
        ordinal: !s.unique_key(),
        parent: s.parent,
        children,
    })
}

/// The layout the replica reads a segment with: the FIELD statements as [`typing`] reads them.
fn seg_layout(d: &SegDef) -> SegLayout {
    SegLayout { fields: d.fields.iter().map(|f| f.lay.clone()).collect(), derived: vec![], description: None }
}

/// [`seg_layout`] without the fields of REDEFINES variants: what the replica reads.
fn replica_layout(d: &SegDef) -> SegLayout {
    SegLayout { fields: d.fields.iter().filter(|f| f.lay.cond.is_none()).map(|f| f.lay.clone()).collect(), derived: vec![], description: None }
}

/// The ordinal of twin `n` (from 1) in bijective base-255 digits 0x01..=0xFF.
fn ordinal(mut n: u32) -> Vec<u8> {
    let mut v = vec![];
    while n > 0 {
        let r = (n - 1) % 255;
        v.push(r as u8 + 1);
        n = (n - 1) / 255;
    }
    v.reverse();
    v
}

fn ordinal_of(digits: &[u8]) -> Option<u32> {
    if digits.is_empty() || digits.len() > 4 || digits.contains(&0) {
        return None;
    }
    digits.iter().try_fold(0u32, |n, &d| n.checked_mul(255)?.checked_add(d as u32))
}

fn hex_lower(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(h: &str) -> Option<Vec<u8>> {
    oliviadb_core::sha256::unhex(h)
}

/// The `x:` text of bytes that are not a value of their field's type.
fn x_text(b: &[u8]) -> String {
    format!("x:{}", b.iter().map(|x| format!("{x:02X}")).collect::<String>())
}

/// A field's value from the segment's bytes, as the layout's type: `Err` with the `x:` text
/// when the bytes are not a value of it (or are not all in the segment).
fn typed(f: &FieldDef, data: &[u8], rt: Runtime) -> Result<Json, String> {
    let Some(b) = data.get(f.lay.offset..f.lay.offset + f.lay.len) else {
        return Err(x_text(data.get(f.lay.offset.min(data.len())..).unwrap_or(&[])));
    };
    match (&f.lay.enc, &f.ty) {
        (Enc::Char, Type::String { len, .. }) => {
            let s: String = rt.charset.decode(b).iter().map(|&c| c as char).collect();
            let t = s.trim_end_matches(' ');
            if t.chars().any(|c| (c as u32) < 0x20 || (0x7F..0xA0).contains(&(c as u32))) || t.len() > *len as usize {
                return Err(x_text(b));
            }
            Ok(Json::Str(t.to_string()))
        }
        (Enc::Hex, _) => Ok(Json::Str(hex_lower(b))),
        (_, Type::Int { .. }) => {
            let t = decode(&f.lay, b, rt);
            t.parse::<i64>().map(Json::Int).map_err(|_| x_text(b))
        }
        _ => {
            let t = decode(&f.lay, b, rt);
            if t.starts_with("x:") { Err(x_text(b)) } else { Ok(Json::Str(t)) }
        }
    }
}

/// A field of a node as the caller gets it.
enum Val {
    Shown(Json),
    /// Masked by the view, or a value that is not of its type (its `x:` text), possibly masked.
    Text(String),
    Hidden,
}

/// One node of an answer, for both front ends.
struct Out {
    depth: usize,
    seg: usize,
    /// The node's path segment (`key`, `key~ord` or `~ord`) and the key object.
    text: String,
    key: Map<String, Value>,
    comp: Vec<u8>,
    vals: Vec<Val>,
    /// Variant discriminators whose value no rule selects ([`Dli::unmatched`]).
    unmatched: Vec<(String, Option<String>)>,
    /// The granted child listings (tree reads of a type with children).
    lists: Option<Vec<usize>>,
}

/// A parsed path: the database, the segments named (type and text), and a trailing type
/// (a listing).
struct Req {
    dbd: String,
    elems: Vec<(String, String)>,
    listing: Option<String>,
}

/// A read's failure as a problem: damaged data is named as such, not as a fault of the server.
fn read_error(e: String) -> Problem {
    if e.contains(oliviadb_dli::store::BAD_PATH_KEY) { Problem::new(500, "data-damaged", e) } else { internal(e) }
}

fn parse_path(p: &str) -> Result<Req, Problem> {
    let parts: Vec<&str> = p.split('/').collect();
    if parts.iter().any(|x| x.is_empty()) {
        return Err(Problem::new(404, "not-found", format!("{p}: not a DL/I path (DBD/SEG/key/...)")));
    }
    let dbd = crate::pct(parts[0]);
    let mut elems = vec![];
    let mut i = 1;
    while i + 1 < parts.len() {
        elems.push((crate::pct(parts[i]), parts[i + 1].to_string()));
        i += 2;
    }
    let listing = (i < parts.len()).then(|| crate::pct(parts[i]));
    if elems.is_empty() && listing.is_none() {
        return Err(Problem::new(404, "not-found", format!("{p}: name a segment type of {dbd}")));
    }
    Ok(Req { dbd, elems, listing })
}

/// Percent-decoding of a path segment (no `+` for space: keys keep their pluses).
fn unpct(s: &str) -> String {
    crate::pct(&s.replace('+', "%2B"))
}

impl Dli {
    /// Open the DL/I system and every store of the databases the views name, holding them
    /// exclusively; compile the view PSBs. Fails when a store is held by another process.
    pub fn open(cfg: &DliConfig) -> Result<Dli, String> {
        Dli::open_with(cfg, None)
    }

    /// [`Dli::open`] with a block cache of `cache_bytes` for the stores (the configuration's
    /// `cache_mb`; else the engine's default).
    pub fn open_with(cfg: &DliConfig, cache_bytes: Option<usize>) -> Result<Dli, String> {
        Dli::open_on(cfg, cache_bytes, None)
    }

    /// Leave the record of each DL/I store before the server exits ([`System::record_close`]).
    pub fn record_close(&self) -> Result<(), String> {
        self.engine.with_system(|sys| sys.record_close()).map_err(|e| e.to_string())
    }

    /// [`Dli::open_with`] on the process's node (one block cache and one memtable budget for
    /// every tree of the server) when `node` is given; `cache_bytes` is then not used.
    pub fn open_on(cfg: &DliConfig, cache_bytes: Option<usize>, node: Option<std::sync::Arc<oliviadb_core::Node>>) -> Result<Dli, String> {
        let store = cfg.store.to_str().ok_or("dli.store: not UTF-8")?;
        let mut so = oliviadb_dli::store_options(cache_bytes);
        so.node = node;
        let mut sys = System::open(OsVfs::arc(), store, so).map_err(|e| format!("dli.store {store}: {e}"))?;
        for (name, lib) in &cfg.randomizers {
            oliviadb_dli_serve::rmlib::register(&mut sys, name, lib).map_err(|e| format!("dli.randomizers.{name}: {e}"))?;
        }
        let opts = oliviadb_dli_serve::Options {
            libraries: vec![cfg.library.clone()],
            lock_timeout: cfg.programs.as_ref().and_then(|p| p.lock_timeout),
            record_prefetch_bytes: cfg.programs.as_ref().and_then(|p| p.record_prefetch_bytes),
            pattern_bytes: cfg.programs.as_ref().and_then(|p| p.pattern_bytes),
            schema: cfg.programs.as_ref().and_then(|p| p.profiles.clone()),
            staging: cfg.programs.as_ref().is_some_and(|p| p.staging),
            // Test hook (as `oliviadb serve`'s): `before-commit` or `after-commit` ends the
            // process at the next commit point asked for with a sequence number.
            abort_at: std::env::var("OLIVIADB_SERVE_ABORT").ok().filter(|v| !v.is_empty()),
            ..Default::default()
        };
        let engine = Engine::new(sys, opts).map_err(|e| format!("dli.library {}: {e}", cfg.library.display()))?;
        for (d, p) in &cfg.databases {
            let p = p.to_str().ok_or("dli.databases: a path that is not UTF-8")?;
            engine.with_system(|sys| sys.map_database(d, p)).map_err(|e| format!("dli.databases.{d}: {e}"))?;
        }
        // The library is read now: a grant of a PSB it does not hold would only be refused when
        // a program schedules it.
        if let Some(pr) = &cfg.programs {
            let own = pr.grants.iter().map(|(p, g)| (p.clone(), g));
            let mut all: Vec<_> = own.chain(pr.tenant_grants.iter().map(|((t, p), g)| (format!("{t}.{p}"), g))).collect();
            all.sort();
            for (who, psbs) in all {
                for name in psbs {
                    engine
                        .with_system(|sys| sys.need_psb(name).map(drop))
                        .map_err(|e| format!("dli.programs.grants.{who}: PSB {name} is not in the library {}: {e}", cfg.library.display()))?;
                }
            }
        }
        if engine.with_system(|sys| sys.damage_noted()) {
            eprintln!("oliviadb-server warning: dli: {}", oliviadb_dli::check::DAMAGE_WARNING);
        }
        for line in engine.with_system(oliviadb_dli::check::stale_unit_warnings) {
            eprintln!("oliviadb-server warning: dli: {line}");
        }
        let mut psbs = vec![];
        let mut served: Vec<String> = vec![];
        let entries = cfg.views.iter().map(|(p, f)| (None, p, f)).chain(cfg.tenant_views.iter().map(|(t, p, f)| (Some(t), p, f)));
        for (tenant, principal, file) in entries {
            let text = std::fs::read_to_string(file).map_err(|e| format!("dli.views.{principal}: {}: {e}", file.display()))?;
            let psb = AgentPsb::parse(&text).map_err(|e| format!("dli.views.{principal}: {}: {e}", file.display()))?;
            for pcb in &psb.psb.pcbs {
                if !served.contains(&pcb.dbd) {
                    served.push(pcb.dbd.clone());
                }
            }
            psbs.push(((tenant.cloned(), principal.clone()), psb));
        }
        let mapping = match &cfg.mapping {
            Some(p) => Some(
                std::fs::read_to_string(p)
                    .map_err(|e| format!("dli.mapping: {}: {e}", p.display()))
                    .and_then(|t| oliviadb_dli_view::mapping::Mapping::from_json(&t).map_err(|e| format!("dli.mapping: {}: {e}", p.display())))?,
            ),
            None => None,
        };
        for (_, m) in mapping.iter().flat_map(length_differences) {
            eprintln!("oliviadb-server warning: {m}");
        }
        let mut dbds = HashMap::new();
        let mut layouts = HashMap::new();
        let mut replica_layouts = HashMap::new();
        for d in &served {
            let dbd = engine.with_system(|sys| sys.need_dbd(d)).map_err(|e| format!("dli: database {d}: {e}"))?;
            let segs = (0..dbd.segments.len())
                .map(|i| seg_def(&dbd, i, mapping.as_ref().and_then(|m| m.segment(d, &dbd.segments[i].name))))
                .collect::<Result<Vec<_>, _>>()?;
            for s in &segs {
                layouts.insert((d.clone(), s.name.clone()), seg_layout(s));
                replica_layouts.insert((d.clone(), s.name.clone()), replica_layout(s));
            }
            dbds.insert(d.clone(), DbdDef { segs });
        }
        let sys = engine.system().clone();
        let names: Vec<&str> = served.iter().map(String::as_str).collect();
        // Opens every served database's store now: the hold starts at start-up.
        let src = ReplicaSource::new(sys.clone(), &names, cfg.runtime).map_err(|e| format!("dli: {e}"))?.with_layouts(replica_layouts, HashMap::new());
        let mut views = HashMap::new();
        let mut tenant_views = HashMap::new();
        for ((tenant, principal), psb) in psbs {
            let dbd_of = |n: &str| sys.lock().unwrap().need_dbd(n).ok();
            let policies = psb
                .compile_for(&dbd_of, &|d, s| layouts.get(&(d.to_string(), s.to_string())).cloned(), true)
                .map_err(|e| format!("dli.views.{principal}: {e}"))?;
            let mut grants = HashMap::new();
            for (d, policy) in policies {
                if policy.mask_personal_data {
                    return Err(format!("dli.views.{principal}: PDATA (the personal-data masker) is not served over the network API"));
                }
                let mut segs = HashMap::new();
                let mut field_limited = HashSet::new();
                if let Some(pcb) = psb.psb.pcbs.iter().find(|p| p.dbd == d) {
                    for ss in &pcb.sensegs {
                        let opt = ss.procopt.clone().unwrap_or_else(|| pcb.procopt.clone());
                        if !ss.senflds.is_empty() || opt.contains('K') {
                            field_limited.insert(ss.name.clone());
                        }
                        segs.insert(ss.name.clone(), opt);
                    }
                }
                grants.insert(d, Grant { policy, segs, field_limited });
            }
            for (dbd, g) in &grants {
                for d in &dbds[dbd].segs {
                    if g.can_read(&d.name)
                        && g.withheld_key(d).is_none()
                        && let Some(field) = g.unlisted_key(d)
                    {
                        eprintln!(
                            "oliviadb-server: dli.views.{principal}: {dbd}.{}: SENFLD leaves out the key field {field}; it stands in the node's path, as DL/I returns it in the key feedback area (MASK it to withhold it)",
                            d.name
                        );
                    }
                }
            }
            match tenant {
                Some(t) => {
                    tenant_views.insert((t, principal), grants);
                }
                None => {
                    views.insert(principal, grants);
                }
            }
        }
        Ok(Dli {
            src: Arc::new(src),
            engine,
            store_name: cfg.store_name.clone(),
            programs: cfg.programs.clone(),
            dbds,
            views,
            tenant_views,
            untenanted: {
                let mut u: Vec<(&str, String, String)> = vec![];
                u.extend(cfg.views.iter().map(|(p, f)| ("dli.views", p.clone(), Value::from(f.display().to_string()).to_string())));
                if let Some(pr) = &cfg.programs {
                    u.extend(pr.grants.iter().map(|(p, g)| ("dli.programs.grants", p.clone(), Value::from(g.clone()).to_string())));
                }
                u.sort();
                u
            },
            rt: cfg.runtime,
            mapping,
            bulk_twins: Mutex::new(bulk::BulkTwinCache::default()),
            bulk_twin_scans: AtomicU64::new(0),
        })
    }

    /// Cumulative iterator seek/next steps spent scanning twin chains during DL/I bulk loads.
    pub fn bulk_twin_scans(&self) -> u64 {
        self.bulk_twin_scans.load(Ordering::Relaxed)
    }

    /// The DL/I engine (the system and the programs scheduled on it).
    pub fn engine(&self) -> &Arc<Engine> {
        &self.engine
    }

    /// The character set of the databases' text (NULLVAL of a secondary index, the check).
    pub fn charset(&self) -> oliviadb_dli::ebcdic::Charset {
        self.rt.charset
    }

    /// The store's name for DL/I clients (`dli.store` as configured).
    pub fn store_name(&self) -> &str {
        &self.store_name
    }

    /// What `/v1/admin/check` says of `dli.mapping` (see `length_differences`).
    pub fn mapping_findings(&self) -> Vec<(&str, String)> {
        self.mapping.iter().flat_map(length_differences).collect()
    }

    /// What the trees of the DL/I store run with, under the names `/metrics` labels them:
    /// `dli` for the system's own store, `dli/<directory>` for a database mapped to its own.
    pub(crate) fn tree_options(&self, cache_bytes: Option<usize>) -> Vec<(String, oliviadb_memory::tuning::EffectiveOptions)> {
        self.engine.read_system(|sys| {
            sys.trees()
                .map(|(path, db)| {
                    let name = match path.and_then(|p| std::path::Path::new(p).file_name()) {
                        Some(n) => format!("dli/{}", n.to_string_lossy().replace(['"', '\\', '\n'], "_")),
                        None => "dli".to_string(),
                    };
                    (name, oliviadb_memory::tuning::EffectiveOptions::of(db, cache_bytes))
                })
                .collect()
        })
    }

    /// The served databases' names.
    /// A source for the SQL projection of data described by a DBD/PSB (docs/sql.md, "Beside
    /// DL/I programs"): the databases `dbds` read from the system the programs write, each
    /// statement at one committed version, so it never sees a unit of work that has not
    /// reached its sync point and never waits for a program's locks.
    pub fn sql_source(&self, dbds: &[&str]) -> Result<ReplicaSource, String> {
        // With `dli.mapping` the columns are the copybook's fields (docs/sql.md, "Columns from
        // the copybook"), typed by the PICTURE as the network API types them; reads and the
        // writes of the SQL session use the same layout.
        let mut layouts = HashMap::new();
        if let Some(m) = &self.mapping {
            let mut sys = self.engine.system().lock().unwrap();
            for d in dbds {
                let dbd = sys.need_dbd(d).map_err(|e| format!("dli: database {d}: {e}"))?;
                for (i, s) in dbd.segments.iter().enumerate() {
                    if let Some(sm) = m.segment(d, &s.name) {
                        layouts.insert((d.to_string(), s.name.clone()), seg_layout(&seg_def(&dbd, i, Some(sm))?));
                    }
                }
            }
        }
        Ok(ReplicaSource::new(self.engine.system().clone(), dbds, self.rt)?.with_layouts(layouts, HashMap::new()))
    }

    pub fn databases(&self) -> Vec<String> {
        let mut v: Vec<String> = self.dbds.keys().cloned().collect();
        v.sort();
        v
    }

    /// A segment's text from the replica's path element: the key text, `~` and the ordinal.
    fn text_of(&self, d: &SegDef, e: &PathElem) -> (String, Map<String, Value>, Vec<u8>) {
        let mut key = Map::new();
        let mut text = String::new();
        let mut comp = d.code.to_be_bytes().to_vec();
        if let (Some((name, len)), Some(k)) = (&d.seq, &e.key) {
            text.push_str(&pct_encode(k));
            key.insert(name.clone(), json!(k));
            let part =
                oliviadb_core::typedkey::KeyPart { ty: oliviadb_core::typedkey::PartType::String(oliviadb_core::typedkey::Collation::Binary), desc: false };
            let _ = len;
            // A string part encodes any text (path-keys.md format 2).
            oliviadb_core::typedkey::encode(&mut comp, &part, &oliviadb_core::typedkey::KeyValue::Str(k.clone())).expect("a string key part");
        }
        if d.ordinal {
            let o = ordinal(e.nth.max(1));
            let h = hex_lower(&o);
            text.push('~');
            text.push_str(&h);
            key.insert("~".into(), json!(h));
            comp.extend_from_slice(&o);
            comp.push(0);
        }
        (text, key, comp)
    }

    /// [`Dli::text_of`] as the view shows it: where the view withholds the key, the text, the
    /// `key` object and the composite key hold a sealed name instead.
    fn named(&self, d: &SegDef, e: &PathElem, n: Names<'_>) -> (String, Map<String, Value>, Vec<u8>) {
        let (text, key, comp) = self.text_of(d, e);
        let Some(field) = n.g.withheld_key(d) else { return (text, key, comp) };
        let name = format!("{SEALED}{}", crate::native::seal_cursor(n.tkey, n.aad(d).as_bytes(), text.as_bytes()));
        let mut comp = d.code.to_be_bytes().to_vec();
        let part = oliviadb_core::typedkey::KeyPart { ty: oliviadb_core::typedkey::PartType::String(oliviadb_core::typedkey::Collation::Binary), desc: false };
        oliviadb_core::typedkey::encode(&mut comp, &part, &oliviadb_core::typedkey::KeyValue::Str(name.clone())).expect("a string key part");
        (name.clone(), Map::from_iter([(field.to_string(), json!(name))]), comp)
    }

    /// The element a caller's segment text names: where the view withholds the key, only a
    /// sealed name of this view does, never the key itself.
    fn address(&self, d: &SegDef, raw: &str, n: Names<'_>) -> Option<PathElem> {
        if n.g.withheld_key(d).is_none() {
            return self.elem_of(d, raw);
        }
        let sealed = crate::pct(raw);
        let text = crate::native::open_cursor(n.tkey, n.aad(d).as_bytes(), sealed.strip_prefix(SEALED)?)?;
        self.elem_of(d, std::str::from_utf8(&text).ok()?)
    }

    /// The replica's path element of a requested segment text of type `d`.
    fn elem_of(&self, d: &SegDef, raw: &str) -> Option<PathElem> {
        if let Some(n) = raw.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            // A position: only for a type without a sequence field.
            let n: u32 = n.parse().ok().filter(|&n| n > 0)?;
            return d.seq.is_none().then(|| PathElem { ty: d.name.clone(), key: None, nth: n });
        }
        let (k, nth) = match raw.rfind('~') {
            Some(i) if d.ordinal => (&raw[..i], ordinal_of(&unhex(&raw[i + 1..])?)?),
            Some(_) => return None,
            None if d.ordinal => return None,
            None => (raw, 1),
        };
        match &d.seq {
            Some(_) => Some(PathElem { ty: d.name.clone(), key: Some(unpct(k)), nth }),
            None if k.is_empty() => Some(PathElem { ty: d.name.clone(), key: None, nth }),
            None => None,
        }
    }

    /// Refuses a key the data's code page cannot hold (OliviaDB/oliviadb#938): it is not
    /// looked up.
    fn check_key(&self, d: &SegDef, e: &PathElem) -> Result<(), Problem> {
        if let (Some(k), Some((name, _))) = (&e.key, &d.seq)
            && d.fields.iter().any(|f| f.lay.name == *name && matches!(f.lay.enc, oliviadb_dli_view::layout::Enc::Char))
            && let Some(why) = oliviadb_dli::ebcdic::outside_code_page(k, self.rt.charset)
        {
            return Err(inv(format!("{}.{name}: {why}", d.name)));
        }
        Ok(())
    }

    /// The fields of a node as `g` grants them, and the `SEG.FIELD` texts its row predicates
    /// read (unmasked).
    fn values(&self, d: &SegDef, g: &Grant, data: &[u8], tkey: &[u8; 32]) -> (Vec<Val>, Vec<(String, String)>) {
        let mut vals = vec![];
        let mut attrs = vec![];
        for f in &d.fields {
            let attr = format!("{}.{}", d.name, f.lay.name);
            // A REDEFINES variant's field is shown only for records its rule selects.
            if let Some(c) = &f.lay.cond
                && !self.selects(d, c, data)
            {
                vals.push(Val::Hidden);
                continue;
            }
            let v = typed(f, data, self.rt);
            let text = match &v {
                Ok(j) => crate::native::text_of(j),
                Err(x) => x.clone(),
            };
            // A segment too short for the field has no value of it for a row rule to judge.
            if data.get(f.lay.offset..f.lay.offset + f.lay.len).is_some() {
                attrs.push((attr.clone(), text.clone()));
            }
            vals.push(if !g.policy.sees_attr(&attr) {
                Val::Hidden
            } else if let Some(h) = g.policy.mask_of(&attr) {
                Val::Text(oliviadb_memory::policy::mask_value(h, &text, tkey))
            } else {
                match v {
                    Ok(j) => Val::Shown(j),
                    Err(x) => Val::Text(x),
                }
            });
        }
        (vals, attrs)
    }

    /// The text of discriminator field `name` in `data`, as the mapping's rules give values.
    fn discriminator(&self, d: &SegDef, name: &str, data: &[u8]) -> Option<String> {
        let f = d.fields.iter().find(|f| f.lay.name == name && f.lay.cond.is_none())?;
        let v = typed(f, data, self.rt).ok()?;
        Some(crate::native::text_of(&v).trim().to_string())
    }

    /// Whether the rule `c` of a variant selects the record `data`.
    fn selects(&self, d: &SegDef, c: &oliviadb_dli_view::layout::Cond, data: &[u8]) -> bool {
        self.discriminator(d, &c.field, data).is_some_and(|t| c.values.iter().any(|v| v.trim() == t))
    }

    /// The discriminators of the segment's REDEFINES variants whose value in `data` no rule
    /// selects, with the value (None when the view does not show the discriminator).
    fn unmatched(&self, d: &SegDef, g: &Grant, data: &[u8]) -> Vec<(String, Option<String>)> {
        let mut out: Vec<(String, Option<String>)> = vec![];
        for f in &d.fields {
            let Some(c) = &f.lay.cond else { continue };
            if out.iter().any(|(n, _)| *n == c.field) {
                continue;
            }
            let any = d.fields.iter().filter_map(|x| x.lay.cond.as_ref()).filter(|x| x.field == c.field).any(|x| self.selects(d, x, data));
            if !any {
                let attr = format!("{}.{}", d.name, c.field);
                let shown = g.policy.sees_attr(&attr) && g.policy.mask_of(&attr).is_none();
                out.push((c.field.clone(), if shown { self.discriminator(d, &c.field, data) } else { None }));
            }
        }
        out
    }

    fn grant<'a>(&'a self, caller: &Caller, dbd: &str) -> Result<(&'a DbdDef, &'a Grant), Problem> {
        let v = self
            .view_of(caller)
            .ok_or_else(|| Problem::new(403, "forbidden", format!("no DL/I view (PSB) is configured for principal {}", caller.identity.principal)))?;
        match (self.dbds.get(dbd), v.get(dbd)) {
            (Some(d), Some(g)) => Ok((d, g)),
            _ => Err(Problem::new(404, "not-found", format!("{dbd}: no such DL/I database"))),
        }
    }

    /// The nodes of a read and its version, the base path of its depth-0 nodes, and the next
    /// page of a listing.
    /// The view of `caller`: that of its tenant, else an old-form entry bound to its tenant
    /// ([`crate::dli_who::enter`] for this request).
    pub(crate) fn view_of(&self, caller: &Caller) -> Option<&HashMap<String, Grant>> {
        let (tenant, principal) = (&caller.identity.tenant, &caller.identity.principal);
        let old = || crate::dli_who::bound_is(tenant).then(|| self.views.get(principal)).flatten();
        self.tenant_views.get(&(tenant.clone(), principal.clone())).or_else(old)
    }

    /// Whether the caller's view reaches the database `name`.
    pub(crate) fn views_database(&self, caller: &Caller, name: &str) -> bool {
        self.view_of(caller).is_some_and(|v| v.contains_key(name))
    }

    /// Whether a program with PSB `name` may change data ([`crate::dli_programs::may_update`]);
    /// a PSB the library does not have is left to the schedule to refuse.
    pub(crate) fn psb_updates(&self, name: &str) -> bool {
        self.engine.with_system(|sys| sys.need_psb(name).is_ok_and(|p| crate::dli_programs::may_update(&p)))
    }

    /// What the configuration check and the start say about `dli`, under the identities in
    /// force: each entry that names no tenant, and each API key granted a PSB that changes data
    /// without the read or the write scope. `true`: a warning (something is refused).
    pub fn notices(&self, app: &crate::App) -> Vec<(bool, String)> {
        let keys = app.api_keys();
        let bound = crate::dli_who::bound_tenant(&keys, app.auth.jwt.as_ref());
        let mut out: Vec<(bool, String)> = crate::dli_who::notices(&bound, &self.untenanted).into_iter().map(|m| (bound.is_err(), m)).collect();
        out.extend(self.unnamed_tenants(&keys, app.auth.jwt.as_ref()));
        out.extend(self.left_out_keys(&keys, bound.as_ref().ok().map(|(t, _)| t.as_str())).into_iter().map(|m| (false, m)));
        let Some(programs) = &self.programs else { return out };
        let bound = bound.ok().map(|(t, _)| t);
        use oliviadb_mcp::Profile::{Admin, Memory, MemoryAudit, Read};
        for k in keys.iter() {
            let held = &k.identity.profiles;
            let missing = match (held.contains(&Read), held.contains(&Memory)) {
                (true, true) => continue,
                (true, false) => "no write scope",
                (false, true) => "no read scope",
                (false, false) => "no read and no write scope",
            };
            let (tenant, principal) = (&k.identity.tenant, &k.identity.principal);
            let psbs: Vec<&str> = programs.granted(tenant, principal, bound.as_deref()).into_iter().filter(|p| self.psb_updates(p)).collect();
            if psbs.is_empty() {
                continue;
            }
            // The line to take: what the key has, and both scopes such a PSB needs.
            let scopes: Vec<&str> = [(Read, "read"), (Memory, "write"), (Admin, "admin"), (MemoryAudit, "memory_audit")]
                .into_iter()
                .filter(|(p, _)| matches!(p, Read | Memory) || held.contains(p))
                .map(|(_, name)| name)
                .collect();
            out.push((
                true,
                format!(
                    "API key {} (tenant {tenant}, principal {principal}) is granted {}, which can change data, and has {missing}: DLI_SCHEDULE answers 403; give the key \"scopes\": {}",
                    crate::auth::key_label(k),
                    psbs.join(" "),
                    Value::from(scopes)
                ),
            ));
        }
        out
    }

    /// The entries for a tenant that no API key and no `jwt.default_tenant` names, most often
    /// a typo. With a `jwt` block a token may name it, so it is told as information then.
    fn unnamed_tenants(&self, keys: &[crate::auth::ApiKey], jwt: Option<&crate::auth::JwtConfig>) -> Vec<(bool, String)> {
        let mut named: std::collections::BTreeSet<&str> = keys.iter().map(|k| k.identity.tenant.as_str()).collect();
        named.extend(jwt.and_then(|j| j.default_tenant.as_deref()));
        let views = self.tenant_views.keys().map(|(t, _)| ("dli.views", t.as_str()));
        let grants = self.programs.iter().flat_map(|p| p.tenant_grants.keys()).map(|(t, _)| ("dli.programs.grants", t.as_str()));
        let unnamed: std::collections::BTreeSet<(&str, &str)> = views.chain(grants).filter(|(_, t)| !named.contains(t)).collect();
        let have = if named.is_empty() { "none".to_string() } else { named.into_iter().collect::<Vec<_>>().join(", ") };
        let then = if jwt.is_some() { "only a token that names it gets these grants" } else { "it grants nothing to anyone" };
        unnamed
            .into_iter()
            .map(|(section, t)| {
                (jwt.is_none(), format!("{section}.{t} is for tenant {t}, which no API key and no jwt.default_tenant names (they name: {have}): {then}"))
            })
            .collect()
    }

    /// The API keys whose principal has entries of a section for other tenants only.
    fn left_out_keys(&self, keys: &[crate::auth::ApiKey], bound: Option<&str>) -> std::collections::BTreeSet<String> {
        let views: Vec<(&str, &str)> = self.tenant_views.keys().map(|(t, p)| (t.as_str(), p.as_str())).collect();
        let grants: Vec<(&str, &str)> = self.programs.iter().flat_map(|p| p.tenant_grants.keys()).map(|(t, p)| (t.as_str(), p.as_str())).collect();
        let mut out = std::collections::BTreeSet::new();
        for k in keys {
            let (tenant, principal) = (k.identity.tenant.as_str(), k.identity.principal.as_str());
            for (section, entries) in [("dli.views", &views), ("dli.programs.grants", &grants)] {
                let old = bound == Some(tenant) && self.untenanted.iter().any(|(s, p, _)| *s == section && p == principal);
                let others: std::collections::BTreeSet<&str> = entries.iter().filter(|(_, p)| *p == principal).map(|(t, _)| *t).collect();
                if !old && !others.is_empty() && !others.contains(tenant) {
                    let others = others.into_iter().collect::<Vec<_>>().join(", ");
                    out.insert(format!("{section} has nothing for tenant {tenant}, principal {principal}: {principal} is named for tenant {others} only"));
                }
            }
        }
        out
    }

    fn read(&self, caller: &Caller, tkey: &[u8; 32], path: &str, q: &BTreeMap<String, String>, bulk: bool) -> Result<Answer, Problem> {
        let req = parse_path(path)?;
        let (dd, g) = self.grant(caller, &req.dbd)?;
        let nf = || Problem::new(404, "not-found", format!("{path}: not found"));
        let seg_named = |name: &str, parent: Option<usize>| -> Result<usize, Problem> {
            let i = dd.segs.iter().position(|s| s.name == name).ok_or_else(nf)?;
            if dd.segs[i].parent != parent || !g.segs.contains_key(name) {
                return Err(nf());
            }
            if !g.can_read(name) {
                return Err(crate::bulk::forbidden(format!("view PSB has no read PROCOPT for segment {}.{}", req.dbd, name)));
            }
            if bulk && (g.withheld_key(&dd.segs[i]).is_some() || g.unlisted_key(&dd.segs[i]).is_some()) {
                return Err(crate::bulk::forbidden("bulk export needs unmasked path keys"));
            }
            Ok(i)
        };
        if bulk && req.listing.is_none() {
            return Err(inv("bulk export path must name a segment type listing"));
        }
        let names = Names { g, tkey, principal: &caller.identity.principal, dbd: &req.dbd };
        let mut elems = vec![];
        let mut parent = None;
        for (ty, raw) in &req.elems {
            let i = seg_named(ty, parent)?;
            let e = self.address(&dd.segs[i], raw, names).ok_or_else(nf)?;
            self.check_key(&dd.segs[i], &e)?;
            elems.push(e);
            parent = Some(i);
        }
        if !bulk {
            refuse_unused(q, req.listing.is_some())?;
        }
        let at = if bulk {
            let requested = q.get("as_of").map(|v| crate::native::parse_as_of(v)).transpose()?;
            let at = requested.unwrap_or_else(|| self.src.version());
            self.bulk_cut(&req.dbd, at)?;
            at
        } else {
            self.src.version()
        };
        let user = &caller.attrs;
        // The segments on the path, checked against the database's row predicates.
        let mut base = req.dbd.clone();
        // The path by its keys, which a listing's cursor is sealed for: a sealed name differs
        // from one answer to the next.
        let mut keyed = req.dbd.clone();
        let mut attrs: Vec<(String, String)> = vec![];
        let mut line = vec![];
        let mut visited = 0;
        let nodes;
        if !elems.is_empty() {
            nodes = self.src.lineage_raw(&req.dbd, &elems, at).map_err(read_error)?.ok_or_else(nf)?;
            visited += nodes.len();
            for n in &nodes {
                let d = &dd.segs[n.seg];
                let (vals, a) = self.values(d, g, &n.data, tkey);
                attrs.extend(a);
                line.push((n, vals));
            }
            let types: Vec<&str> = nodes.last().map_or_else(Vec::new, |n| dd.segs[n.seg].tpath.split('/').collect());
            if !g.policy.admits_path(&attrs, &types, user) {
                return Err(nf());
            }
            for (n, _) in &line[..line.len() - if req.listing.is_some() { 0 } else { 1 }] {
                let d = &dd.segs[n.seg];
                base = format!("{base}/{}/{}", d.name, self.named(d, n.path.last().unwrap(), names).0);
                keyed = format!("{keyed}/{}/{}", d.name, self.text_of(d, n.path.last().unwrap()).0);
            }
        }
        let tree = q.get("tree").is_some_and(|t| t == "true");
        let mut out = vec![];
        let mut next = None;
        match &req.listing {
            None => {
                let (n, vals) = line.pop().unwrap();
                let d = &dd.segs[n.seg];
                if !tree {
                    let (text, key, comp) = self.named(d, n.path.last().unwrap(), names);
                    out.push(Out { depth: 0, seg: n.seg, text, key, comp, vals, unmatched: self.unmatched(d, g, &n.data), lists: None });
                } else {
                    let all = self.src.subtree_raw(&req.dbd, &elems, at).map_err(read_error)?;
                    visited += all.len();
                    self.tree(names, dd, g, user, tkey, &all, elems.len(), attrs, &mut out)?;
                }
            }
            Some(ty) => {
                let i = seg_named(ty, parent)?;
                let limit = match q.get("limit") {
                    None => DEFAULT_LIMIT,
                    Some(l) => l.parse::<usize>().ok().filter(|n| (1..=MAX_LIMIT).contains(n)).ok_or_else(|| inv(format!("limit: 1 to {MAX_LIMIT}")))?,
                };
                let d = &dd.segs[i];
                // What a `next` of a type with ordinals is sealed for.
                let aad = format!("dli-after\0{}\0{keyed}\0{ty}", caller.identity.principal);
                let mut after = match q.get("after").filter(|a| !a.is_empty()) {
                    None => Resume::Start,
                    Some(a) => match a.strip_prefix(CONTINUATION).filter(|_| d.ordinal) {
                        Some(sealed) => Resume::Key(
                            crate::native::open_cursor(tkey, aad.as_bytes(), sealed).ok_or_else(|| inv(format!("after {a:?}: not a next of this listing")))?,
                        ),
                        None => {
                            let e = self.address(d, a, names).ok_or_else(|| inv(format!("after {a:?}: not a segment text of {ty}")))?;
                            self.check_key(d, &e)?;
                            if let (Some(k), Some((name, _))) = (&e.key, &d.seq)
                                && let Some(f) = d.fields.iter().find(|f| f.lay.name == *name)
                                && oliviadb_dli_view::layout::encode(&f.lay, k, self.rt).is_none()
                            {
                                return Err(inv(format!("after {a:?}: not a value of {ty}.{name}")));
                            }
                            // A twin's ordinal says where it is only while it is there.
                            if d.ordinal {
                                let mut p = elems.clone();
                                p.push(e.clone());
                                if self.src.node_key(&req.dbd, &p, at).map_err(read_error)?.is_none() {
                                    return Err(inv(format!("after {a:?}: no {ty} has this text now; list from the start")));
                                }
                            }
                            Resume::Elem(e)
                        }
                    },
                };
                let mut shown = None;
                // Pages of the replica until `limit` nodes pass the row predicates.
                'pages: loop {
                    let from = match &after {
                        Resume::Start => None,
                        Resume::Elem(e) => Some(After::Elem(e)),
                        Resume::Key(k) => Some(After::Key(k)),
                    };
                    let page = self.src.children_raw(&req.dbd, &elems, ty, at, from, limit + 1).map_err(read_error)?;
                    let full = page.len() > limit;
                    for n in &page {
                        visited += 1;
                        let d = &dd.segs[n.seg];
                        let (vals, a) = self.values(d, g, &n.data, tkey);
                        let mut all = attrs.clone();
                        all.extend(a);
                        if let Some(e) = n.path.last() {
                            after = Resume::Elem(e.clone());
                        }
                        if !g.policy.admits_path(&all, &d.tpath.split('/').collect::<Vec<_>>(), user) {
                            continue;
                        }
                        if out.len() == limit {
                            // One more passes: the page is full and has a next one.
                            let last: &Out = out.last().unwrap();
                            next = Some(if d.ordinal {
                                let mut p = elems.clone();
                                p.extend(shown.clone());
                                let k = self.src.node_key(&req.dbd, &p, at).map_err(read_error)?.ok_or_else(|| internal("a listed segment is gone"))?;
                                format!("{CONTINUATION}{}", crate::native::seal_cursor(tkey, aad.as_bytes(), &k))
                            } else {
                                last.text.clone()
                            });
                            break 'pages;
                        }
                        let (text, key, comp) = self.named(d, n.path.last().unwrap(), names);
                        shown = n.path.last().cloned();
                        out.push(Out { depth: 0, seg: n.seg, text, key, comp, vals, unmatched: self.unmatched(d, g, &n.data), lists: None });
                    }
                    if !full {
                        break;
                    }
                }
            }
        }
        if bulk {
            // GC can advance between the replica's independently locked reads. Never
            // return a partial snapshot if its history expired during the page.
            self.bulk_cut(&req.dbd, at)?;
        }
        Ok(Answer { dbd: req.dbd, base, out, next, version: at, listing: req.listing.is_some(), visited })
    }

    fn bulk_cut(&self, dbd: &str, at: u64) -> Result<(), Problem> {
        let mut sys = self.src.system().lock().unwrap();
        let store = sys.store(dbd).map_err(internal)?;
        if at < sys.db_at(store.db_ix).gc_watermark() {
            return Err(Problem::new(410, "gone", "the DL/I export version is older than the versions kept"));
        }
        if at > sys.last_version() {
            return Err(Problem::new(412, "not-yet-visible", "the DL/I export version is newer than the visible version"));
        }
        Ok(())
    }

    pub(crate) fn bulk_read(&self, caller: &Caller, key: &[u8; 32], path: &str, q: &BTreeMap<String, String>) -> Result<Value, Problem> {
        if !path.is_empty() && !path.contains('/') {
            return self.bulk_read_db(caller, key, path, q);
        }
        self.get_json(self.read(caller, key, path, q, true)?)
    }

    /// A subtree (`all`: the node at depth `top` levels and everything under it, in
    /// hierarchic sequence) as the grant shows it: insensitive types and segments that fail
    /// the row predicates are left out with their subtrees.
    #[allow(clippy::too_many_arguments)]
    fn tree(
        &self,
        names: Names<'_>,
        dd: &DbdDef,
        g: &Grant,
        user: &HashMap<String, String>,
        tkey: &[u8; 32],
        all: &[RawNode],
        top: usize,
        above: Vec<(String, String)>,
        out: &mut Vec<Out>,
    ) -> Result<(), Problem> {
        // The row-predicate texts of the open nodes, by level below `top`.
        let mut stack: Vec<Vec<(String, String)>> = vec![];
        let mut skip_below: Option<usize> = None;
        for n in all {
            let level = n.path.len();
            if skip_below.is_some_and(|l| level > l) {
                continue;
            }
            skip_below = None;
            let d = &dd.segs[n.seg];
            if !g.segs.contains_key(&d.name) || !g.can_read(&d.name) {
                skip_below = Some(level);
                continue;
            }

            stack.truncate(level - top);
            let (vals, a) = self.values(d, g, &n.data, tkey);
            // The lineage's texts (the subtree's top node last), then those of the open nodes
            // below the top and this node's own.
            let mut attrs = above.clone();
            if level > top {
                for s in stack.iter().skip(1) {
                    attrs.extend(s.iter().cloned());
                }
                attrs.extend(a.iter().cloned());
            }
            if !g.policy.admits_path(&attrs, &d.tpath.split('/').collect::<Vec<_>>(), user) {
                skip_below = Some(level);
                continue;
            }
            stack.push(a);
            if out.len() == MAX_TREE {
                return Err(inv(format!("the tree has more than {MAX_TREE} segments: list its children instead")));
            }
            let (text, key, comp) = self.named(d, n.path.last().unwrap(), names);
            let lists = (!d.children.is_empty())
                .then(|| d.children.iter().copied().filter(|&c| g.segs.contains_key(&dd.segs[c].name) && g.can_read(&dd.segs[c].name)).collect());
            out.push(Out { depth: level - top, seg: n.seg, text, key, comp, vals, unmatched: self.unmatched(d, g, &n.data), lists });
        }
        Ok(())
    }

    /// `GET /v1/dli/{path}` as JSON.
    pub fn get(&self, caller: &Caller, tkey: &[u8; 32], path: &str, q: &BTreeMap<String, String>) -> Result<Value, Problem> {
        use crate::observability::{ProfileMode, profiled_reply};
        let Some(mode) = crate::observability::profile_mode(caller, q)? else {
            return self.get_json(self.read(caller, tkey, path, q, false)?);
        };
        let (answer, stats) = oliviadb_observe::profile(|| self.read(caller, tkey, path, q, false));
        let answer = answer?;
        let (plan, result) = if mode == ProfileMode::Explain {
            let req = parse_path(path)?;
            let access = match (answer.listing, q.get("tree").is_some_and(|t| t == "true")) {
                (true, _) => "key_range",
                (false, true) => "subtree",
                _ => "point",
            };
            let labels = std::iter::once(req.dbd).chain(req.elems.into_iter().map(|(ty, _)| ty)).chain(req.listing).collect::<Vec<_>>();
            (json!({"path": labels.join("/"), "access": access, "index": "primary", "segments_visited": answer.visited}), Value::Null)
        } else {
            (Value::Null, self.get_json(answer)?)
        };
        Ok(profiled_reply(mode, plan, &stats, crate::native::Reply::Json(result)).into_value())
    }

    fn get_json(&self, a: Answer) -> Result<Value, Problem> {
        let dd = &self.dbds[&a.dbd];
        // Each node with its full path, then each into its parent's listing (pre-order).
        let mut paths: Vec<String> = vec![];
        let mut tops: Vec<Map<String, Value>> = vec![];
        let mut stack: Vec<(Map<String, Value>, String)> = vec![];
        let close = |stack: &mut Vec<(Map<String, Value>, String)>, tops: &mut Vec<Map<String, Value>>| {
            let (m, ty) = stack.pop().unwrap();
            match stack.last_mut() {
                Some((p, _)) => p
                    .entry("children")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .unwrap()
                    .entry(ty)
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                    .unwrap()
                    .push(Value::Object(m)),
                None => tops.push(m),
            }
        };
        for o in &a.out {
            let d = &dd.segs[o.seg];
            let p = if o.depth == 0 { format!("{}/{}/{}", a.base, d.name, o.text) } else { format!("{}/{}/{}", paths[o.depth - 1], d.name, o.text) };
            paths.truncate(o.depth);
            paths.push(p.clone());
            let mut fields = Map::new();
            for (f, v) in d.fields.iter().zip(&o.vals) {
                match v {
                    Val::Shown(j) => {
                        fields.insert(
                            f.lay.name.clone(),
                            sv(&decode_value(&f.ty, if let Type::Decimal { scale, .. } = &f.ty { u32::from(*scale) } else { 0 }, &encode_one(f, j)?)
                                .map_err(internal)?),
                        );
                    }
                    Val::Text(t) => {
                        fields.insert(f.lay.name.clone(), json!(t));
                    }
                    Val::Hidden => {}
                }
            }
            let mut m = Map::new();
            m.insert("path".into(), json!(p));
            m.insert("type".into(), json!(d.name));
            m.insert("key".into(), Value::Object(o.key.clone()));
            m.insert("fields".into(), Value::Object(fields));
            m.insert("layout".into(), json!(d.codec.id));
            if !o.unmatched.is_empty() {
                // No rule of the copybook map selects this record's variant: say so, show none.
                m.insert(
                    "unmatched_variant".into(),
                    Value::Object(o.unmatched.iter().map(|(n, v)| (n.clone(), v.as_ref().map_or(Value::Null, |v| json!(v)))).collect()),
                );
            }
            if let Some(l) = o.lists.as_ref().filter(|l| !l.is_empty()) {
                m.insert("children".into(), Value::Object(l.iter().map(|&c| (dd.segs[c].name.clone(), json!([]))).collect()));
            }
            while stack.len() > o.depth {
                close(&mut stack, &mut tops);
            }
            stack.push((m, d.name.clone()));
        }
        while !stack.is_empty() {
            close(&mut stack, &mut tops);
        }
        let version = big(a.version);
        if a.listing {
            Ok(json!({"nodes": tops, "next": a.next, "version": version}))
        } else {
            let mut m = tops.pop().ok_or_else(|| internal("a segment read without its segment"))?;
            m.insert("version".into(), version);
            Ok(Value::Object(m))
        }
    }

    /// `GET /v1/dli/{path}` in row form (native route `0x07 DLI`).
    pub fn rows(&self, caller: &Caller, tkey: &[u8; 32], path: &str, q: &BTreeMap<String, String>, out: &mut RowsOut) -> Result<(), Problem> {
        let a = self.read(caller, tkey, path, q, false)?;
        let dd = &self.dbds[&a.dbd];
        out.base(a.base.clone());
        let mut ids: HashMap<(usize, Vec<u8>), u64> = HashMap::new();
        for o in &a.out {
            if out.cancelled {
                return Ok(());
            }
            let d = &dd.segs[o.seg];
            if let Some((n, _)) = o.unmatched.first() {
                return Err(Problem::new(
                    422,
                    "unmatched-variant",
                    format!(
                        "{}.{}: the value of {n} is selected by no rule of the copybook map; the native form cannot say so beside the row, read it over HTTP",
                        a.dbd, d.name
                    ),
                ));
            }
            let shown: Vec<u8> = o
                .vals
                .iter()
                .map(|v| match v {
                    Val::Shown(_) => 1,
                    Val::Text(_) => 2,
                    Val::Hidden => 0,
                })
                .collect();
            let id = match ids.get(&(o.seg, shown.clone())) {
                Some(&id) => id,
                None => {
                    let name = format!("\u{0}dli:{}:{}:{}", a.dbd, d.name, shown.iter().map(|b| (b'0' + b) as char).collect::<String>());
                    let id = out.foreign_descriptor(name, |id| describe(id, &a.dbd, dd, d, &shown));
                    ids.insert((o.seg, shown.clone()), id);
                    id
                }
            };
            let mut value = vec![0u8; d.codec.fixed_len()];
            let (placed, _) = d.codec.placed();
            let mut masks = vec![];
            for (f, v) in d.fields.iter().zip(&o.vals) {
                let p = placed.iter().find(|p| p.number == f.number).ok_or_else(|| internal("a field outside its layout"))?;
                match v {
                    Val::Shown(j) => value[p.offset..p.offset + p.length].copy_from_slice(&encode_one(f, j)?),
                    Val::Text(t) => masks.push((f.number, t.clone())),
                    Val::Hidden => {}
                }
            }
            let strs: Vec<(usize, usize, bool)> = {
                let mut v: Vec<(usize, usize, bool)> = d
                    .fields
                    .iter()
                    .zip(&o.vals)
                    .filter(|(f, _)| matches!(f.ty, Type::String { .. }))
                    .map(|(f, v)| {
                        let p = placed.iter().find(|p| p.number == f.number).unwrap();
                        (p.offset, p.length, matches!(v, Val::Shown(_)))
                    })
                    .collect();
                v.sort_unstable();
                v
            };
            let lists: Option<Vec<u16>> = o.lists.as_ref().map(|l| l.iter().map(|&c| dd.segs[c].code).collect());
            out.foreign_node(id, o.depth, &o.comp, &value, &strs, lists.as_deref(), &masks)?;
        }
        out.finish(Some(a.version), a.next.as_deref());
        Ok(())
    }
}

struct Answer {
    dbd: String,
    base: String,
    out: Vec<Out>,
    next: Option<String>,
    version: u64,
    listing: bool,
    visited: usize,
}

/// One field's bytes in the layout of the schema language.
fn encode_one(f: &FieldDef, v: &Json) -> Result<Vec<u8>, Problem> {
    let mut nt = NodeType::new("x");
    nt.fields.push(Field {
        pin: Default::default(),
        renamed_from: vec![],
        former: vec![],
        number: 1,
        name: "v".into(),
        ty: f.ty.clone(),
        optional: false,
        backfill: None,
        auto_time: false,
        acyclic: false,
        pii: None,
        label: None,
        description: None,
        ims: None,
    });
    let c = Codec::of(&nt).map_err(internal)?;
    c.encode(&BTreeMap::from([("v".to_string(), v.clone())])).map_err(|e| internal(format!("{}: {e}", f.lay.name)))
}

/// The DESCRIBE body of segment type `d` under `shown` (spec/native-protocol.md 5 and 6.4).
fn describe(id: u64, dbd: &str, dd: &DbdDef, d: &SegDef, shown: &[u8]) -> Vec<u8> {
    let mut b = vec![];
    put_varint(&mut b, id);
    let hex = d.codec.id.strip_prefix("sha256:").unwrap_or(&d.codec.id);
    b.extend((0..32).map(|i| u8::from_str_radix(hex.get(2 * i..2 * i + 2).unwrap_or("00"), 16).unwrap_or(0)));
    put_lp(&mut b, dbd.as_bytes());
    put_lp(&mut b, d.tpath.as_bytes());
    b.extend_from_slice(&d.code.to_be_bytes());
    b.push(0);
    b.push(u8::from(d.ordinal));
    match &d.seq {
        Some((name, len)) => {
            put_varint(&mut b, 1);
            put_lp(&mut b, name.as_bytes());
            put_lp(&mut b, type_name(&Type::String { len: (2 * len + 2) as u32, collation: None, chars: false }).as_bytes());
            b.push(0);
            put_lp(&mut b, b"binary");
        }
        None => put_varint(&mut b, 0),
    }
    put_varint(&mut b, d.codec.fixed_len() as u64);
    let (placed, _) = d.codec.placed();
    put_varint(&mut b, placed.len() as u64);
    for p in &placed {
        let i = d.fields.iter().position(|f| f.number == p.number).unwrap_or(0);
        put_varint(&mut b, p.number as u64);
        put_lp(&mut b, p.name.as_bytes());
        put_lp(&mut b, type_name(&p.ty).as_bytes());
        b.push(u8::from(p.tail));
        put_varint(&mut b, p.offset as u64);
        put_varint(&mut b, p.length as u64);
        b.push(p.scale as u8);
        b.push(shown.get(i).copied().unwrap_or(0));
    }
    put_varint(&mut b, 0); // variants
    put_varint(&mut b, 0); // defaults
    put_varint(&mut b, d.children.len() as u64);
    for &c in &d.children {
        b.extend_from_slice(&dd.segs[c].code.to_be_bytes());
        put_lp(&mut b, dd.segs[c].name.as_bytes());
    }
    b
}

/// The token key of a caller's tenant (TOKEN masks), as native aggregates use it.
pub(crate) fn token_key(app: &crate::App, caller: &Caller) -> Result<[u8; 32], Problem> {
    app.core.memory().keys.kek(&format!("k:{}", caller.identity.tenant), true).map_err(|e| Problem::key_store("key store", e))
}

/// A parameter a read does not use is refused: ignored, it would look answered.
fn refuse_unused(q: &BTreeMap<String, String>, listing: bool) -> Result<(), Problem> {
    let no = |d: &str| Err(Problem::new(422, "invalid-request", d));
    if q.contains_key("as_of") {
        return no("as_of: a read of a DL/I view answers the current data only (GET /v1/bulk/export, admin scope, reads as of a version)");
    }
    match q.get("tree").map(String::as_str) {
        None | Some("false") => {}
        Some("true") if !listing => {}
        Some("true") => return no("tree: a listing has no trees; read one of its segments with tree=true"),
        Some(_) => return no("tree: true or false"),
    }
    if !listing && let Some(name) = ["limit", "after"].iter().find(|n| q.contains_key(**n)) {
        return no(&format!("{name}: only a listing has pages"));
    }
    Ok(())
}

/// `GET /v1/dli/...` over HTTP: `None` for other paths.
pub fn handle(app: &crate::App, caller: &Caller, method: &str, path: &str, q: &BTreeMap<String, String>) -> Option<Result<(u16, Value), Problem>> {
    let p = path.strip_prefix("/v1/dli/")?;
    let _who = crate::dli_who::enter(app);
    let started = std::time::Instant::now();
    let res = (|| {
        if method != "GET" {
            return Err(Problem::method_not_allowed("GET", format!("{method} {path}: DL/I databases are read only")));
        }
        crate::native::need(caller, oliviadb_mcp::Profile::Read, "reads need the read scope (oliviadb.read)")?;
        crate::native::refuse_unknown_params(q, "GET /v1/dli/<path>", &["as_of", "tree", "limit", "after", "traceparent", "profile"])?;
        let d = app.dli.as_ref().ok_or_else(|| Problem::new(404, "not-found", "this server serves no DL/I databases (configure a dli section)"))?;
        let tkey = token_key(app, caller)?;
        Ok((200, d.get(caller, &tkey, p, q)?))
    })();
    app.metrics.record_dli(res.is_ok(), started.elapsed());
    Some(res)
}

/// `GET /v1/dli/...` in row form, for the native protocol.
pub fn rows(app: &crate::App, caller: &Caller, p: &str, q: &BTreeMap<String, String>, out: &mut RowsOut) -> Result<(), Problem> {
    let _who = crate::dli_who::enter(app);
    let started = std::time::Instant::now();
    let res = (|| {
        crate::native::need(caller, oliviadb_mcp::Profile::Read, "reads need the read scope (oliviadb.read)")?;
        let d = app.dli.as_ref().ok_or_else(|| Problem::new(404, "not-found", "this server serves no DL/I databases (configure a dli section)"))?;
        let tkey = token_key(app, caller)?;
        d.rows(caller, &tkey, p, q, out)
    })();
    app.metrics.record_dli(res.is_ok(), started.elapsed());
    res
}

#[cfg(test)]
mod typed_tests {
    use super::{Enc, FieldDef, FieldLayout, Json, text_type, typed};

    /// In the ASCII runtimes a byte above X'7F' is a letter of ISO-8859-1: a PIC X item that
    /// holds one is text of its n characters, not `x:` and the bytes (OliviaDB/oliviadb#996).
    #[test]
    fn a_latin_1_letter_is_text_in_the_ascii_runtimes() {
        let lay = FieldLayout { name: "ACC-NAME".into(), offset: 0, len: 6, enc: Enc::Char, description: None, labels: vec![], cond: None };
        let f = FieldDef { number: 1, lay, ty: text_type(6) };
        for rt in [oliviadb_dli::Runtime::ASCII_BE, oliviadb_dli::Runtime::ASCII_LE] {
            // ISO/IEC 8859-1: X'E9' is é, X'AC' is ¬.
            for (bytes, text) in [(b"Jos\xE9\xAC ", "Jos\u{e9}\u{ac}"), (b"F\xE90001", "F\u{e9}0001")] {
                assert!(matches!(typed(&f, bytes, rt), Ok(Json::Str(s)) if s == text), "{text}");
            }
        }
    }
}
