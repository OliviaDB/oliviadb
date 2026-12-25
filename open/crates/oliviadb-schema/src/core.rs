// SPDX-License-Identifier: Apache-2.0
//! An aggregate as the engine's tree schema ([`oliviadb_core::schema::Schema`]): node types in
//! pre-order, their twin rules and key shapes (format 1: raw key bytes; format 2: typed
//! parts, `spec/path-keys.md`).

use crate::ir::{Aggregate, NodeType, Twins, Type};
use oliviadb_core::schema::{Schema, Twins as CoreTwins, TypeDecl};
use oliviadb_core::typedkey::{Collation, KeyPart, PartType};

fn twins(t: Twins) -> CoreTwins {
    match t {
        Twins::Unique => CoreTwins::UniqueKey,
        Twins::Duplicate => CoreTwins::DuplicateKey,
        Twins::Ordered => CoreTwins::Unkeyed,
    }
}

/// A key part's type in format 2.
pub fn part_type(t: &Type) -> Result<PartType, String> {
    Ok(match t {
        Type::Int { signed: true, .. } => PartType::Int,
        Type::Int { signed: false, .. } => PartType::Uint,
        Type::Decimal { scale, .. } => PartType::Decimal { scale: *scale as u32 },
        Type::Date => PartType::Date,
        Type::Timestamp => PartType::Timestamp,
        Type::Float64 => PartType::Float64,
        Type::Bool => PartType::Bool,
        Type::Bytes(n) => PartType::FixedBytes(*n as usize),
        Type::String { collation, .. } => PartType::String(match collation.as_deref() {
            None | Some("binary") => Collation::Binary,
            Some("fold") => Collation::Fold,
            Some(c) => match c.strip_prefix("ebcdic(").and_then(|x| x.strip_suffix(')')).and_then(|x| x.parse().ok()) {
                Some(cp) => Collation::Ebcdic(cp),
                None => return Err(format!("collation {c}: binary, fold or ebcdic(<code page>)")),
            },
        }),
        Type::Text | Type::Enum(_) => PartType::String(Collation::Binary),
        // A reference in a key is the key of its target, a string part (spec/schema.md 4.15).
        Type::Ref { .. } => PartType::String(Collation::Binary),
    })
}

/// The length of a format-1 key (its one bytes(n) part).
fn raw_len(n: &NodeType) -> Result<u16, String> {
    match n.key.as_slice() {
        [] => Ok(0),
        [k] => match k.ty {
            Type::Bytes(l) => u16::try_from(l).map_err(|_| format!("{}: key of {l} bytes, at most {} allowed", n.name, u16::MAX)),
            _ => Err(format!("{}: a format-1 key is bytes(n)", n.name)),
        },
        _ => Err(format!("{}: a format-1 key has one part", n.name)),
    }
}

/// The engine schema of an aggregate. `root_bucket`: the length of the placement bucket in
/// front of the root key (0: key order; the DL/I layer gives its HDAM and HALDB lengths).
/// Types without a declared `code` get the engine's pre-order codes (`0x0100 * (i+1)`).
pub fn core_schema(a: &Aggregate, root_bucket: u8) -> Result<Schema, String> {
    let mut all = vec![];
    fn walk<'a>(n: &'a NodeType, parent: Option<usize>, out: &mut Vec<(&'a NodeType, Option<usize>)>) {
        let me = out.len();
        out.push((n, parent));
        for c in &n.children {
            walk(c, Some(me), out);
        }
    }
    walk(&a.root, None, &mut all);
    let mut decls = vec![];
    for (i, (n, parent)) in all.iter().enumerate() {
        let key_len = if n.key_format == 1 { raw_len(n)? } else { 0 };
        decls.push(TypeDecl { name: n.name.clone(), parent: *parent, bucket_len: if i == 0 { root_bucket } else { 0 }, key_len, twins: twins(n.twins) });
    }
    let mut s = Schema::new(decls).map_err(|e| e.to_string())?;
    for (i, (n, _)) in all.iter().enumerate() {
        if n.key_format == 2 && !n.key.is_empty() {
            let parts = n.key.iter().map(|k| part_type(&k.ty).map(|t| KeyPart { ty: t, desc: k.desc })).collect::<Result<Vec<_>, _>>()?;
            s.set_key_parts(i, parts).map_err(|e| e.to_string())?;
        }
    }
    // Declared codes (fixed at the first deployment).
    let codes: Vec<Option<u16>> = all.iter().map(|(n, _)| n.code).collect();
    if codes.iter().any(|c| c.is_some()) {
        s.set_codes(&codes).map_err(|e| e.to_string())?;
    }
    Ok(s)
}
