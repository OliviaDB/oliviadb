// SPDX-License-Identifier: Apache-2.0
//! The intermediate representation (`spec/schema.md` 3): one form for aggregates,
//! indexes and access profiles, whatever they were written in (the `.olv` language, or
//! definitions imported by the enterprise layer). Every input produces it; every consumer
//! reads it. Its canonical form is JSON ([`crate::canon`]).

use oliviadb_core::json::Json;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schema {
    pub name: String,
    pub version: i64,
    pub aggregates: Vec<Aggregate>,
    pub indexes: Vec<Index>,
    pub profiles: Vec<Profile>,
    pub views: Vec<ViewDef>,
}

/// A read-only named view (spec/schema.md 4.19).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewDef {
    pub name: String,
    /// The viewed node type's path (`Agg/Child`).
    pub from: String,
    /// Column name and what it reads: a field or key part of the type, `../` for a key part of
    /// an ancestor.
    pub columns: Vec<(String, String)>,
}

impl Schema {
    pub fn aggregate(&self, name: &str) -> Option<&Aggregate> {
        self.aggregates.iter().find(|a| a.name == name)
    }

    pub fn profile(&self, name: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.name == name)
    }

    pub fn index(&self, name: &str) -> Option<&Index> {
        self.indexes.iter().find(|i| i.name == name)
    }

    /// The node type a type path names: `Agg` (the root) or `Agg/Child/...` (type names
    /// only, no keys).
    pub fn node(&self, path: &str) -> Option<&NodeType> {
        let mut it = path.split('/');
        let a = self.aggregate(it.next()?)?;
        let mut n = &a.root;
        for t in it {
            n = n.children.iter().find(|c| c.name == t)?;
        }
        Some(n)
    }
}

/// An aggregate (IMS: a physical database, DBD): one tree of node types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Aggregate {
    pub name: String,
    pub root: NodeType,
    pub placement: Option<Placement>,
    pub partition: Option<Partition>,
    /// Placement label of the aggregate's ranges (data residency).
    pub residency: Option<String>,
    /// How long versions are kept for reads as of a time (a duration, `7y`).
    pub history: Option<String>,
    /// The field whose value identifies the data subject (crypto-shredding).
    pub subject: Option<String>,
    /// What an imported definition holds that the IR has no field for, verbatim.
    pub ims: Option<Json>,
}

/// `placement hash(fields) buckets n` (IMS: an HDAM/PHDAM randomizing module).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    pub on: Vec<String>,
    pub buckets: u64,
}

/// `partition by range(fields)` (IMS: HALDB partitions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partition {
    pub on: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Twins {
    /// SEQ,U: the key identifies a node among its siblings of this type.
    Unique,
    /// SEQ,M: equal keys allowed, kept in insertion order.
    Duplicate,
    /// No key: siblings in the order they were inserted (RULES FIRST/LAST/HERE).
    Ordered,
}

impl Twins {
    pub fn word(self) -> &'static str {
        match self {
            Twins::Unique => "unique",
            Twins::Duplicate => "duplicate",
            Twins::Ordered => "ordered",
        }
    }

    pub fn from_word(w: &str) -> Option<Twins> {
        Some(match w {
            "unique" => Twins::Unique,
            "duplicate" => Twins::Duplicate,
            "ordered" => Twins::Ordered,
            _ => return None,
        })
    }
}

/// A node type (IMS: a segment type, SEGM).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeType {
    pub name: String,
    /// 1: one key part of raw bytes (the DL/I format); 2: typed parts
    /// (`spec/path-keys.md`). Unkeyed types are format 1.
    pub key_format: u8,
    pub key: Vec<KeyPart>,
    pub twins: Twins,
    pub fields: Vec<Field>,
    pub variants: Vec<Variant>,
    pub children: Vec<NodeType>,
    pub refs: Vec<Ref>,
    pub tier: Option<Tier>,
    /// `expires at FIELD` or `expires DURATION after FIELD`: when a node of this type stops
    /// existing for readers (docs/schema-language.md, "Expiry").
    pub expires: Option<Expiry>,
    /// `check NAME: EXPRESSION` (spec/schema.md 4.13): rules a node must satisfy on every write. The
    /// expression is kept in its canonical text.
    pub checks: Vec<Check>,
    /// `condition` declarations a write may ask for by name (spec/schema.md 4.21).
    pub conditions: Vec<Condition>,
    /// `owned "reason"` on a child type: it belongs to its parent on purpose, so that `schema
    /// check` does not suggest an aggregate of its own for it (OliviaDB/oliviadb#463).
    pub owned: Option<String>,
    /// `listing index [include (fields)]` (spec/schema.md 4.8): `None` without one; the
    /// included fields' names (empty: keys only).
    pub listing_index: Option<Vec<String>>,
    /// The component code, fixed at the first deployment.
    pub code: Option<u16>,
    /// `group name` (spec/schema.md 4.10): the storage group of this type and its descendants;
    /// `None` inherits the parent's, the root's is `primary` (stored clustered).
    pub group: Option<String>,
    pub ims: Option<Json>,
    /// The numbers of fields the type no longer has (spec/schema.md 4.22); never given again.
    pub retired: Vec<u32>,
    /// `removed NAME`: the author says that the field is gone on purpose. Not canonical.
    pub removed: Vec<String>,
}

