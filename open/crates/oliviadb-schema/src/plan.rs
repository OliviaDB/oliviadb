// SPDX-License-Identifier: Apache-2.0
//! Schema evolution checks (`spec/schema.md` 4.5): what a candidate schema changes
//! against the deployed one, which changes break stored data or callers (refused), and
//! the codes of node types added (a free code between their neighbours, so stored keys
//! do not move).

use crate::ir::*;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// What changes (`aggregate A`, `node A/B`, `field A/B.f`, `index I`, `profile P`).
    pub what: String,
    pub change: String,
    /// Refused: the change breaks stored data or callers.
    pub breaking: bool,
    /// Accepted, but callers of the deployed version may be refused by it (a field added:
    /// their inserts do not give it, and an insert names every field).
    pub warning: bool,
    /// A breaking change that breaks callers only, never stored data, so `--allow-breaking` may
    /// always apply it. The others it applies only where no node of what they change is stored
    /// ([`not_forcible`]).
    pub callers_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub changes: Vec<Change>,
    /// Indexes to build (new or redefined), online.
    pub build: Vec<String>,
    /// Profiles added, removed or changed.
    pub profiles: Vec<String>,
    /// What a changed profile gains and loses, one line per difference (`warning` set: access
    /// is lost, `Change::what` is `profile NAME`; OliviaDB/oliviadb#455).
    pub profile_changes: Vec<Change>,
    /// The candidate with every node type's code filled in: what is deployed when the
    /// plan has no breaking change.
    pub deployed: Schema,
}

impl Plan {
    pub fn breaking(&self) -> bool {
        self.changes.iter().any(|c| c.breaking)
    }

    /// A deployed profile loses access with this plan (a grant removed or narrowed, a row rule,
    /// mask, quota or approval added, a profile removed).
    pub fn loses_access(&self) -> bool {
        self.profile_changes.iter().any(|c| c.warning) || self.profiles.iter().any(|p| p.ends_with("removed (its callers are refused)"))
    }

    /// The fields that become required with a backfill (`optional -> required with backfill`), as
    /// (type path `Aggregate[/Child...]`, field name): nodes written while they were optional may hold no
    /// value, and readers substitute the backfill until a data step has written it (`for T fill F = "v"`).
    pub fn becomes_required(&self) -> Vec<(String, String)> {
        self.changes
            .iter()
            .filter(|c| !c.breaking && c.change.starts_with("optional -> required with backfill"))
            .filter_map(|c| c.what.strip_prefix("field ")?.rsplit_once('.').map(|(t, f)| (t.to_string(), f.to_string())))
            .collect()
    }

    pub fn to_text(&self) -> String {
        let mut s = String::new();
        if self.changes.is_empty() && self.profiles.is_empty() && self.profile_changes.is_empty() {
            s.push_str("no changes\n");
        }
        for c in &self.changes {
            s.push_str(&format!(
                "{} {}: {}\n",
                if c.breaking {
                    "REFUSED"
                } else if c.warning {
                    "warn   "
                } else {
                    "ok     "
                },
                c.what,
                c.change
            ));
        }
        for b in &self.build {
            s.push_str(&format!("build   index {b} online\n"));
        }
        for p in &self.profiles {
            s.push_str(&format!("profile {p}\n"));
        }
        for c in &self.profile_changes {
            s.push_str(&format!("{} {}: {}\n", if c.warning { "warning" } else { "ok     " }, c.what, c.change));
        }
        s.push_str(if self.breaking() { "plan refused: breaking changes\n" } else { "plan accepted\n" });
        s
    }
}

/// Whether records without a stored value for a field of the index `i` read another value for it
/// under `new` than under `old`: the field becomes required with a `backfill`, or its `backfill`
/// changes. The index is then built again although its declaration is the same.
pub fn backfill_changes(old: &Schema, new: &Schema, i: &Index) -> bool {
    let (Some(a), Some(b)) = (old.node(&i.on), new.node(&i.on)) else { return false };
    let of = |name: &str| {
        let f = b.field(name)?;
        let o = a.fields.iter().find(|o| o.number == f.number)?;
        Some((o.optional || o.backfill.is_some()) && o.backfill != f.backfill)
    };
    i.parts.iter().map(|p| &p.field).chain(i.cond.iter().map(|c| &c.field)).any(|f| of(f) == Some(true))
}

struct Ctx<'a> {
    changes: Vec<Change>,
    old: &'a Schema,
    /// Whether no node of a removed type (aggregate name, type path) is stored.
    empty: &'a dyn Fn(&str, &str) -> bool,
}

impl Ctx<'_> {
    fn add(&mut self, what: impl Into<String>, change: impl Into<String>, breaking: bool) {
        self.changes.push(Change { what: what.into(), change: change.into(), breaking, warning: false, callers_only: false });
    }

    /// A change that only callers are broken by when `breaking`.
    fn add_callers(&mut self, what: impl Into<String>, change: impl Into<String>, breaking: bool) {
        self.changes.push(Change { what: what.into(), change: change.into(), breaking, warning: false, callers_only: true });
    }

    fn warn(&mut self, what: impl Into<String>, change: impl Into<String>) {
        self.changes.push(Change { what: what.into(), change: change.into(), breaking: false, warning: true, callers_only: false });
    }
}

/// The value a node written before a required field was added reads for it: the type's empty
/// value (docs/schema-language.md, Types), for an enum its first member.
fn old_nodes_read(t: &Type) -> String {
    match t {
        Type::String { .. } | Type::Text => "\"\" (the empty string)".into(),
        Type::Bytes(n) => format!("{n} zero bytes"),
        Type::Int { .. } | Type::Float64 | Type::Decimal { .. } => "0".into(),
        Type::Date => "1970-01-01 (the epoch)".into(),
        Type::Timestamp => "1970-01-01T00:00:00Z (the epoch)".into(),
        Type::Bool => "false".into(),
        Type::Enum(m) => m.first().map_or("the first member".into(), |f| format!("{} (the first member)", f.name)),
        Type::Ref { .. } => "an empty reference".into(),
    }
}

/// `string(n)` to `string(m chars)`, or `string(n chars)` to `string(m chars)`, with m at least n
/// and one collation: every stored value still fits (spec/schema.md 4.17).
fn string_widens(a: &Type, b: &Type) -> bool {
    match (a, b) {
        (Type::String { len: x, collation: ca, .. }, Type::String { len: y, collation: cb, chars: true }) => a != b && ca == cb && y >= x,
        _ => false,
    }
}

