// SPDX-License-Identifier: Apache-2.0
//! What a profile shows of a node type, whatever the node: the fields some reading grant
//! (`get`, `list`, `range`, `watch`) shows. Where the schema itself is described to a caller
//! (type descriptors, `GET /v1/layouts/{id}`, the data catalog), nothing else is named
//! (`spec/native-protocol.md` 5).

use super::keys::pct_encode;
use super::{Agg, Native, TypeInfo, View};
use oliviadb_schema::codec::type_name;
use oliviadb_schema::guard::Access;
use oliviadb_schema::ir::Type;

pub(crate) struct Seen {
    any: bool,
    all: bool,
    fields: Vec<String>,
    except: Vec<String>,
}

impl Seen {
    /// Whether the profile reads nodes of the type at all.
    pub(crate) fn any(&self) -> bool {
        self.any
    }

    pub(crate) fn field(&self, name: &str) -> bool {
        self.any && (self.all || self.fields.iter().any(|f| f == name)) && !self.except.iter().any(|f| f == name)
    }

    pub(crate) fn add(&mut self, other: Seen) {
        self.any |= other.any;
        self.all |= other.all;
        self.fields.extend(other.fields);
        self.except.extend(other.except);
    }

    pub(crate) fn none() -> Seen {
        Seen { any: false, all: false, fields: vec![], except: vec![] }
    }
}

/// The type text of a field that is not shown: what a reader needs to step over it, without
/// the names a type carries (enum members and labels, a reference's target).
pub(crate) fn unnamed_type(ty: &Type) -> String {
    match ty {
        Type::Enum(_) => r#"{"enum":[]}"#.into(),
        Type::Ref { .. } => r#"{"on_delete":"restrict","ref":""}"#.into(),
        other => type_name(other),
    }
}

/// A field of a layout as `seen` names it: its name and type, or an empty name and the type
/// without names.
pub(crate) fn named(seen: &Seen, name: &str, ty: &Type) -> (String, String) {
    if seen.field(name) { (name.to_string(), type_name(ty)) } else { (String::new(), unnamed_type(ty)) }
}

impl Native {
    /// A path that stands for every node of a type: its levels with any key, the last one
    /// without (`list`: a listing) or with it.
    pub(super) fn type_path(agg: &Agg, ty: usize, list: bool) -> String {
        let mut types = vec![ty];
        while let Some(up) = agg.types[*types.last().unwrap()].parent {
            types.push(up);
        }
        types.reverse();
        let mut s = agg.name.clone();
        for (i, &t) in types.iter().enumerate() {
            s.push('/');
            s.push_str(&pct_encode(&agg.types[t].name));
            if !(list && i + 1 == types.len()) {
                s.push_str("=_");
            }
        }
        s
    }

    pub(crate) fn seen(v: &View, agg: &Agg, ty: usize) -> Seen {
        let (keyed, listing) = (Self::type_path(agg, ty, false), Self::type_path(agg, ty, true));
        let mut seen = Seen::none();
        for (p, access) in [(&keyed, Access::Get), (&listing, Access::List { limit: Some(1) }), (&keyed, Access::Watch)] {
            let d = v.guard.check(p, &access);
            if d.allowed {
                seen.add(Seen { any: true, all: d.fields.is_none(), fields: d.fields.unwrap_or_default(), except: d.except });
            }
        }
        seen
    }

    /// Whether a rule of the type names only fields the profile shows.
    pub(crate) fn rule_shown(seen: &Seen, ty: &TypeInfo, rule: &oliviadb_schema::rule::Expr) -> bool {
        rule.names().iter().all(|n| ty.node.field(n).is_none() || ty.key.iter().any(|k| k.name == *n) || seen.field(n))
    }
}