/// Where a field's number came from (spec/schema.md 4.22).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Pin {
    /// The text (or the canonical JSON) states it.
    #[default]
    Written,
    /// The lock file.
    Locked,
    /// Neither: it is settled against the deployed schema, or new.
    Free,
}

impl NodeType {
    pub fn new(name: &str) -> NodeType {
        NodeType {
            name: name.into(),
            key_format: 1,
            key: vec![],
            twins: Twins::Ordered,
            fields: vec![],
            variants: vec![],
            children: vec![],
            refs: vec![],
            tier: None,
            expires: None,
            checks: vec![],
            conditions: vec![],
            owned: None,
            listing_index: None,
            code: None,
            group: None,
            ims: None,
            retired: vec![],
            removed: vec![],
        }
    }

    /// Every field of the type, those of variants included.
    pub fn all_fields(&self) -> impl Iterator<Item = &Field> {
        self.fields.iter().chain(self.variants.iter().flat_map(|v| v.cases.iter().flat_map(|c| c.fields.iter())))
    }

    pub fn field(&self, name: &str) -> Option<&Field> {
        self.all_fields().find(|f| f.name == name)
    }

    /// Whether `name` is a key part or a field.
    pub fn has_name(&self, name: &str) -> bool {
        self.key.iter().any(|k| k.name == name) || self.field(name).is_some()
    }

    /// The node types of the subtree in pre-order, with their type paths relative to
    /// `prefix`.
    pub fn walk<'a>(&'a self, prefix: &str, out: &mut Vec<(String, &'a NodeType)>) {
        out.push((prefix.to_string(), self));
        for c in &self.children {
            c.walk(&format!("{prefix}/{}", c.name), out);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyPart {
    pub name: String,
    pub ty: Type,
    pub desc: bool,
    /// `auto per_parent` (spec/schema.md 4.11): the server assigns the part's value, a counter per
    /// value of the key parts before it (per parent node for the last part of a child's key).
    pub auto: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    /// Stable id of the field (like a protobuf tag).
    pub number: u32,
    /// Where `number` came from (spec/schema.md 4.22). Not part of the canonical form.
    pub pin: Pin,
    /// `renamed from`: the names the field had, newest first. Not part of the canonical form.
    pub renamed_from: Vec<String>,
    /// The names the lock knows the field had. Not canonical.
    pub former: Vec<String>,
    pub name: String,
    pub ty: Type,
    /// The field may have no value (`optional`, `spec/schema.md` 3).
    pub optional: bool,
    /// The value, in its text form, that a read shows for a version written while the field
    /// was optional and had none, on a field that is required now (`backfill`,
    /// `spec/schema.md` 4.5).
    pub backfill: Option<String>,
    /// `auto commit_time` (spec/schema.md 4.11): the server writes the time of the commit that
    /// writes the node; the client does not give it.
    pub auto_time: bool,
    /// `acyclic` on a `ref` field to its own type (spec/schema.md 4.14): a write that closes a cycle of
    /// this reference is refused.
    pub acyclic: bool,
    /// Personal-data class (`pii(name)`; `pii` alone: "personal").
    pub pii: Option<String>,
    pub label: Option<String>,
    pub description: Option<String>,
    pub ims: Option<Json>,
}

/// `variant on <field> { case { fields } ... }` (a REDEFINES with a declared
/// discriminator).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variant {
    /// The number of the discriminating field.
    pub discriminator: u32,
    pub cases: Vec<Case>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Case {
    /// The discriminator's values selecting this case (an enum's stored values).
    pub values: Vec<String>,
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnDelete {
    Restrict,
    Cascade,
    Keep,
}

impl OnDelete {
    pub fn word(self) -> &'static str {
        match self {
            OnDelete::Restrict => "restrict",
            OnDelete::Cascade => "cascade",
            OnDelete::Keep => "keep",
        }
    }

    pub fn from_word(w: &str) -> Option<OnDelete> {
        Some(match w {
            "restrict" => OnDelete::Restrict,
            "cascade" => OnDelete::Cascade,
            "keep" => OnDelete::Keep,
            _ => return None,
        })
    }
}

/// What erasing a `subject` aggregate's data subject does to the nodes that refer to it through
/// a `ref` field (`on erase`). `seal` (sealing the personal fields with the subject's key) is not
/// offered: no per-record subject key exists, and the schema compiler refuses the word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnErase {
    #[default]
    Keep,
    Cascade,
}

impl OnErase {
    pub fn word(self) -> &'static str {
        match self {
            OnErase::Keep => "keep",
            OnErase::Cascade => "cascade",
        }
    }

    pub fn from_word(w: &str) -> Option<OnErase> {
        Some(match w {
            "keep" => OnErase::Keep,
            "cascade" => OnErase::Cascade,
            _ => return None,
        })
    }
}

/// A relationship of a node type to another (IMS: a logical child to its logical parent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ref {
    pub name: String,
    /// A type path (`Agg/Child`), or relative to the node (`../Sibling`).
    pub target: String,
    pub on_delete: OnDelete,
    pub ims: Option<Json>,
}