/// A view is a name programs query: losing it or a column, or changing what a column holds, breaks
/// them; another body with the same columns does not (spec/schema.md 4.19).
fn compare_views(cx: &mut Ctx, old: &Schema, new: &Schema) {
    let columns =
        |sc: &Schema, v: &ViewDef| crate::view::resolve(sc, v).map(|r| r.columns.into_iter().map(|(n, _, t)| (n, t)).collect::<Vec<_>>()).unwrap_or_default();
    for o in &old.views {
        let what = format!("view {}", o.name);
        let Some(n) = new.views.iter().find(|n| n.name == o.name) else {
            cx.add(what, "removed: queries of it fail", true);
            continue;
        };
        let after = columns(new, n);
        let mut same = true;
        for (name, ty) in columns(old, o) {
            match after.iter().find(|(x, _)| *x == name) {
                None => cx.add(what.clone(), format!("column {name} removed"), true),
                Some((_, t)) if *t != ty && !string_widens(&ty, t) => cx.add(what.clone(), format!("column {name}: {} -> {}", tys(&ty), tys(t)), true),
                Some(_) => continue,
            }
            same = false;
        }
        if same && (o.from != n.from || o.columns != n.columns) {
            cx.add(what, "reads other fields under the same columns", false);
        }
    }
    for n in new.views.iter().filter(|n| old.views.iter().all(|o| o.name != n.name)) {
        cx.add(format!("view {}", n.name), "added", false);
    }
}

fn tys(t: &Type) -> String {
    crate::fmt::ty(t)
}

/// Node types of an aggregate by name (unique in an aggregate), with their parent's name
/// and their effective code (declared, or the engine's pre-order code).
fn index_nodes(a: &Aggregate) -> BTreeMap<String, (Option<String>, &NodeType, u16)> {
    let mut out = BTreeMap::new();
    let mut i = 0u16;
    fn walk<'a>(n: &'a NodeType, parent: Option<&str>, i: &mut u16, out: &mut BTreeMap<String, (Option<String>, &'a NodeType, u16)>) {
        *i += 1;
        let code = n.code.unwrap_or(oliviadb_core::schema::CODE_GAP.wrapping_mul(*i));
        out.insert(n.name.clone(), (parent.map(String::from), n, code));
        for c in &n.children {
            walk(c, Some(&n.name), i, out);
        }
    }
    walk(&a.root, None, &mut i, &mut out);
    out
}

/// The storage group a type is in: its own `group`, else its parent's, else `primary`
/// (spec/schema.md 4.10; names are compared without regard to case).
fn effective_group(nodes: &BTreeMap<String, (Option<String>, &NodeType, u16)>, name: &str) -> String {
    let mut cur = Some(name.to_string());
    while let Some(n) = cur {
        let Some((parent, t, _)) = nodes.get(&n) else { break };
        if let Some(g) = &t.group {
            return g.to_ascii_lowercase();
        }
        cur = parent.clone();
    }
    "primary".into()
}

/// Fields named by the old (deployed) schema's profiles: (type path, field) to what names it, as a refusal
/// quotes it ("the deployed profile app grants it (update Person/{id} fields(city))").
type Granted = HashMap<(String, String), String>;

fn granted_fields(sc: &Schema) -> Granted {
    let mut s = Granted::new();
    let split = |r: &str| r.rsplit_once('.').map(|(p, f)| (p.to_string(), f.to_string()));
    for p in &sc.profiles {
        let who = format!("the deployed profile {}", p.name);
        for g in &p.grants {
            let Ok(gp) = crate::path::GrantPath::parse(&g.path) else { continue };
            let tp = gp.type_path();
            let how = format!("{who} grants it ({})", grant_text(g));
            for f in g.fields.iter().flatten().chain(g.by.iter()) {
                s.entry((tp.clone(), f.clone())).or_insert_with(|| how.clone());
            }
            for k in g.except.iter().filter_map(|e| split(e)) {
                s.entry(k).or_insert_with(|| how.clone());
            }
        }
        for r in &p.rows {
            if let Some(c) = &r.cond {
                s.entry((r.on.clone(), c.field.clone())).or_insert_with(|| format!("{who} names it in a row rule on {}", r.on));
            }
        }
        for m in &p.masks {
            s.entry((m.on.clone(), m.field.clone())).or_insert_with(|| format!("{who} masks it"));
        }
    }
    s
}

/// The way past a field that a deployed profile names: its callers still send the old name.
fn way_out(named: &str, verb: &str) -> String {
    let what = if named.contains(" grants it (") { "the grant" } else { "the rule" };
    format!("{named}: remove {what} in one version, then {verb} the field in the next")
}

fn type_path_of(nodes: &BTreeMap<String, (Option<String>, &NodeType, u16)>, agg: &str, name: &str) -> String {
    let mut v = vec![name.to_string()];
    let mut cur = name.to_string();
    while let Some((Some(p), _, _)) = nodes.get(&cur) {
        v.push(p.clone());
        cur = p.clone();
    }
    v.pop();
    v.reverse();
    let mut s = agg.to_string();
    for x in v {
        s.push('/');
        s.push_str(&x);
    }
    s
}

