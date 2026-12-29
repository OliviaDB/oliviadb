// SPDX-License-Identifier: Apache-2.0
//! The ordered index key, shared by offline uniqueness validation and online writers.
use crate::codec::key_from_json;
use crate::ir::{Index, NodeType, Type};
use oliviadb_core::{json::Json, typedkey::KeyValue};
use std::sync::RwLock;

/// A part of an index entry: a key part of the indexed type, or one of its fields.
pub enum IdxSrc {
    Key(usize),
    Field(String, Type),
    /// An expression part: a function of the source, whose own type is the last member
    /// (`lower(email)`, spec/schema.md 3).
    Expr(crate::ir::IdxFn, Box<IdxSrc>, Type),
}

impl IdxSrc {
    /// The type of the part's value (a function's result for an expression part).
    pub fn value_type(&self, node: &NodeType) -> Type {
        match self {
            IdxSrc::Key(i) => node.key[*i].ty.clone(),
            IdxSrc::Field(_, t) => t.clone(),
            IdxSrc::Expr(f, _, arg) => f.result_type(arg).unwrap_or_else(|_| arg.clone()),
        }
    }

    /// The field the part reads, if it reads one (an expression part: its argument's).
    pub fn field(&self) -> Option<&str> {
        match self {
            IdxSrc::Key(_) => None,
            IdxSrc::Field(f, _) => Some(f),
            IdxSrc::Expr(_, inner, _) => inner.field(),
        }
    }

    /// A value asked for in a lookup, as text, in the part's type. For an expression part the
    /// string functions are applied to it (so `lower(email)` finds `Ada@X.org` by either spelling).
    pub fn value_from_text(&self, node: &NodeType, s: &str) -> Result<oliviadb_core::typedkey::KeyValue, String> {
        use oliviadb_core::typedkey::KeyValue;
        match self {
            IdxSrc::Expr(f, _, arg) => f.from_text(arg, s),
            src => match src.value_type(node) {
                Type::Ref { .. } => Ok(KeyValue::Str(s.to_string())),
                t => crate::codec::key_from_text(&t, s),
            },
        }
    }
}

pub struct IndexInfo {
    pub name: String,
    /// The digest of the declaration ([`IndexInfo::mark`]).
    declared: [u8; 32],
    /// The fields of the node the entries are made from.
    pub fields: Vec<String>,
    pub agg: String,
    pub ty: usize,
    pub parts: Vec<(IdxSrc, oliviadb_core::typedkey::KeyPart)>,
    pub unique: bool,
    pub asynchronous: bool,
    /// What [`IndexInfo::built_over`] last said.
    over: RwLock<String>,
    /// A partial index: the condition a node must meet to have an entry.
    pub cond: Option<IdxCond>,
}

/// The condition of a partial index (`spec/schema.md` 3).
pub struct IdxCond {
    pub src: IdxSrc,
    pub op: crate::ir::IndexOp,
    pub values: Vec<String>,
}

pub fn pct_encode_into(o: &mut String, s: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &c in s.as_bytes() {
        if c.is_ascii_alphanumeric() || b"-._:".contains(&c) {
            o.push(c as char);
        } else {
            o.push('%');
            o.push(HEX[(c >> 4) as usize] as char);
            o.push(HEX[(c & 15) as usize] as char);
        }
    }
}
impl IndexInfo {
    /// What the entries depend on beside the declaration, because of the versions the store
    /// holds: that some were written while a field of the index had another name, and the
    /// `backfill` of a field for which some have no value (empty: neither). The index then has
    /// another mark: the entries a release built that reads those versions otherwise are not
    /// taken as complete, neither now nor after such a release opened the store again and
    /// marked its own build; and a changed backfill builds the index again. `true`: it changed.
    pub fn built_over(&self, over: String) -> bool {
        let mut o = self.over.write().unwrap_or_else(|e| e.into_inner());
        let changed = *o != over;
        *o = over;
        changed
    }