/// `expires at FIELD` (`after` is `None`) or `expires DURATION after FIELD`: a node expires at
/// the timestamp in `field`, plus `after` when given. A node whose field has no value does not
/// expire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expiry {
    pub field: String,
    pub after: Option<String>,
}

/// A named rule of a node type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub expr: String,
}

/// A named condition of a node type: `after` says it is about the node a write leaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    pub name: String,
    pub expr: String,
    pub after: bool,
}

/// `tier <level> after <duration>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tier {
    pub level: String,
    pub after: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    /// Characters; the collation (`ebcdic(37)`, ...) orders them where they are keys.
    String {
        len: u32,
        collation: Option<String>,
        /// `string(n chars)`: the limit counts Unicode scalar values, not UTF-8 bytes
        /// (spec/schema.md 4.17).
        chars: bool,
    },
    Bytes(u32),
    Int {
        bits: u8,
        signed: bool,
    },
    Decimal {
        precision: u8,
        scale: u8,
    },
    Date,
    Timestamp,
    Bool,
    Float64,
    Enum(Vec<EnumValue>),
    /// Variable-length text.
    Text,
    /// A reference to a node of another type.
    Ref {
        target: String,
        on_delete: OnDelete,
        on_erase: OnErase,
        /// `by INDEX`: the field holds the value of a unique index of the target type, not
        /// its path (spec/schema.md 4.16).
        by: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumValue {
    pub name: String,
    /// The stored value.
    pub value: String,
    pub label: Option<String>,
}

/// An index (IMS: a secondary index, LCHILD/XDFLD).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    pub name: String,
    /// The indexed node type's path.
    pub on: String,
    pub parts: Vec<IndexPart>,
    pub unique: bool,
    /// Updated in the writing transaction, or asynchronously with a freshness mark.
    pub asynchronous: bool,
    pub vector: Option<VectorIndex>,
    /// A full-text index (`spec/schema.md` 3): tokenised, ranked by BM25.
    pub text: Option<TextIndex>,
    pub ims: Option<Json>,
    /// A partial index: a node has an entry only when the condition is true of it
    /// (`spec/schema.md` 3).
    pub cond: Option<IndexCond>,
}