fn compare_fields(cx: &mut Ctx, what: &str, tp: &str, o: &NodeType, n: &NodeType, granted: &Granted) {
    let on: HashMap<u32, &Field> = o.all_fields().map(|f| (f.number, f)).collect();
    let nn: HashMap<u32, &Field> = n.all_fields().map(|f| (f.number, f)).collect();
    let mut nums: Vec<u32> = on.keys().chain(nn.keys()).copied().collect::<HashSet<_>>().into_iter().collect();
    nums.sort();
    // A field gone and a field without a written number appearing in one change looks like a rename
    // that does not say so: the data would disappear from view (spec/schema.md 4.22).
    let added: Vec<&Field> = n.all_fields().filter(|f| f.pin != Pin::Written && !on.contains_key(&f.number)).collect();
    if !added.is_empty() {
        for a in o.all_fields().filter(|a| !nn.contains_key(&a.number) && !n.removed.contains(&a.name)) {
            let lines: Vec<String> = added.iter().map(|b| format!("`{}: {} renamed from {}`", b.name, crate::fmt::ty(&b.ty), a.name)).collect();
            cx.add(
                format!("field {what}.{}", a.name),
                format!(
                    "removed while {} is added: if it is a rename, write {}; if {} is gone on purpose, write `removed {}` in {tp}",
                    added.iter().map(|b| b.name.as_str()).collect::<Vec<_>>().join(", "),
                    lines.join(" or "),
                    a.name,
                    a.name
                ),
                true,
            );
        }
    }
    for k in nums {
        match (on.get(&k), nn.get(&k)) {
            (Some(a), None) => {
                let g = granted.get(&(tp.to_string(), a.name.clone()));
                cx.add_callers(
                    format!("field {what}.{}", a.name),
                    match g {
                        Some(named) => format!("removed (number {k}), but {}", way_out(named, "remove")),
                        None => format!("removed (number {k}; stored versions keep their bytes)"),
                    },
                    g.is_some(),
                );
            }
            (None, Some(b)) if b.optional => cx.add(
                format!("field {what}.{}", b.name),
                format!("added, optional (number {k}; older versions read it as absent, and inserts may omit it); the type gets a new layout with presence bytes"),
                false,
            ),
            (None, Some(b)) if b.backfill.is_some() => cx.add(
                format!("field {what}.{}", b.name),
                format!("added with a backfill (number {k}): a backfill is for a field that was optional and becomes required; add the field optional first"),
                true,
            ),
            (None, Some(b)) => cx.warn(
                format!("field {what}.{}", b.name),
                format!(
                    "added (number {k}; older versions read without it); nodes written before the change read {} for it, which looks like a real value; inserts that do not give it are refused, so clients of the older version cannot insert until they are regenerated; consider `optional` plus a `backfill` instead, so that absent is absent",
                    old_nodes_read(&b.ty)
                ),
            ),
            (Some(a), Some(b)) => {
                // A reference whose `on delete` rule changes: the rule is applied when a node is
                // deleted, it is not stored with the node, so only future deletes differ.
                let rule_only = matches!((&a.ty, &b.ty), (Type::Ref { target: x, on_delete: p, on_erase: pe, by: bx }, Type::Ref { target: y, on_delete: q, on_erase: qe, by: by_ }) if x == y && bx == by_ && (p != q || pe != qe));
                if rule_only && let (Type::Ref { on_delete: p, on_erase: pe, .. }, Type::Ref { on_delete: q, on_erase: qe, .. }) = (&a.ty, &b.ty) {
                    cx.warn(
                        format!("field {what}.{}", b.name),
                        format!(
                            "on delete {} -> {}, on erase {} -> {}: stored nodes are unchanged; deletes and erasures after the change follow the new rule",
                            p.word(),
                            q.word(),
                            pe.word(),
                            qe.word()
                        ),
                    );
                } else if a.ty != b.ty {
                    if string_widens(&a.ty, &b.ty) {
                        cx.add(
                            format!("field {what}.{}", b.name),
                            format!("limit widened ({} -> {}): every stored value fits; the type gets a new layout, nodes written before keep theirs", tys(&a.ty), tys(&b.ty)),
                            false,
                        );
                    }
                    let (reordered, widened) = match (&a.ty, &b.ty) {
                        (Type::Enum(x), Type::Enum(y)) => {
                            let preserves_all = x.iter().all(|m| y.iter().any(|z| z.name == m.name && z.value == m.value));
                            let same_set = preserves_all && y.len() == x.len() && y.iter().all(|z| x.iter().any(|m| m.name == z.name && m.value == z.value));
                            (same_set, preserves_all && y.len() > x.len())
                        }
                        _ => (false, false),
                    };
                    if reordered {
                        cx.add(format!("field {what}.{}", b.name), "enum members reordered", false);
                    } else if widened {
                        cx.add(format!("field {what}.{}", b.name), "enum widened", false);
                        if let (Type::Enum(x), Type::Enum(y)) = (&a.ty, &b.ty) {
                            let added: Vec<&str> = y.iter().filter(|z| !x.iter().any(|m| m.name == z.name)).map(|z| z.name.as_str()).collect();
                            if !added.is_empty() {
                                // spec/sdk-dsl.md 1: code of the older version reads a node that holds
                                // one of these members only as a SchemaMismatch naming the member.
                                cx.warn(
                                    format!("field {what}.{}", b.name),
                                    format!(
                                        "new member{} {}: code generated before the change reads every node except one that holds a new member, which it refuses with SchemaMismatch; regenerate and deploy the services that read it before writing the new member",
                                        if added.len() == 1 { "" } else { "s" },
                                        added.join(", ")
                                    ),
                                );
                            }
                        }
                    } else if !string_widens(&a.ty, &b.ty) {
                        let msg = if a.name == b.name {
                            format!(
                                "type change {} -> {} is not allowed (only an enum gains members); add a new field with a new number and copy the values (number {k})",
                                tys(&a.ty),
                                tys(&b.ty)
                            )
                        } else {
                            format!("number {k} reused with another type: {} -> {}", tys(&a.ty), tys(&b.ty))
                        };
                        cx.add(format!("field {what}.{}", b.name), msg, true);
                    }
                }
                if a.optional != b.optional {
                    let w = format!("field {what}.{}", b.name);
                    match (a.optional, &b.backfill) {
                        (false, _) => {
                            cx.add(w.clone(), "required -> optional (a new layout with presence bytes; stored versions keep theirs and all have a value)", false);
                            cx.warn(
                                w,
                                "code generated before the change cannot read a node whose value was cleared (it is null): regenerate and deploy the services that read it before any writer clears the field",
                            );
                        }
                        (true, Some(b)) => cx.add(
                            w,
                            format!("optional -> required with backfill {b:?}: a version written while the field was optional or before it existed reads {b:?} where it has no value (the stored bytes get it when the node is next written, or at once with `oliviadb migrate`)"),
                            false,
                        ),
                        (true, None) => cx.add(
                            w,
                            "optional -> required is refused: versions written while it was optional may hold no value; add a `backfill` clause to the field, or set a value on every node with `oliviadb migrate` first (spec/schema.md 9)",
                            true,
                        ),
                    }
                }
                if let (Some(was), false) = (&a.backfill, a.backfill == b.backfill || b.optional) {
                    cx.warn(
                        format!("field {what}.{}", b.name),
                        match &b.backfill {
                            Some(now) => format!("backfill {was:?} -> {now:?}: a version without a stored value for the field reads {now:?} from now on; one written since the field became required keeps the value it has"),
                            None => format!("backfill {was:?} removed: a version without a stored value for the field reads as absent, or as the type's empty value when it was written before the field existed; write the value first (`oliviadb migrate`), or keep the clause"),
                        },
                    );
                } else if let Some(bf) = b.backfill.as_ref().filter(|_| a.backfill != b.backfill && !(a.optional && !b.optional)) {
                    cx.warn(
                        format!("field {what}.{}", b.name),
                        format!(
                            "backfill {:?} has no effect: a backfill is read where an optional field that becomes required has no value, and this field was {} and stays {}",
                            bf,
                            if a.optional { "optional" } else { "required" },
                            if b.optional { "optional" } else { "required" },
                        ),
                    );
                }
                if a.pii != b.pii {
                    cx.warn(
                        format!("field {what}.{}", b.name),
                        format!(
                            "pii {} -> {}: readers under a profile with `pii masked` (and SQL and agent readers) see this field {} after the change",
                            a.pii.as_deref().unwrap_or("-"),
                            b.pii.as_deref().unwrap_or("-"),
                            if b.pii.is_some() { "masked" } else { "unmasked" }
                        ),
                    );
                }
                if a.name != b.name {
                    let g = granted.get(&(tp.to_string(), a.name.clone()));
                    cx.add_callers(
                        format!("field {what}.{}", a.name),
                        match g {
                            Some(named) => format!("renamed to {}, but {}", b.name, way_out(named, "rename")),
                            None => format!("renamed to {} (number {k} kept)", b.name),
                        },
                        g.is_some(),
                    );
                }
                if a.ims != b.ims {
                    cx.add(format!("field {what}.{}", b.name), "IMS definition changed (offset or length)", true);
                }
            }
            (None, None) => {}
        }
    }
    // Variants: the discriminator, and which fields each value selects.
    for (i, ov) in o.variants.iter().enumerate() {
        let Some(nv) = n.variants.get(i) else {
            cx.add(format!("node {what}"), format!("variant on field {} removed", ov.discriminator), true);
            continue;
        };
        if nv.discriminator != ov.discriminator {
            cx.add(format!("node {what}"), format!("a variant's discriminator changes from field {} to {}", ov.discriminator, nv.discriminator), true);
            continue;
        }
        for oc in &ov.cases {
            let of: HashSet<u32> = oc.fields.iter().map(|f| f.number).collect();
            for v in &oc.values {
                match nv.cases.iter().find(|c| c.values.contains(v)) {
                    None => cx.add(format!("node {what}"), format!("discriminator value {v:?} no longer selects a case"), true),
                    Some(nc) => {
                        let nf: HashSet<u32> = nc.fields.iter().map(|f| f.number).collect();
                        if !of.is_subset(&nf) {
                            cx.add(format!("node {what}"), format!("discriminator value {v:?} moves to another case"), true);
                        }
                    }
                }
            }
        }
    }
    if n.variants.len() > o.variants.len() {
        cx.add(format!("node {what}"), "variant added", false);
    }
}