    /// Whether [`IndexInfo::built_over`] named anything.
    pub fn is_over(&self) -> bool {
        !self.over.read().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// What the store's mark of a complete index holds.
    pub fn mark(&self) -> [u8; 32] {
        let over = self.over.read().unwrap_or_else(|e| e.into_inner());
        if over.is_empty() { self.declared } else { oliviadb_core::sha256::digest(&[&self.declared[..], over.as_bytes()].concat()) }
    }

    pub fn new(ix: &Index, ty: usize, t: &NodeType) -> Result<Self, String> {
        let agg_name = ix.on.split('/').next().unwrap_or("");
        let mut parts = vec![];
        for p in &ix.parts {
            let (mut src, mut ity) = match t.key.iter().position(|k| k.name == p.field) {
                Some(i) => (IdxSrc::Key(i), t.key[i].ty.clone()),
                None => {
                    let f = t.field(&p.field).ok_or_else(|| format!("index {}: no field {}", ix.name, p.field))?;
                    (IdxSrc::Field(f.name.clone(), f.ty.clone()), f.ty.clone())
                }
            };
            if let Some(f) = p.func {
                let res = f.result_type(&ity).map_err(|e| format!("index {}: {e}", ix.name))?;
                src = IdxSrc::Expr(f, Box::new(src), ity);
                ity = res;
            }
            let pt = match &ity {
                Type::Ref { .. } => oliviadb_core::typedkey::PartType::String(oliviadb_core::typedkey::Collation::Binary),
                t => crate::core::part_type(t)?,
            };
            parts.push((src, oliviadb_core::typedkey::KeyPart { ty: pt, desc: p.desc }));
        }
        let cond = match &ix.cond {
            None => None,
            Some(c) => {
                let src = match t.key.iter().position(|k| k.name == c.field) {
                    Some(i) => IdxSrc::Key(i),
                    None => {
                        let f = t.field(&c.field).ok_or_else(|| format!("index {}: no field {}", ix.name, c.field))?;
                        IdxSrc::Field(f.name.clone(), f.ty.clone())
                    }
                };
                Some(IdxCond { src, op: c.op, values: c.values.clone() })
            }
        };
        Ok(Self {
            declared: oliviadb_core::sha256::digest(crate::canon::index_json(ix).canonical().as_bytes()),
            fields: ix.parts.iter().map(|p| p.field.clone()).chain(ix.cond.iter().map(|c| c.field.clone())).collect(),
            name: ix.name.clone(),
            agg: agg_name.into(),
            ty,
            parts,
            unique: ix.unique,
            over: Default::default(),
            // A unique index is always maintained in the writing transaction: an entry built
            // afterwards could not refuse the duplicate (spec/schema.md 3, issue 219).
            asynchronous: ix.asynchronous && !ix.unique,
            cond,
        })
    }
}

pub fn text_of(x: &Json) -> String {
    match x {
        // An absent value is masked as the empty text, so that a mask does not tell whether
        // the field has a value (spec/schema.md 3).
        Json::Null => String::new(),
        Json::Str(s) | Json::Num(s) => s.clone(),
        Json::Int(i) => i.to_string(),
        Json::Bool(b) => b.to_string(),
        o => o.canonical(),
    }
}
/// The key value of an index part from a node's key or fields (`None`: the node has no
/// such field, as in a variant case it is not in).
fn part_value(src: &IdxSrc, key: &[KeyValue], fields: &[(String, Json)]) -> Result<Option<KeyValue>, String> {
    Ok(match src {
        IdxSrc::Expr(f, inner, ty) => match part_value(inner, key, fields)? {
            None => None,
            Some(v) => Some(f.apply_typed(ty, &v).map_err(|e| format!("index expression {}: {e}", f.name()))?),
        },
        IdxSrc::Key(i) => Some(key[*i].clone()),
        IdxSrc::Field(name, ty) => match fields.iter().find(|(k, _)| k == name) {
            None => None,
            // An optional field without a value reads as null: the node has no entry in the
            // index (spec/schema.md 3: an absent part is not indexed).
            Some((_, Json::Null)) => None,
            Some((_, v)) => Some(match ty {
                Type::Ref { .. } => KeyValue::Str(text_of(v)),
                t => key_from_json(t, v).map_err(|e| format!("index field {name}: {e}"))?,
            }),
        },
    })
}

/// Whether a node meets the condition of a partial index. An absent field makes every
/// comparison unknown, which is not true (`spec/schema.md` 3).
fn cond_holds(c: &IdxCond, key: &[KeyValue], fields: &[(String, Json)]) -> bool {
    use crate::ir::IndexOp;
    let text = match &c.src {
        IdxSrc::Key(i) => Some(match &key[*i] {
            KeyValue::Int(n) => n.to_string(),
            KeyValue::Uint(n) => n.to_string(),
            KeyValue::Bool(b) => b.to_string(),
            KeyValue::Str(s) => s.clone(),
            KeyValue::Float(f) => f.to_string(),
            KeyValue::Bytes(_) => return c.op == IndexOp::Present,
        }),
        IdxSrc::Field(name, _) => match fields.iter().find(|(k, _)| k == name) {
            None | Some((_, Json::Null)) => None,
            Some((_, v)) => Some(text_of(v)),
        },
        IdxSrc::Expr(..) => return false,
    };
    let Some(t) = text else { return false };
    match c.op {
        IndexOp::Present => true,
        IndexOp::Eq => c.values[0] == t,
        IndexOp::Ne => c.values[0] != t,
        IndexOp::In => c.values.contains(&t),
    }
}

impl IndexInfo {
    /// Append the ordered parts; false means there is no entry (partial or absent).
    pub fn encode(&self, k: &mut Vec<u8>, key: &[KeyValue], fields: &[(String, Json)]) -> Result<bool, String> {
        if self.cond.as_ref().is_some_and(|c| !cond_holds(c, key, fields)) {
            return Ok(false);
        }
        for (src, part) in &self.parts {
            let Some(v) = part_value(src, key, fields)? else { return Ok(false) };
            oliviadb_core::typedkey::encode(k, part, &v).map_err(|e| format!("index {}: {e}", self.name))?;
        }
        Ok(true)
    }
}
