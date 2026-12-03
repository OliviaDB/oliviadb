// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Tree schemas: the node types of a namespace, their parent/child structure and the
//! shape of their path-key components.

use crate::error::{Error, Result};
use std::collections::HashMap;

/// How the siblings of one node type are ordered and identified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Twins {
    /// The key field identifies the node among its siblings of this type.
    UniqueKey,
    /// Nodes are ordered by key; equal keys are ordered by an ordinal.
    DuplicateKey,
    /// No key field: siblings are ordered by an ordinal only.
    Unkeyed,
}

#[derive(Debug, Clone)]
pub struct NodeType {
    pub name: String,
    /// Sibling-type order code (unique in the schema).
    pub code: u16,
    /// Index of the parent type, `None` for the root type.
    pub parent: Option<usize>,
    /// Depth: 1 for the root.
    pub level: u8,
    /// Length of the placement bucket in front of the key (0: none).
    pub bucket_len: u8,
    /// Length of the key field in the path key (0 for unkeyed types).
    pub key_len: u16,
    pub twins: Twins,
    /// Whether the component carries an ordinal (derived from `twins`).
    pub ordinal: bool,
    /// Format-2 key parts (`crate::typedkey`); empty: format 1 (raw `key_len` bytes).
    pub parts: Vec<crate::typedkey::KeyPart>,
}

impl NodeType {
    /// The key format: 1 (raw bytes, the DL/I format) or 2 (typed parts).
    pub fn key_format(&self) -> u8 {
        if self.parts.is_empty() { 1 } else { 2 }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Schema {
    pub types: Vec<NodeType>,
    codes: HashMap<u16, usize>,
}

/// What a caller declares for each type; codes are assigned by [`Schema::new`].
#[derive(Debug, Clone)]
pub struct TypeDecl {
    pub name: String,
    pub parent: Option<usize>,
    pub bucket_len: u8,
    pub key_len: u16,
    pub twins: Twins,
}

/// Gap between consecutive type codes.
pub const CODE_GAP: u16 = 0x0100;

impl Schema {
    /// Build a schema from declarations listed in pre-order (every parent before its
    /// children, siblings in their intended order). Codes are `0x0100 * (i + 1)`.
    pub fn new(decls: Vec<TypeDecl>) -> Result<Schema> {
        let mut types: Vec<NodeType> = Vec::with_capacity(decls.len());
        let mut codes = HashMap::new();
        if decls.len() >= 0xFF {
            return Err(Error::Invalid("too many node types".into()));
        }
        for (i, d) in decls.into_iter().enumerate() {
            let level = match d.parent {
                None => {
                    if i != 0 {
                        return Err(Error::Invalid(format!("{}: only the first type can be the root", d.name)));
                    }
                    1
                }
                Some(p) if p < i => types[p].level + 1,
                Some(_) => {
                    return Err(Error::Invalid(format!("{}: parent declared after the child", d.name)));
                }
            };
            if d.twins == Twins::Unkeyed && d.key_len != 0 {
                return Err(Error::Invalid(format!("{}: unkeyed type with a key length", d.name)));
            }
            let code = CODE_GAP * (i as u16 + 1);
            codes.insert(code, i);
            types.push(NodeType {
                name: d.name,
                code,
                parent: d.parent,
                level,
                bucket_len: d.bucket_len,
                key_len: d.key_len,
                twins: d.twins,
                ordinal: d.twins != Twins::UniqueKey,
                parts: vec![],
            });
        }
        Ok(Schema { types, codes })
    }

    /// Make a type's key format 2: typed key parts instead of raw bytes. The type must be
    /// declared keyed with key length 0 (the parts' encodings give the length).
    pub fn set_key_parts(&mut self, ty: usize, parts: Vec<crate::typedkey::KeyPart>) -> Result<()> {
        let t = self.types.get_mut(ty).ok_or_else(|| Error::Invalid(format!("no node type {ty}")))?;
        if parts.is_empty() || t.twins == Twins::Unkeyed || t.key_len != 0 {
            return Err(Error::Invalid(format!("{}: typed key parts need a keyed type declared with key length 0", t.name)));
        }
        t.parts = parts;
        Ok(())
    }

    /// Give types codes of their own instead of the ones their places gave them (`None`
    /// keeps a type's code): a type added later takes a free code between its
    /// neighbours, so the codes of the types already stored do not move. The codes must
    /// stay unique and nonzero, and siblings in code order.
    pub fn set_codes(&mut self, codes: &[Option<u16>]) -> Result<()> {
        if codes.len() != self.types.len() {
            return Err(Error::Invalid("one code (or none) per node type".into()));
        }
        let mut map = HashMap::new();
        for (i, t) in self.types.iter().enumerate() {
            let c = codes[i].unwrap_or(t.code);
            if c == 0 || map.insert(c, i).is_some() {
                return Err(Error::Invalid(format!("{}: code {c:#06x} is 0 or used twice", t.name)));
            }
        }
        for (i, t) in self.types.iter().enumerate() {
            let c = codes[i].unwrap_or(t.code);
            // The previous sibling (same parent, declared before) must have a lower code.
            if let Some(j) = (0..i).rev().find(|&j| self.types[j].parent == t.parent) {
                let b = codes[j].unwrap_or(self.types[j].code);
                if b >= c {
                    return Err(Error::Invalid(format!("{}: code {c:#06x} is not above its previous sibling's {b:#06x}", t.name)));
                }
            }
        }
        for (i, t) in self.types.iter_mut().enumerate() {
            if let Some(c) = codes[i] {
                t.code = c;
            }
        }
        self.codes = map;
        Ok(())
    }

    pub fn by_code(&self, code: u16) -> Option<usize> {
        self.codes.get(&code).copied()
    }

    pub fn by_name(&self, name: &str) -> Option<usize> {
        self.types.iter().position(|t| t.name == name)
    }

    /// Children of `ty` in sibling order.
    pub fn children(&self, ty: usize) -> impl Iterator<Item = usize> + '_ {
        self.types.iter().enumerate().filter(move |(_, t)| t.parent == Some(ty)).map(|(i, _)| i)
    }

    /// Whether `anc` is `ty` or one of its ancestors.
    pub fn is_ancestor_or_self(&self, anc: usize, mut ty: usize) -> bool {
        loop {
            if ty == anc {
                return true;
            }
            match self.types[ty].parent {
                Some(p) => ty = p,
                None => return false,
            }
        }
    }

    /// The chain of types from the root to `ty`.
    pub fn path_of(&self, ty: usize) -> Vec<usize> {
        let mut v = vec![ty];
        let mut t = ty;
        while let Some(p) = self.types[t].parent {
            v.push(p);
            t = p;
        }
        v.reverse();
        v
    }
}