fn compare_node(cx: &mut Ctx, agg: &str, tp: &str, o: &NodeType, n: &NodeType, granted: &Granted) {
    let what = tp.to_string();
    // A change of twin kind (ordered, duplicate, unique) is the reason; the key format and the
    // key parts that go with it are not reported on top of it.
    if o.twins != n.twins {
        cx.add(
            format!("node {what}"),
            format!(
                "twins {} -> {}: the stored nodes are keyed by the old kind, so it cannot change; add a new type and copy the nodes{}",
                o.twins.word(),
                n.twins.word(),
                // Before 0.6.0 a keyed child that said neither `unique` nor `duplicate` was
                // `duplicate` (issue 247): a schema written then now parses as `unique`.
                if o.twins == Twins::Duplicate && n.twins == Twins::Unique {
                    " (a keyed child that says neither unique nor duplicate is unique since 0.6.0: write `duplicate` to keep the stored kind, docs/upgrade-0.6.md)"
                } else {
                    ""
                }
            ),
            true,
        );
    } else if o.key_format != n.key_format {
        cx.add(format!("node {what}"), format!("key format {} -> {}", o.key_format, n.key_format), true);
    }
    if o.twins == n.twins && o.key.len() != n.key.len() {
        cx.add(format!("node {what}"), format!("key has {} parts, was {}", n.key.len(), o.key.len()), true);
    } else if o.twins == n.twins {
        for (a, b) in o.key.iter().zip(&n.key) {
            if string_widens(&a.ty, &b.ty) && a.desc == b.desc {
                cx.add(
                    format!("node {what}"),
                    format!("key part {}: limit widened ({} -> {}); the stored keys are unchanged", a.name, tys(&a.ty), tys(&b.ty)),
                    false,
                );
            } else if a.ty != b.ty || a.desc != b.desc {
                cx.add(format!("node {what}"), format!("key part {}: type, collation or direction changes ({} -> {})", a.name, tys(&a.ty), tys(&b.ty)), true);
            } else if a.name != b.name {
                cx.add(format!("node {what}"), format!("key part {} renamed to {}", a.name, b.name), false);
            }
            // The server-assigned key part (spec/schema.md 4.11): the stored nodes keep their keys.
            if a.auto != b.auto {
                cx.add(
                    format!("node {what}"),
                    if b.auto {
                        format!("key part {} is now `auto per_parent`: an insert at `+` takes the next counter value (the counter skips values that exist); stored nodes keep their keys", b.name)
                    } else {
                        format!("key part {} is no longer `auto per_parent`: inserts name its value", b.name)
                    },
                    false,
                );
            }
        }
    }
    let len = |t: &NodeType| t.ims.as_ref().and_then(|j| j.get("bytes")).and_then(|b| b.as_int());
    if let (Some(a), Some(b)) = (len(o), len(n))
        && b < a
    {
        cx.add(format!("node {what}"), format!("fixed length shrinks from {a} to {b} bytes"), true);
    }
    for r in &o.refs {
        match n.refs.iter().find(|x| x.name == r.name) {
            None => cx.add(format!("node {what}"), format!("ref {} removed", r.name), true),
            Some(x) if x.target != r.target => cx.add(format!("node {what}"), format!("ref {} now leads to {}", r.name, x.target), true),
            Some(x) if x.on_delete != r.on_delete || x.ims != r.ims => cx.add(format!("node {what}"), format!("ref {} delete rule changes", r.name), false),
            _ => {}
        }
    }
    for r in &n.refs {
        if !o.refs.iter().any(|x| x.name == r.name) {
            cx.add(format!("node {what}"), format!("ref {} added", r.name), false);
        }
    }
    if o.tier != n.tier {
        cx.add(format!("node {what}"), "tiering changes", false);
    }
    for c in &n.checks {
        match o.checks.iter().find(|x| x.name == c.name) {
            None => cx.warn(
                format!("node {what}"),
                format!("check {} added: nodes already stored are not checked, and a write of one that breaks it is refused", c.name),
            ),
            Some(x) if x.expr != c.expr => cx.warn(
                format!("node {what}"),
                format!("check {} changes: nodes already stored are not checked, and a write of one that breaks it is refused", c.name),
            ),
            _ => {}
        }
    }
    for c in &o.checks {
        if !n.checks.iter().any(|x| x.name == c.name) {
            cx.add(format!("node {what}"), format!("check {} removed", c.name), false);
        }
    }
    for c in &n.conditions {
        match o.conditions.iter().find(|x| x.name == c.name) {
            None => cx.add(format!("node {what}"), format!("condition {} added", c.name), false),
            Some(x) if x != c => cx.warn(format!("node {what}"), format!("condition {} changes: writes that ask for it get the new one", c.name)),
            _ => {}
        }
    }
    for c in &o.conditions {
        if !n.conditions.iter().any(|x| x.name == c.name) {
            cx.add(format!("node {what}"), format!("condition {} removed: writes that ask for it are refused", c.name), true);
        }
    }
    if o.expires != n.expires {
        // Nodes that are expired under the new rule are hidden at once and removed by the server.
        cx.add(format!("node {what}"), "expiry changes: nodes that are expired under the new rule disappear for readers", false);
    }
    if o.listing_index != n.listing_index {
        // The entries are built online before the index is read (spec/schema.md 4.8).
        cx.add(format!("node {what}"), "listing index changes (built online)", false);
    }
    // `auto commit_time` (spec/schema.md 4.11): the server writes the field on an insert.
    for b in n.all_fields() {
        if let Some(a) = o.all_fields().find(|a| a.number == b.number)
            && a.auto_time != b.auto_time
        {
            cx.add(
                format!("field {what}.{}", b.name),
                if b.auto_time {
                    "is now `auto commit_time`: inserts after the change are refused when they give it (the server writes the commit time); stored nodes keep their values"
                } else {
                    "is no longer `auto commit_time`: inserts give its value"
                },
                false,
            );
        }
    }
    // `acyclic` (spec/schema.md 4.14): references stored before are not walked.
    for b in n.all_fields().filter(|b| b.acyclic) {
        if o.all_fields().find(|a| a.number == b.number).is_none_or(|a| !a.acyclic) {
            cx.warn(
                format!("field {what}.{}", b.name),
                "is now `acyclic`: references already stored are not checked, so a cycle that exists stays until a write of a node on it",
            );
        }
    }
    compare_fields(cx, &what, tp, o, n, granted);
    let _ = agg;
}

