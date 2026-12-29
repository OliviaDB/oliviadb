// SPDX-License-Identifier: Apache-2.0
//! The tables a session sees: one table per segment type of the served databases, one
//! view per REDEFINES variant, columns from the segment's layout, under the session's
//! agent PSB.
//!
//! * Schema: the DBD name, table: the segment name, columns: the layout's field names,
//!   all lower case with `-` as `_`.
//! * Key columns: the sequence fields of the segment's ancestors (`<parent>_<field>`) and
//!   its own, plus an occurrence number (`<parent>_seq`, `seq`) where twins are not told
//!   apart by a unique key. Together they are the primary key (the concatenated key);
//!   the ancestors' columns are the foreign key to the parent table.
//! * The column layout of a segment is the default layout of the registry when the store
//!   has one, else the semantic catalog's layout, else the DBD's FIELD statements. Each
//!   stored version is decoded by its writer's layout and its values are matched to the
//!   columns by field name (a field the writer's layout lacks reads as NULL).
//! * REDEFINES: the base table holds the fields every variant has; a view
//!   `<segment>_<discriminator>_<values>` per variant adds that variant's fields and
//!   holds the rows of that variant: the variant the writer recorded, else the one whose
//!   discriminator values match.
//! * Rights: a table exists for the session only when the PSB names its segment
//!   (SENSEG), a column only when its field is sensitive (SENFLD; PROCOPT=K: the key
//!   only); masked columns (MASK, PDATA) are text and show the masked value; ROWS
//!   predicates filter rows. Masks and predicates are those of the compiled agent PSB
//!   (`oliviadb_dli_view::agentpsb::AgentPsb::compile`), applied before anything else sees a row.

use crate::value::{Dec, SqlType, Val};
use oliviadb_dli::System;
use oliviadb_dli_view::agentpsb::AgentPsb;
use oliviadb_dli_view::layout::{Cond, Enc, FieldLayout, SegLayout};
use oliviadb_dli_view::replica::{Decoded, ReplicaSource};
use oliviadb_memory::operational::PathElem;
use oliviadb_memory::policy::{MaskHow, Policy, mask_value};
use oliviadb_memory::text::{TextMasker, apply_mask};
use std::collections::HashMap;
use std::sync::Arc;

/// Where a column's value comes from in a row's lineage (root first).
#[derive(Debug, Clone, PartialEq)]
pub enum ColSrc {
    /// The sequence field of the node at this level.
    Key(usize),
    /// Part `.1` of the key of the node at level `.0` (a key of several parts: native
    /// aggregates).
    KeyPart(usize, usize),
    /// The occurrence number among twins at this level.
    Seq(usize),
    /// A field of the row's own node.
    Field(String),
}

#[derive(Debug, Clone)]
pub struct Column {
    pub name: String,
    pub ty: SqlType,
    pub src: ColSrc,
    /// The policy attribute (`SEG.FIELD`) the column shows.
    pub attr: Option<String>,
    pub mask: Option<MaskHow>,
    /// Text that passes through the personal-data masker.
    pub pdata: bool,
    pub not_null: bool,
    /// For an enum column: (member name, stored code) of each member. A comparison with a
    /// text literal takes the name for its code and refuses a text that is neither.
    pub enum_members: Vec<(String, String)>,
}