/// The condition of a partial index: `where FIELD = v`, `!= v`, `in (v, ...)`, `is present`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexCond {
    pub field: String,
    pub op: IndexOp,
    /// Text forms of the values (none for `Present`).
    pub values: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexOp {
    Eq,
    Ne,
    In,
    Present,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextIndex {
    /// The language of the analyser: `en` (lower-casing, English stop words and suffix
    /// stripping) or `none` (lower-casing only).
    pub language: String,
    /// Personal fields explicitly allowed to be indexed by this declaration.
    pub pii: Vec<String>,
}

impl Index {
    /// An ordered index (neither a vector nor a text index).
    pub fn ordered(&self) -> bool {
        self.vector.is_none() && self.text.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VectorIndex {
    /// A configured model id, or the server default.
    pub embedder: Option<String>,
    /// Personal fields explicitly allowed to be embedded by this declaration.
    pub pii: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexPart {
    pub field: String,
    pub desc: bool,
    /// A function of the field the index orders by (`lower(email)`), `None` for the field itself.
    pub func: Option<IdxFn>,
}

/// A function of an expression index part (see [`crate::expr`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdxFn {
    Lower,
    Upper,
    Trim,
    /// The first `n` characters.
    Prefix(u32),
    /// The UTC day of a timestamp.
    Date,
    Year,
    Month,
    Day,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrincipalKind {
    Service,
    Agent,
    /// A DL/I program (an imported PSB).
    Program,
}

impl PrincipalKind {
    pub fn word(self) -> &'static str {
        match self {
            PrincipalKind::Service => "service",
            PrincipalKind::Agent => "agent",
            PrincipalKind::Program => "program",
        }
    }

    pub fn from_word(w: &str) -> Option<PrincipalKind> {
        Some(match w {
            "service" => PrincipalKind::Service,
            "agent" => PrincipalKind::Agent,
            "program" => PrincipalKind::Program,
            _ => return None,
        })
    }
}

/// An identity a caller proves (`identity oidc client "teller-ui"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityBinding {
    pub kind: String,
    pub attr: String,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Read at the leader (the primary).
    Strong,
    /// A follower may answer, behind the leader by at most `max_lag_ms` when given.
    Follower { max_lag_ms: Option<u64> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Consistency {
    pub level: Level,
    /// Reads "as of" an earlier time allowed.
    pub as_of: bool,
}

impl Default for Consistency {
    fn default() -> Consistency {
        Consistency { level: Level::Strong, as_of: false }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowOp {
    Eq,
    Ne,
    In,
}

/// `rows <type path> where <field> <op> <values>`, or `rows <aggregate> all`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rows {
    pub on: String,
    /// `None`: every record (`all`), or the records the `via` reference reaches.
    pub cond: Option<RowCond>,
    /// `rows <type> via <ref field>` (spec/schema.md 6.5): a record is visible when the node its
    /// reference field names is visible to the caller (it exists, and the profile's rows rules of its
    /// type and ancestors admit it).
    pub via: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowCond {
    pub field: String,
    pub op: RowOp,
    /// Literals, or `$user.<attribute>` of the acting user.
    pub values: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaskHow {
    Redact,
    Token,
    /// The last n characters shown, each earlier one as `*`.
    Partial(u32),
    /// The last n characters shown after a fixed `***`, whatever the value's length.
    PartialFixed(u32),
}

/// `mask <type path>.<field> <how>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mask {
    pub on: String,
    pub field: String,
    pub how: MaskHow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Get,
    List,
    Range,
    Update,
    Insert,
    Delete,
    Lookup,
    Search,
    Watch,
}

impl Verb {
    pub const ALL: [Verb; 9] = [Verb::Get, Verb::List, Verb::Range, Verb::Update, Verb::Insert, Verb::Delete, Verb::Lookup, Verb::Search, Verb::Watch];

    pub fn word(self) -> &'static str {
        match self {
            Verb::Get => "get",
            Verb::List => "list",
            Verb::Range => "range",
            Verb::Update => "update",
            Verb::Insert => "insert",
            Verb::Delete => "delete",
            Verb::Lookup => "lookup",
            Verb::Search => "search",
            Verb::Watch => "watch",
        }
    }

    pub fn from_word(w: &str) -> Option<Verb> {
        Verb::ALL.into_iter().find(|v| v.word() == w)
    }

    pub fn writes(self) -> bool {
        matches!(self, Verb::Update | Verb::Insert | Verb::Delete)
    }
}

/// A granted access path (IMS: PCB + SENSEG + PROCOPT, SENFLD, PROCSEQ).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub verb: Verb,
    /// `Agg/{id}/Child/{n}/...`; `*` any key, `**` (last) the whole subtree. For
    /// `lookup`: the index name; for `search`: the aggregate.
    pub path: String,
    /// The path as written when it left levels out with `**` before a type name
    /// (spec/schema.md 4.18); `path` is then the path with the levels written out.
    pub declared: Option<String>,
    /// `fields(...)`: the fields granted (`None`: all).
    pub fields: Option<Vec<String>>,
    /// `except ...`: `TypePath.field` references taken out.
    pub except: Vec<String>,
    /// `range ... by <field>`.
    pub by: Option<String>,
    pub limit: Option<u64>,
    /// `lookup <index> -> <aggregate>`.
    pub target: Option<String>,
    /// `search ... budget <n> tokens`.
    pub budget: Option<u64>,
    /// Declared to scan (no key prefix and no index serves it).
    pub scan: bool,
    /// `propose`: the write only through simulation and a person's confirmation.
    pub propose: bool,
}

impl Grant {
    pub fn new(verb: Verb, path: &str) -> Grant {
        Grant {
            verb,
            path: path.into(),
            declared: None,
            fields: None,
            except: vec![],
            by: None,
            limit: None,
            target: None,
            budget: None,
            scan: false,
            propose: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quota {
    pub calls: u64,
    /// `s`, `min` or `h`.
    pub per: String,
}

/// An access profile (IMS: a PSB).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub kind: PrincipalKind,
    /// The service, agent or program the profile is for.
    pub id: String,
    pub identities: Vec<IdentityBinding>,
    /// A profile in observe mode lets an undeclared call through and records it.
    pub observe: bool,
    pub consistency: Consistency,
    /// Transactions may write several aggregate records (`txn scope cross`,
    /// `spec/schema.md` 6.2).
    pub cross_aggregate: bool,
    /// `cross_aggregate` was not written: a service profile with no `txn scope` line whose
    /// direct write grants reach more than one aggregate gets `cross` (spec/schema.md 6.2).
    /// Not part of the canonical form (which writes the scope itself); a server that turns
    /// `cross_txn` off keeps such a profile to one aggregate instead of refusing it.
    pub txn_inferred: bool,
    /// `txn scope cross max N records`: at most N records per transaction (`None`: the
    /// server's default bound).
    pub txn_max_records: Option<u32>,
    /// `txn scope cross on (A, B)`: the aggregates whose records may be written together
    /// (empty: any).
    pub txn_on: Vec<String>,
    pub purpose: Option<String>,
    /// `idempotency keep <duration>` (spec/schema.md 6.4): a transaction of this profile may carry an
    /// idempotency key, and the server keeps its result for this long. The duration in its text form.
    pub idempotency: Option<String>,
    pub rows: Vec<Rows>,
    pub masks: Vec<Mask>,
    /// Aggregates whose text passes the personal-data masker (`pii masked`; `*`: all).
    pub pii_masked: Vec<String>,
    /// `approve proposals of A, B`: the profiles (of agents) whose proposals this profile
    /// may list, inspect, approve and reject (`spec/schema.md` 6.3).
    pub approves: Vec<String>,
    pub grants: Vec<Grant>,
    pub quota: Option<Quota>,
    pub ims: Option<Json>,
}

impl Profile {
    pub fn new(name: &str, kind: PrincipalKind, id: &str) -> Profile {
        Profile {
            name: name.into(),
            kind,
            id: id.into(),
            identities: vec![],
            observe: false,
            consistency: Consistency::default(),
            cross_aggregate: false,
            txn_inferred: false,
            txn_max_records: None,
            idempotency: None,
            txn_on: vec![],
            purpose: None,
            rows: vec![],
            masks: vec![],
            pii_masked: vec![],
            approves: vec![],
            grants: vec![],
            quota: None,
            ims: None,
        }
    }
}

/// A duration in milliseconds from its text (`500ms`, `1s`, `5min`, `2h`, `400d`,
/// `2w`, `7y`; a year is 365 days).
pub fn duration_ms(s: &str) -> Option<u64> {
    let i = s.find(|c: char| !c.is_ascii_digit())?;
    let n: u64 = s[..i].parse().ok()?;
    let unit = match &s[i..] {
        "ms" => 1,
        "s" => 1000,
        "min" | "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        "w" => 7 * 86_400_000,
        "y" => 365 * 86_400_000,
        _ => return None,
    };
    n.checked_mul(unit)
}

/// A duration as written: the largest unit that divides it.
pub fn duration_text(ms: u64) -> String {
    for (u, n) in [("y", 365 * 86_400_000u64), ("w", 7 * 86_400_000), ("d", 86_400_000), ("h", 3_600_000), ("min", 60_000), ("s", 1000)] {
        if ms > 0 && ms.is_multiple_of(n) {
            return format!("{}{u}", ms / n);
        }
    }
    format!("{ms}ms")
}