/// The numbers of the fields a node type has lost are recorded, so that none is given again
/// (spec/schema.md 4.22).
fn retire(old: &NodeType, new: &mut NodeType) {
    let gone: std::collections::BTreeSet<u32> = old
        .all_fields()
        .map(|f| f.number)
        .chain(old.retired.iter().copied())
        .chain(new.retired.iter().copied())
        .filter(|n| new.all_fields().all(|f| f.number != *n))
        .collect();
    new.retired = gone.into_iter().collect();
    for c in &mut new.children {
        if let Some(o) = old.children.iter().find(|o| o.name == c.name) {
            retire(o, c);
        }
    }
}

/// Fill in the codes of a candidate aggregate: types already deployed keep theirs; a new
/// type takes a free code between its siblings' codes.
fn assign_codes(cx: &mut Ctx, agg: &str, new: &mut NodeType, old: &BTreeMap<String, (Option<String>, &NodeType, u16)>, used: &mut HashSet<u16>) {
    fn go(cx: &mut Ctx, agg: &str, n: &mut NodeType, old: &BTreeMap<String, (Option<String>, &NodeType, u16)>, used: &mut HashSet<u16>) {
        // Children: existing ones fixed first, then the new ones between them.
        let fixed: Vec<Option<u16>> = n.children.iter().map(|c| old.get(&c.name).map(|x| x.2)).collect();
        for (i, c) in n.children.iter_mut().enumerate() {
            if let Some(k) = fixed[i] {
                c.code = Some(k);
            }
        }
        for i in 0..n.children.len() {
            if n.children[i].code.is_some() {
                continue;
            }
            let lo = n.children[..i].iter().rev().find_map(|c| c.code).unwrap_or(0) as u32;
            let hi = n.children[i + 1..].iter().find_map(|c| c.code).map_or(0x1_0000u32, |c| c as u32);
            let mid = (lo + hi) / 2;
            let pick = (lo + 1..hi).filter(|c| !used.contains(&(*c as u16))).min_by_key(|c| (*c as i64 - mid as i64).abs());
            match pick {
                Some(c) => {
                    used.insert(c as u16);
                    n.children[i].code = Some(c as u16);
                }
                None => cx.add(format!("node {agg}/.../{}", n.children[i].name), format!("no free code between {lo:#06x} and {hi:#06x}"), true),
            }
        }
        for c in &mut n.children {
            go(cx, agg, c, old, used);
        }
    }
    new.code = Some(old.get(&new.name).map_or(oliviadb_core::schema::CODE_GAP, |x| x.2));
    used.insert(new.code.unwrap());
    go(cx, agg, new, old, used);
}

/// The plan of deploying `new` where `old` is deployed (`old` empty for a first
/// deployment).
pub fn plan(old: &Schema, new: &Schema) -> Plan {
    plan_with(old, new, &|_, _| false)
}

/// A scan of the store's tree for [`vacant_removed_types`]: `(start, end)` gives the entries of `[start, end)`.
pub type KeyScan<'a> = dyn FnMut(&[u8], Option<&[u8]>) -> Result<Vec<(Vec<u8>, Vec<u8>)>, String> + 'a;

/// The node types `old` has and `new` drops, of which no node is stored, as (aggregate, type path), for
/// [`plan_with`]. `scan(start, end)` reads the entries of `[start, end)` of the store's tree; `native` is
/// the key prefix of the native aggregates. It looks at the data only when a type is dropped: one pass
/// over the node keys, each read by the deployed schema's own key layout (the types keep their codes), so
/// a stored node of a dropped type is found whatever its tenant and parent (OliviaDB/oliviadb#591). The
/// server (at start) and `oliviadb schema plan|apply` and `migrate` (given a store) all use it.
pub fn vacant_removed_types(old: &Schema, new: &Schema, native: &[u8], scan: &mut KeyScan<'_>) -> Result<std::collections::BTreeSet<(String, String)>, String> {
    let mut vacant = std::collections::BTreeSet::new();
    for oa in &old.aggregates {
        let Some(na) = new.aggregate(&oa.name) else { continue };
        let (mut all, mut kept) = (vec![], vec![]);
        oa.root.walk(&oa.name, &mut all);
        na.root.walk(&na.name, &mut kept);
        let gone: std::collections::BTreeSet<&str> = all.iter().map(|(t, _)| t.as_str()).filter(|t| !kept.iter().any(|(k, _)| k == t)).collect();
        if gone.is_empty() || oa.root.key_format != 2 {
            continue;
        }
        let used = stored_types(oa, native, scan)?;
        vacant.extend(gone.into_iter().filter(|t| !used.contains(*t)).map(|t| (oa.name.clone(), t.to_string())));
    }
    Ok(vacant)
}

