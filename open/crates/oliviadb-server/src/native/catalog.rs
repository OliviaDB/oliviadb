// SPDX-License-Identifier: Apache-2.0
//! The native aggregates of `GET /v1/data/catalog`, as the caller's profile sees them
//! (`spec/native-protocol.md` 5): the types some grant covers, and of each the names of the
//! fields the profile reads or writes. A field is named only if the caller can see it or has
//! to name it to write it; what is left out has no name, count or place here.

use super::{Agg, Native, TypeInfo, View};
use crate::{App, Caller};
use oliviadb_schema::guard::{Access, Decision};
use serde_json::{Value, json};

/// What the profile may do with the nodes of one type.
struct Reach {
    /// The decisions that serve a read of the type: a keyed read, a listing, a tree read
    /// and a watch; only those that are allowed.
    read: Vec<Decision>,
    insert: bool,
    update: bool,
    delete: bool,
}

impl Reach {
    fn of(v: &View, agg: &Agg, ty: usize) -> Reach {
        let (keyed, listing) = (Native::type_path(agg, ty, false), Native::type_path(agg, ty, true));
        let may = |access: Access| v.guard.check(&keyed, &access).allowed || v.guard.check_propose(&keyed, &access).allowed;
        let read = [(&keyed, Access::Get), (&listing, Access::List { limit: Some(1) }), (&listing, Access::List { limit: None }), (&keyed, Access::Watch)]
            .into_iter()
            .map(|(path, access)| v.guard.check(path, &access))
            .filter(|d| d.allowed)
            .collect();
        Reach {
            read,
            insert: may(Access::Insert) || v.guard.check(&listing, &Access::Insert).allowed,
            update: may(Access::Update { fields: vec![] }),
            delete: may(Access::Delete),
        }
    }

    fn any(&self) -> bool {
        !self.read.is_empty() || self.insert || self.update || self.delete
    }
}

/// The names of a type's fields: the key parts, then the others of the current layout.
fn names(t: &TypeInfo) -> Vec<&str> {
    let mut names: Vec<&str> = t.key.iter().map(|k| k.name.as_str()).collect();
    for n in t.codec.names() {
        if !names.contains(&n) {
            names.push(n);
        }
    }
    names
}

impl Native {
    /// The aggregates of which the caller's profile reads or writes some type. A caller
    /// without an access profile sees none.
    pub(crate) fn console_catalog(&self, app: &App, caller: &Caller) -> Vec<Value> {
        let Ok(v) = self.view(app, caller) else { return vec![] };
        let admin = caller.identity.profiles.contains(&oliviadb_mcp::Profile::Admin);
        self.aggs.values().filter_map(|a| Self::catalog_aggregate(&v, a, admin)).collect()
    }

    fn catalog_aggregate(v: &View, a: &Agg, admin: bool) -> Option<Value> {
        let reach: Vec<Reach> = (0..a.types.len()).map(|ty| Reach::of(v, a, ty)).collect();
        // A type no grant covers is not named; the types above a covered one are in its
        // paths, so the caller has to know them.
        let mut named: Vec<bool> = reach.iter().map(Reach::any).collect();
        for ty in 0..a.types.len() {
            let mut at = a.types[ty].parent.filter(|_| reach[ty].any());
            while let Some(up) = at {
                named[up] = true;
                at = a.types[up].parent;
            }
        }
        let types: Vec<Value> = (0..a.types.len()).filter(|&ty| named[ty]).map(|ty| Self::catalog_type(v, a, ty, &reach[ty], admin)).collect();
        (!types.is_empty()).then(|| json!({"name": a.name, "types": types}))
    }

    fn catalog_type(v: &View, a: &Agg, ty: usize, reach: &Reach, admin: bool) -> Value {
        let t = &a.types[ty];
        // `layout` is the id of the type's current layout, as `GET /v1/layouts/{id}` and the
        // native protocol's descriptors name it: a client compares it with its own.
        let layout = format!("sha256:{}", t.layout_def.digest().iter().map(|b| format!("{b:02x}")).collect::<String>());
        let mut j = json!({"name": t.name, "parent": t.parent.map(|p| a.types[p].name.clone()), "layout": layout});
        let key = |n: &str| t.key.iter().any(|k| k.name == n);
        if !reach.read.is_empty() {
            let shown = |n: &str| key(n) || reach.read.iter().any(|d| Self::granted_field(d, n));
            let fields: Vec<&str> = names(t).into_iter().filter(|n| shown(n)).collect();
            let grants = v.guard.reading_fields(&Self::type_path(a, ty, false));
            let listing = v.guard.reading_fields(&Self::type_path(a, ty, true));
            let left_out = |n: &str| grants.iter().chain(&listing).any(|g| g.is_some_and(|g| !g.iter().any(|f| f == n)));
            let partial: Vec<&str> = fields.iter().copied().filter(|n| !key(n) && left_out(n)).collect();
            let masked: Vec<&str> = fields.iter().copied().filter(|n| Self::mask_of(v, a, t, n).is_some()).collect();
            if !partial.is_empty() {
                j["partial"] = json!(partial);
            }
            if !masked.is_empty() {
                j["masked"] = json!(masked);
            }
            j["fields"] = json!(fields);
        }
        // An insert gives every field of the type; an update only the fields a grant names.
        let keyed = Self::type_path(a, ty, false);
        let writable: Vec<&str> = names(t)
            .into_iter()
            .filter(|n| reach.insert || (reach.update && !key(n) && v.guard.check(&keyed, &Access::Update { fields: vec![n.to_string()] }).allowed))
            .collect();
        if !writable.is_empty() {
            j["writable"] = json!(writable);
        }
        // Row rules hide whole nodes: that a node is not there is then no certain answer.
        let mut at = Some(ty);
        while let Some(i) = at {
            if Self::has_rows(v, &a.types[i]) {
                j["rows"] = json!(true);
            }
            at = a.types[i].parent;
        }
        // A rule that names a field the profile does not show is left out, and the type
        // says that something is.
        let seen = Native::seen(v, a, ty);
        let shown = |r: &oliviadb_schema::rule::Expr| admin || Native::rule_shown(&seen, t, r);
        let conditions: Vec<Value> =
            t.conditions.iter().filter(|c| shown(&c.expr)).map(|c| json!({"name": c.name, "expr": c.text, "after": c.after})).collect();
        let checks: Vec<Value> = t.checks.iter().filter(|(_, _, r)| shown(r)).map(|(n, e, _)| json!({"name": n, "expr": e})).collect();
        if conditions.len() < t.conditions.len() || checks.len() < t.checks.len() {
            j["rules_omitted"] = json!(true);
        }
        if !conditions.is_empty() {
            j["conditions"] = conditions.into();
        }
        if !checks.is_empty() {
            j["checks"] = checks.into();
        }
        j
    }
}