impl Column {
    /// Whether the column shows the stored value (not masked): only such columns may
    /// steer a key lookup.
    pub fn plain(&self) -> bool {
        self.mask.is_none() && !self.pdata
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableKind {
    Base,
    View,
}

#[derive(Debug, Clone)]
pub struct ForeignKey {
    pub parent: String,
    pub cols: Vec<usize>,
    pub parent_cols: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Table {
    pub oid: u32,
    pub schema: String,
    pub name: String,
    pub dbd: String,
    pub seg: usize,
    pub segname: String,
    /// Segment indices from the root to this one.
    pub path: Vec<usize>,
    pub kind: TableKind,
    /// The variant a view holds.
    pub variant: Option<Cond>,
    /// A schema view (spec/schema.md 4.19): the table it reads, as `schema.name`.
    pub view_of: Option<String>,
    pub columns: Vec<Column>,
    pub pk: Vec<usize>,
    pub fk: Option<ForeignKey>,
    /// Whether the segment's twins are told apart by a unique key, per level.
    pub unique: Vec<bool>,
    /// Whether each level has a sequence field.
    pub keyed: Vec<bool>,
    /// The number of key parts of each level (0, or 1 for a DL/I sequence field).
    pub key_parts: Vec<usize>,
    /// Variants of the column layout (for the base table's description).
    pub variants: Vec<Cond>,
    /// `(column, key column)`: a column over the same bytes as the row's key (the DBD's FIELD
    /// name beside the copybook item over it). A condition on it reads by key.
    pub key_aliases: Vec<(usize, usize)>,
}

impl Table {
    pub fn col(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|c| c.name == name)
    }

    pub fn qualified(&self) -> String {
        format!("{}.{}", self.schema, self.name)
    }

    /// The key column of a level, if the session sees it.
    pub fn key_col(&self, level: usize) -> Option<usize> {
        self.columns.iter().position(|c| c.src == ColSrc::Key(level))
    }

    /// The columns of a level's key parts the session sees, in part order.
    pub fn key_cols(&self, level: usize) -> Vec<usize> {
        let mut v: Vec<(usize, usize)> = self
            .columns
            .iter()
            .enumerate()
            .filter_map(|(i, c)| match c.src {
                ColSrc::Key(l) if l == level => Some((0, i)),
                ColSrc::KeyPart(l, p) if l == level => Some((p, i)),
                _ => None,
            })
            .collect();
        v.sort();
        v.into_iter().map(|(_, i)| i).collect()
    }

    pub fn seq_col(&self, level: usize) -> Option<usize> {
        self.columns.iter().position(|c| c.src == ColSrc::Seq(level))
    }
}

/// A database's compiled policy, with the user's attributes.
pub struct Rights {
    pub policies: HashMap<String, Policy>,
    pub user: HashMap<String, String>,
    /// Key of TOKEN masks (the installation's: tokens equal those the agent API shows).
    pub key: [u8; 32],
    pub masker: Option<Arc<dyn TextMasker>>,
}

pub fn sql_name(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect()
}

fn field_type(f: &FieldLayout) -> SqlType {
    match f.enc {
        // A fixed-length field: character(n), its value padded with blanks as stored
        // (PostgreSQL documentation 8.3 "Character Types"; issue #6).
        Enc::Char => SqlType::Bpchar(f.len),
        Enc::Packed { scale, .. } => SqlType::Numeric((f.len * 2 - 1) as u32, scale as u32),
        Enc::Zoned { scale, .. } => SqlType::Numeric(f.len as u32, scale as u32),
        Enc::Binary { scale, .. } => {
            let p = match f.len {
                1 => 3,
                2 => 5,
                3..=4 => 10,
                _ => 20,
            };
            SqlType::Numeric(p, scale as u32)
        }
        Enc::Hex => SqlType::Bytea,
    }
}

/// The layout a segment's columns come from: the registry's default, else the catalog's
/// or the DBD's.
pub fn column_layout(src: &ReplicaSource, sys: &mut System, dbd: &str, seg: &str) -> Option<SegLayout> {
    let st = sys.store(dbd).ok()?;
    let si = st.dbd.segment(seg)?;
    if st.meta
        && let Ok(Some(n)) = sys.default_in(st.db_ix, dbd, seg, u64::MAX)
        && let Ok(Some(e)) = sys.layout_in(st.db_ix, n, u64::MAX)
    {
        return Some(SegLayout::from_registry(&e.layout, None));
    }
    Some(src.layout(&st.dbd, si))
}

fn sorted(c: &Cond) -> Cond {
    let mut v = c.values.clone();
    v.sort();
    Cond { field: c.field.clone(), values: v }
}

/// The tables of the databases the agent PSB names, as this session sees them.
pub fn build(
    src: &ReplicaSource,
    apsb: &AgentPsb,
    rights_user: HashMap<String, String>,
    key: [u8; 32],
    masker: Option<Arc<dyn TextMasker>>,
) -> Result<(Vec<Table>, Rights), String> {
    build_for(src, apsb, rights_user, key, masker, false)
}

/// [`build`] for a session whose PSB may also write when `writes` (update PROCOPTs accepted).
pub fn build_for(
    src: &ReplicaSource,
    apsb: &AgentPsb,
    rights_user: HashMap<String, String>,
    key: [u8; 32],
    masker: Option<Arc<dyn TextMasker>>,
    writes: bool,
) -> Result<(Vec<Table>, Rights), String> {
    let mut sys = src.system().lock().unwrap();
    let mut dbds = HashMap::new();
    let mut layouts: HashMap<(String, String), SegLayout> = HashMap::new();
    for pcb in &apsb.psb.pcbs {
        if !src.databases().contains(&pcb.dbd) {
            return Err(format!("agent PSB {}: database {} is not served", apsb.psb.name, pcb.dbd));
        }
        let d = sys.need_dbd(&pcb.dbd).map_err(|e| e.to_string())?;
        for s in &d.segments {
            if let Some(l) = column_layout(src, &mut sys, &d.name, &s.name) {
                layouts.insert((d.name.clone(), s.name.clone()), l);
            }
        }
        dbds.insert(pcb.dbd.clone(), d);
    }
    let policies = apsb.compile_for(&|n| dbds.get(n).cloned(), &|d, g| layouts.get(&(d.to_string(), g.to_string())).cloned(), writes)?;
    for p in policies.values() {
        if p.mask_personal_data && masker.is_none() {
            return Err(format!("policy {} masks personal data (PDATA) but no masker is configured", p.name));
        }
    }
    let mut tables = vec![];
    let mut names: Vec<&String> = policies.keys().collect();
    names.sort();
    for dname in names {
        let p = &policies[dname];
        let dbd = &dbds[dname];
        let schema = sql_name(&dbd.name);
        for (si, sg) in dbd.segments.iter().enumerate() {
            let path = dbd.path(si);
            if !path.iter().all(|&s| p.sees_attr(&dbd.segments[s].name)) {
                continue;
            }
            let lay = layouts.get(&(dbd.name.clone(), sg.name.clone())).cloned().unwrap_or_default();
            let col_of = |attr: String, name: String, ty: SqlType, src: ColSrc, not_null: bool| -> Option<Column> {
                if !p.sees_attr(&attr) {
                    return None;
                }
                let mask = p.mask_of(&attr).cloned();
                let pdata = p.mask_personal_data && matches!(ty, SqlType::Varchar(_) | SqlType::Bpchar(_) | SqlType::Text) && mask.is_none();
                let ty = if mask.is_some() || pdata { SqlType::Text } else { ty };
                Some(Column { name, ty, src, attr: Some(attr), mask, pdata, not_null, enum_members: vec![] })
            };
            let mut cols: Vec<Column> = vec![];
            let mut pk = vec![];
            let mut fk_cols = vec![];
            let mut fk_parent_cols = vec![];
            let mut unique = vec![];
            let mut keyed = vec![];
            let mut own_key = None;
            for (lvl, &s) in path.iter().enumerate() {
                let anc = &dbd.segments[s];
                let own = lvl + 1 == path.len();
                let prefix = if own { String::new() } else { format!("{}_", sql_name(&anc.name)) };
                unique.push(anc.unique_key());
                let kf = src.key_field(dbd, s);
                keyed.push(kf.is_some());
                if let Some(kf) = kf {
                    if own {
                        own_key = Some(kf.name.clone());
                    }
                    if let Some(c) =
                        col_of(format!("{}.{}", anc.name, kf.name), format!("{prefix}{}", sql_name(&kf.name)), field_type(&kf), ColSrc::Key(lvl), true)
                    {
                        if !own {
                            fk_cols.push(cols.len());
                            fk_parent_cols.push(format!(
                                "{}{}",
                                if lvl + 2 == path.len() { String::new() } else { format!("{}_", sql_name(&anc.name)) },
                                sql_name(&kf.name)
                            ));
                        }
                        pk.push(cols.len());
                        cols.push(c);
                    }
                }
                if !anc.unique_key() {
                    if !own {
                        fk_cols.push(cols.len());
                        fk_parent_cols.push(if lvl + 2 == path.len() { "seq".into() } else { format!("{prefix}seq") });
                    }
                    pk.push(cols.len());
                    cols.push(Column {
                        name: format!("{prefix}seq"),
                        ty: SqlType::Int4,
                        src: ColSrc::Seq(lvl),
                        attr: None,
                        mask: None,
                        pdata: false,
                        not_null: true,
                        enum_members: vec![],
                    });
                }
            }
            let mut variants: Vec<Cond> = vec![];
            for f in &lay.fields {
                match &f.cond {
                    None => {
                        if Some(&f.name) == own_key.as_ref() || cols.iter().any(|c| c.name == sql_name(&f.name)) {
                            continue;
                        }
                        if let Some(c) = col_of(format!("{}.{}", sg.name, f.name), sql_name(&f.name), field_type(f), ColSrc::Field(f.name.clone()), false) {
                            cols.push(c);
                        }
                    }
                    Some(c) => {
                        let c = sorted(c);
                        if !variants.contains(&c) {
                            variants.push(c);
                        }
                    }
                }
            }
            let mut key_aliases = vec![];
            if let Some(k) = cols.iter().position(|c| c.src == ColSrc::Key(path.len() - 1))
                && let Some(kf) = src.key_field(dbd, si)
                && matches!(kf.enc, Enc::Char)
            {
                for f in lay.fields.iter().filter(|f| f.cond.is_none() && f.offset == kf.offset && f.len == kf.len && matches!(f.enc, Enc::Char)) {
                    if let Some(a) = cols.iter().position(|c| c.src == ColSrc::Field(f.name.clone())) {
                        key_aliases.push((a, k));
                    }
                }
            }
            let fk = if path.len() > 1 && fk_cols.len() == fk_parent_cols.len() && !fk_cols.is_empty() {
                Some(ForeignKey { parent: sql_name(&dbd.segments[path[path.len() - 2]].name), cols: fk_cols, parent_cols: fk_parent_cols })
            } else {
                None
            };
            let base = Table {
                oid: 0,
                schema: schema.clone(),
                name: sql_name(&sg.name),
                dbd: dbd.name.clone(),
                seg: si,
                segname: sg.name.clone(),
                path: path.clone(),
                kind: TableKind::Base,
                variant: None,
                view_of: None,
                columns: cols,
                pk,
                fk,
                key_parts: keyed.iter().map(|&k| k as usize).collect(),
                unique,
                keyed,
                variants: variants.clone(),
                key_aliases,
            };
            for v in &variants {
                let mut t = base.clone();
                t.kind = TableKind::View;
                t.name = format!("{}_{}_{}", base.name, sql_name(&v.field), v.values.iter().map(|x| sql_name(x)).collect::<Vec<_>>().join("_"));
                t.variant = Some(v.clone());
                t.variants = vec![];
                for f in lay.fields.iter().filter(|f| f.cond.as_ref().is_some_and(|c| sorted(c) == *v)) {
                    if t.columns.iter().any(|c| c.name == sql_name(&f.name)) {
                        continue;
                    }
                    if let Some(c) = col_of(format!("{}.{}", sg.name, f.name), sql_name(&f.name), field_type(f), ColSrc::Field(f.name.clone()), false) {
                        t.columns.push(c);
                    }
                }
                tables.push(t);
            }
            tables.push(base);
        }
    }
    tables.sort_by(|a, b| (&a.schema, a.path.len(), &a.name).cmp(&(&b.schema, b.path.len(), &b.name)));
    // Stable object ids: in name order from the first user oid (16384).
    let mut order: Vec<usize> = (0..tables.len()).collect();
    order.sort_by(|&a, &b| (&tables[a].schema, &tables[a].name).cmp(&(&tables[b].schema, &tables[b].name)));
    for (i, ix) in order.into_iter().enumerate() {
        tables[ix].oid = 16384 + 2 * i as u32;
    }
    Ok((tables, Rights { policies, user: rights_user, key, masker }))
}

/// One node of a row's lineage: its path element and its decoded fields.
pub type Node = (PathElem, Decoded);

impl Rights {
    /// Whether the session may see a row with this lineage (ROWS predicates over the
    /// raw fields of the node and its ancestors).
    pub fn admits(&self, t: &Table, lineage: &[Node]) -> bool {
        let Some(p) = self.policies.get(&t.dbd) else { return false };
        if p.predicates.is_empty() {
            return true;
        }
        let scope: Vec<(String, String)> = lineage.iter().flat_map(|(e, d)| d.fields.iter().map(move |(f, v)| (format!("{}.{f}", e.ty), v.clone()))).collect();
        let types: Vec<&str> = lineage.iter().map(|(e, _)| e.ty.as_str()).collect();
        p.admits_path(&scope, &types, &self.user)
    }

    /// Whether the ROWS predicates on the root segment hide the database record of `root`.
    /// Predicates on segments below it say nothing about the record as a whole.
    pub fn hides_record(&self, t: &Table, root: &Node) -> bool {
        let Some(p) = self.policies.get(&t.dbd) else { return true };
        let mut p = p.clone();
        p.predicates.retain(|q| q.attr.split_once('.').is_some_and(|(of, _)| of == root.0.ty));
        !p.predicates.is_empty()
            && !p.admits_path(&root.1.fields.iter().map(|(f, v)| (format!("{}.{f}", root.0.ty), v.clone())).collect::<Vec<_>>(), &[&root.0.ty], &self.user)
    }

    /// The value a column shows for a row (masks applied).
    pub fn value(&self, c: &Column, lineage: &[Node]) -> Val {
        let raw: Option<String> = match &c.src {
            ColSrc::Key(l) => lineage.get(*l).and_then(|(e, _)| e.key.clone()),
            ColSrc::KeyPart(..) => None,
            ColSrc::Seq(l) => return lineage.get(*l).map_or(Val::Null, |(e, _)| Val::Int(e.nth as i64)),
            ColSrc::Field(n) => lineage.last().and_then(|(_, d)| d.fields.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone())),
        };
        let Some(raw) = raw else { return Val::Null };
        if let Some(m) = &c.mask {
            return Val::Text(mask_value(m, &raw, &self.key));
        }
        if c.pdata {
            return Val::Text(match &self.masker {
                Some(mk) => apply_mask(&raw, &mk.spans(&raw)),
                None => "[masked]".into(),
            });
        }
        typed(c.ty, &raw)
    }
}

/// A decoded field's text as a value of the column's type; bytes that are not valid for
/// the field's encoding (decoded as `x:` and hexadecimal) read as NULL in a numeric
/// column and as that text in a character column.
pub fn typed(ty: SqlType, raw: &str) -> Val {
    match ty {
        SqlType::Numeric(..) | SqlType::Int4 | SqlType::Int8 => Dec::parse(raw).map_or(Val::Null, Val::Num),
        SqlType::Bytea => match raw.strip_prefix("x:") {
            Some(h) => Val::Bytes((0..h.len() / 2).filter_map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).ok()).collect()),
            None => Val::Bytes(raw.as_bytes().to_vec()),
        },
        // Bytes not valid for the encoding (`x:` and hexadecimal) are shown as that text.
        SqlType::Bpchar(n) if !raw.starts_with("x:") => {
            let pad = n.saturating_sub(raw.chars().count());
            Val::Char(format!("{raw}{}", " ".repeat(pad)), false)
        }
        _ => Val::Text(raw.to_string()),
    }
}

/// Whether a row belongs to a view's variant: the variant its writer recorded, else the
/// discriminator's value.
pub fn in_variant(v: &Cond, d: &Decoded) -> bool {
    match &d.variant {
        Some(r) => r.field == v.field && r.values == v.values,
        None => d.fields.iter().any(|(k, x)| *k == v.field && v.values.contains(x)),
    }
}