/// The type paths of the native aggregate `a` (as deployed) of which a node is stored.
fn stored_types(a: &Aggregate, native: &[u8], scan: &mut KeyScan<'_>) -> Result<std::collections::BTreeSet<String>, String> {
    let mut all = vec![];
    a.root.walk(&a.name, &mut all);
    let core = crate::core::core_schema(a, 0).map_err(|e| e.to_string())?;
    let mut used = std::collections::BTreeSet::new();
    let mut comps = vec![];
    for (k, _) in scan(native, oliviadb_core::pathkey::prefix_successor(native).as_deref())? {
        let rest = &k[native.len()..];
        let Some(t) = rest.iter().position(|b| *b == 0) else { continue };
        let Some(z) = rest[t + 1..].iter().position(|b| *b == 0).map(|z| z + t + 1) else { continue };
        if &rest[t + 1..z] != a.name.as_bytes() {
            continue;
        }
        if oliviadb_core::pathkey::split(&core, &rest[z + 1..], &mut comps).is_ok()
            && let Some(c) = comps.last()
            && let Some((tpath, _)) = all.get(c.ty)
        {
            used.insert(tpath.clone());
        }
    }
    Ok(used)
}

/// The breaking changes of `p` (planned from `old`) that `--allow-breaking` does not apply: a
/// version that is not above the deployed one, and a change of stored data where the store holds
/// nodes of what it changes. A server could not serve the first and would read the second wrongly,
/// so a step with one of them is refused, not recorded (OliviaDB/oliviadb#917).
pub fn not_forcible<'a>(old: &Schema, p: &'a Plan, native: &[u8], scan: &mut KeyScan<'_>) -> Result<Vec<&'a Change>, String> {
    let mut stored: BTreeMap<String, std::collections::BTreeSet<String>> = BTreeMap::new();
    for a in old.aggregates.iter().filter(|a| a.root.key_format == 2) {
        stored.insert(a.name.clone(), stored_types(a, native, scan)?);
    }
    let any = stored.values().any(|t| !t.is_empty());
    let under = |path: &str| {
        let agg = path.split('/').next().unwrap_or("");
        stored.get(agg).is_some_and(|t| t.iter().any(|t| t == path || t.strip_prefix(path).is_some_and(|r| r.starts_with('/'))))
            // The root's path is the aggregate's name and its types are below it.
            || (!path.contains('/') && stored.get(agg).is_some_and(|t| !t.is_empty()))
    };
    Ok(p.changes
        .iter()
        .filter(|c| c.breaking && !c.callers_only)
        .filter(|c| {
            if c.what == "schema" {
                return true;
            }
            if let Some(f) = c.what.strip_prefix("field ") {
                return under(f.rsplit_once('.').map_or(f, |x| x.0));
            }
            match c.what.strip_prefix("node ").or_else(|| c.what.strip_prefix("aggregate ")) {
                Some(path) => under(path),
                None => any,
            }
        })
        .collect())
}

/// What a store has deployed, for the one judgement of what may replace it that the server makes
/// at start and `oliviadb schema plan`, `schema apply` and `migrate` make offline
/// (OliviaDB/oliviadb#917).
#[derive(Debug, Clone)]
pub struct Deployed {
    /// The schema a candidate is planned against.
    pub schema: Schema,
    /// The lowest version of a schema of this name that may replace it.
    pub floor: i64,
    /// An offline step was recorded that stored data does not follow (a release up to 0.6.7
    /// applied it with `--allow-breaking`): the changes of it that are left aside, one a line.
    /// `schema` is then the schema the server last deployed.
    pub set_aside: Vec<String>,
}

/// The deployed schema of a store: `served` is the server's own record, `offline` the record of
/// the last offline step, `forced` the highest version an offline step applied with
/// `--allow-breaking`. The newer of the two records is deployed: an offline step is the
/// operator's decision, recorded in the store. Where a step forced since the server last deployed
/// changes stored data ([`not_forcible`]), the server's record stays the one planned against.
pub fn deployed_record(
    served: Option<Schema>,
    offline: Option<Schema>,
    forced: Option<i64>,
    native: &[u8],
    scan: &mut KeyScan<'_>,
) -> Result<Option<Deployed>, String> {
    let plain = |s: Schema, floor: i64| Some(Deployed { floor: floor.max(s.version), schema: s, set_aside: vec![] });
    Ok(match (served, offline) {
        (Some(s), Some(o)) if s.name == o.name && o.version > s.version => {
            let mut set_aside = vec![];
            if forced.is_some_and(|v| v > s.version) {
                let p = plan_with(&s, &o, &|_, _| false);
                let left = not_forcible(&s, &p, native, scan)?;
                set_aside = left.iter().filter(|c| c.what != "schema").map(|c| format!("{}: {}", c.what, c.change)).collect();
            }
            if set_aside.is_empty() { plain(o, 0) } else { Some(Deployed { floor: o.version, schema: s, set_aside }) }
        }
        (Some(s), Some(o)) => {
            let floor = if s.name == o.name { o.version } else { 0 };
            plain(s, floor)
        }
        (s, o) => s.or(o).and_then(|s| plain(s, 0)),
    })
}

/// [`plan`], told which removed node types have no stored node (`empty(aggregate, type path)`): removing
/// such a type orphans nothing, so it is not a breaking change (OliviaDB/oliviadb#591). The caller has
/// looked at the data; the plan alone, without it, refuses every removal.
pub fn plan_with(old: &Schema, new: &Schema, empty: &dyn Fn(&str, &str) -> bool) -> Plan {
    let mut cx = Ctx { changes: vec![], old, empty };
    let granted = granted_fields(cx.old);
    compare_views(&mut cx, old, new);
    let mut deployed = new.clone();
    for oa in &old.aggregates {
        if new.aggregate(&oa.name).is_none() {
            cx.add(format!("aggregate {}", oa.name), "removed (its stored data would be orphaned)", true);
        }
    }
    for na in deployed.aggregates.iter_mut() {
        if let Some(oa) = old.aggregate(&na.name) {
            retire(&oa.root, &mut na.root);
        }
        let Some(oa) = old.aggregate(&na.name) else {
            // A first deployment keeps the engine's pre-order codes (no code written).
            cx.add(format!("aggregate {}", na.name), "added", false);
            continue;
        };
        let on = index_nodes(oa);
        let nn = index_nodes(na);
        if oa.root.name != na.root.name {
            cx.add(format!("aggregate {}", na.name), format!("root type {} -> {}", oa.root.name, na.root.name), true);
        }
        if oa.placement != na.placement {
            cx.add(format!("aggregate {}", na.name), "placement changes (stored records would move)", true);
        }
        if oa.partition != na.partition {
            cx.add(format!("aggregate {}", na.name), "partitioning changes", true);
        }
        if oa.ims != na.ims {
            cx.add(format!("aggregate {}", na.name), "IMS definition changes (access method, randomizer or data sets)", true);
        }
        for (k, what) in [(&oa.history, "history"), (&oa.residency, "residency"), (&oa.subject, "subject")] {
            let nv = match what {
                "history" => &na.history,
                "residency" => &na.residency,
                _ => &na.subject,
            };
            if k != nv {
                let text = format!("{what} {} -> {}", k.as_deref().unwrap_or("-"), nv.as_deref().unwrap_or("-"));
                // A shorter history drops what is older than the new window (as_of reads and
                // change-stream positions older than it answer 410 once it is collected).
                let shortened =
                    what == "history" && matches!((k.as_deref().and_then(duration_ms), nv.as_deref().and_then(duration_ms)), (Some(a), Some(b)) if b < a);
                if shortened {
                    cx.warn(
                        format!("aggregate {}", na.name),
                        format!(
                            "{text}: the history older than {} is dropped (as_of reads and change-stream positions older than that answer 410)",
                            nv.as_deref().unwrap_or("-")
                        ),
                    );
                } else {
                    cx.add(format!("aggregate {}", na.name), text, what == "subject");
                }
            }
        }
        for (name, (op, ot, oc)) in &on {
            let tp = type_path_of(&on, &oa.name, name);
            match nn.get(name) {
                None if (cx.empty)(&oa.name, &tp) => {
                    cx.add(format!("node {tp}"), "removed (no node of it is stored)", false);
                }
                None => {
                    // A removed type and a new one of the same parent, key and numbered fields
                    // is most likely a renamed type, which a plan cannot carry over: the stored
                    // nodes belong to the old type's code (issue 314).
                    let same = |a: &NodeType, b: &NodeType| {
                        a.twins == b.twins
                            && a.key.len() == b.key.len()
                            && a.key.iter().zip(&b.key).all(|(x, y)| x.ty == y.ty && x.desc == y.desc)
                            && a.fields.len() == b.fields.len()
                            && a.fields.iter().zip(&b.fields).all(|(x, y)| x.number == y.number && x.ty == y.ty && x.optional == y.optional)
                    };
                    let renamed = nn.iter().find(|(n2, (p2, t2, _))| !on.contains_key(*n2) && p2 == op && same(ot, t2)).map(|(n2, _)| n2.clone());
                    let hint = renamed.map_or(String::new(), |n2| {
                        format!(
                            "; {n2} has the same key and fields, but a type cannot be renamed: its stored nodes would be orphaned. Keep the name, or add {n2}, copy the nodes with a program (read each, insert it under the new type), and remove {name} in a later version (docs/schema-language.md, renaming a type)"
                        )
                    });
                    cx.add(format!("node {tp}"), format!("removed (its stored nodes would be orphaned){hint}"), true)
                }
                Some((np, nt, _)) => {
                    if op != np {
                        cx.add(format!("node {tp}"), format!("parent changes to {}", np.as_deref().unwrap_or("(root)")), true);
                    }
                    if let Some(c) = nt.code
                        && c != *oc
                    {
                        cx.add(format!("node {tp}"), format!("code {oc:#06x} -> {c:#06x}"), true);
                    }
                    // Regrouping moves every stored node of the type to other keys: a layout change of
                    // a deployed type, which is not a compatible schema change (spec/schema.md 4.5
                    // and 4.10; regroup by unload and reload).
                    let (og, ng) = (effective_group(&on, name), effective_group(&nn, name));
                    if og != ng {
                        cx.add(
                            format!("node {tp}"),
                            format!("storage group {og} -> {ng}: a layout change of a deployed type is not compatible; unload and reload the data with the new definition (`oliviadb extract`, `oliviadb load`)"),
                            true,
                        );
                    }
                    compare_node(&mut cx, &oa.name, &tp, ot, nt, &granted);
                }
            }
        }
        for name in nn.keys() {
            if !on.contains_key(name) {
                cx.add(format!("node {}", type_path_of(&nn, &na.name, name)), "added (a new type in a code gap: online)", false);
            }
        }
        let mut used: HashSet<u16> = on.values().map(|x| x.2).collect();
        let name = na.name.clone();
        assign_codes(&mut cx, &name, &mut na.root, &on, &mut used);
    }
    let mut build = vec![];
    for oi in &old.indexes {
        match new.index(&oi.name) {
            None => cx.add(format!("index {}", oi.name), "removed", false),
            Some(ni) if ni != oi => {
                if ni.vector.is_some() != oi.vector.is_some() || ni.text.is_some() != oi.text.is_some() {
                    cx.add(format!("index {}", oi.name), "changes between ordered, vector and text; use a new name", true);
                } else if ni.unique && !oi.unique {
                    cx.add(format!("index {}", oi.name), "becomes unique (refused over duplicates)", false);
                    build.push(ni.name.clone());
                } else {
                    cx.add(format!("index {}", oi.name), "redefined: rebuilt online", false);
                    build.push(ni.name.clone());
                }
            }
            Some(ni) if backfill_changes(old, new, ni) => {
                cx.add(format!("index {}", ni.name), "holds a field whose backfill changes: built again online", false);
                build.push(ni.name.clone());
            }
            _ => {}
        }
    }
    for ni in &new.indexes {
        if old.index(&ni.name).is_none() {
            let mode = match (ni.unique, ni.asynchronous) {
                (true, true) => "unique, async",
                (true, false) => "unique, sync",
                (false, true) => "async",
                (false, false) => "sync",
            };
            cx.add(format!("index {}", ni.name), format!("added ({mode})"), false);
            build.push(ni.name.clone());
        }
    }
    let mut profiles = vec![];
    let mut profile_changes = vec![];
    // Compare profiles ignoring parser-only `txn_inferred` (not part of canonical JSON stored in a
    // deployed store, so planning a file against the store it was deployed to reports no false diff).
    let same_profile = |a: &Profile, b: &Profile| {
        let mut a = a.clone();
        let mut b = b.clone();
        a.txn_inferred = false;
        b.txn_inferred = false;
        a == b
    };
    for op in &old.profiles {
        match new.profile(&op.name) {
            None => profiles.push(format!("{} removed (its callers are refused)", op.name)),
            Some(np) if !same_profile(op, np) => {
                let d = profile_diff(op, np);
                if d.is_empty() {
                    profiles.push(format!("{} changed", op.name));
                }
                profile_changes.extend(d);
            }
            _ => {}
        }
    }
    for np in &new.profiles {
        if old.profile(&np.name).is_none() {
            profiles.push(format!("{} added", np.name));
        }
    }
    if old.name == new.name && new.version < old.version {
        // With or without a change: a server does not go back to an older version (#291).
        cx.add("schema", format!("version {} is older than the deployed version {}", new.version, old.version), true);
    } else if new.version <= old.version && !cx.changes.is_empty() {
        cx.add("schema", format!("version {} is not above the deployed {}", new.version, old.version), true);
    }
    Plan { changes: cx.changes, build, profiles, profile_changes, deployed }
}

fn grant_text(g: &Grant) -> String {
    let mut t = format!("{} {}", g.verb.word(), g.path);
    if let Some(f) = &g.fields {
        t.push_str(&format!(" fields({})", f.join(", ")));
    }
    if !g.except.is_empty() {
        t.push_str(&format!(" except {}", g.except.join(", ")));
    }
    if let Some(b) = &g.by {
        t.push_str(&format!(" by {b}"));
    }
    if let Some(l) = g.limit {
        t.push_str(&format!(" limit {l}"));
    }
    if g.propose {
        t.push_str(" propose");
    }
    t
}

/// The grant `new` takes access `old` had away: fewer fields, more exceptions, a lower limit,
/// another ordering field or target, or writes only by proposal now.
fn narrows(old: &Grant, new: &Grant) -> bool {
    let fields = match (&old.fields, &new.fields) {
        (None, Some(_)) => true,
        (Some(o), Some(n)) => o.iter().any(|f| !n.contains(f)),
        _ => false,
    };
    let limit = match (old.limit, new.limit) {
        (None, Some(_)) => true,
        (Some(o), Some(n)) => n < o,
        _ => false,
    };
    fields || limit || new.except.iter().any(|e| !old.except.contains(e)) || old.by != new.by || old.target != new.target || (new.propose && !old.propose)
}

/// The differences of a profile that changed, as plan lines: what it loses (`warning`) and what it
/// gains. Empty when only a part this does not itemize differs.
fn profile_diff(old: &Profile, new: &Profile) -> Vec<Change> {
    let what = format!("profile {}", old.name);
    let mut out: Vec<Change> = vec![];
    let mut add = |lost: bool, text: String| out.push(Change { what: what.clone(), change: text, breaking: false, warning: lost, callers_only: false });
    for og in &old.grants {
        match new.grants.iter().find(|g| g.verb == og.verb && g.path == og.path) {
            None => add(true, format!("loses {}", grant_text(og))),
            Some(ng) if ng != og => {
                let t = format!("{} -> {}", grant_text(og), grant_text(ng));
                if narrows(og, ng) {
                    add(true, format!("loses part of {t}"));
                } else {
                    add(false, format!("gains {t}"));
                }
            }
            _ => {}
        }
    }
    for ng in &new.grants {
        if !old.grants.iter().any(|g| g.verb == ng.verb && g.path == ng.path) {
            add(false, format!("gains {}", grant_text(ng)));
        }
    }
    let rows = |r: &Rows| {
        format!(
            "rows {}{}",
            r.on,
            match (&r.cond, &r.via) {
                (Some(c), _) => format!(" where {} {:?} {}", c.field, c.op, c.values.join(", ")),
                (None, Some(v)) => format!(" via {v}"),
                (None, None) => " all".into(),
            }
        )
    };
    for orow in &old.rows {
        match new.rows.iter().find(|r| r.on == orow.on) {
            None => add(false, format!("gains: {} removed", rows(orow))),
            Some(nr) if nr != orow => {
                let opens = nr.cond.is_none() && nr.via.is_none();
                add(!opens, format!("{} -> {}", rows(orow), rows(nr)));
            }
            _ => {}
        }
    }
    for nr in &new.rows {
        if !old.rows.iter().any(|r| r.on == nr.on) {
            add(true, format!("loses visibility: {} added", rows(nr)));
        }
    }
    for m in &old.masks {
        if !new.masks.contains(m) {
            add(false, format!("gains: mask on {}.{} removed", m.on, m.field));
        }
    }
    for m in &new.masks {
        if !old.masks.contains(m) {
            add(true, format!("loses the plain value of {}.{} (mask added)", m.on, m.field));
        }
    }
    for a in &old.pii_masked {
        if !new.pii_masked.contains(a) {
            add(false, format!("gains: pii masked of {a} removed"));
        }
    }
    for a in &new.pii_masked {
        if !old.pii_masked.contains(a) {
            add(true, format!("loses the plain personal data of {a} (pii masked added)"));
        }
    }
    for a in &old.approves {
        if !new.approves.contains(a) {
            add(true, format!("loses approval of proposals of {a}"));
        }
    }
    for a in &new.approves {
        if !old.approves.contains(a) {
            add(false, format!("gains approval of proposals of {a}"));
        }
    }
    if old.quota != new.quota {
        let q = |q: &Option<Quota>| q.as_ref().map(|q| format!("{} calls per {}", q.calls, q.per)).unwrap_or_else(|| "no quota".into());
        let lost = match (&old.quota, &new.quota) {
            (None, Some(_)) => true,
            (Some(o), Some(n)) => n.per == o.per && n.calls < o.calls,
            _ => false,
        };
        add(lost, format!("quota {} -> {}", q(&old.quota), q(&new.quota)));
    }
    if old.cross_aggregate && !new.cross_aggregate {
        add(true, "loses transactions over several aggregates (txn scope cross)".into());
    } else if !old.cross_aggregate && new.cross_aggregate {
        add(false, "gains transactions over several aggregates (txn scope cross)".into());
    }
    if old.observe != new.observe {
        add(false, format!("observe mode {}", if new.observe { "on" } else { "off" }));
    }
    out
}
