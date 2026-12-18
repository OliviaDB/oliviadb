// SPDX-License-Identifier: Apache-2.0
//! The checks a schema must pass whatever it was written in: names resolve, keys are
//! well formed, field numbers are unique, grants name real paths and fields.

use crate::ir::*;
use crate::path::{GrantPath, Step};
use std::collections::HashSet;

/// A problem found, under the key of the element ([`crate::parse::Spans`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub at: String,
    pub msg: String,
}

struct V<'a> {
    sc: &'a Schema,
    out: Vec<Problem>,
}

/// The node types one aggregate holds (`oliviadb_core::schema::Schema::new` refuses 255).
const MAX_NODE_TYPES: usize = 254;

impl V<'_> {
    fn bad(&mut self, at: impl Into<String>, msg: impl Into<String>) {
        self.out.push(Problem { at: at.into(), msg: msg.into() });
    }

    fn key_type_ok(t: &Type) -> bool {
        !matches!(t, Type::Ref { .. })
    }

    /// Whether erasing a data subject can reach aggregate `name`: it declares a subject, or a
    /// field of it refers with `on erase cascade` to an aggregate that is reached.
    fn reached_by_erasure(&self, name: &str) -> bool {
        fn refs(n: &NodeType, from: &str, out: &mut Vec<(String, String)>) {
            for f in n.all_fields() {
                if let Type::Ref { target, on_erase: OnErase::Cascade, .. } = &f.ty {
                    let t = if target.starts_with("../") { from } else { target.split('/').next().unwrap_or("") };
                    out.push((from.to_string(), t.to_string()));
                }
            }
            for c in &n.children {
                refs(c, from, out);
            }
        }
        let mut edges = vec![];
        for g in &self.sc.aggregates {
            refs(&g.root, &g.name, &mut edges);
        }
        let mut reached: HashSet<String> = self.sc.aggregates.iter().filter(|g| g.subject.is_some()).map(|g| g.name.clone()).collect();
        loop {
            let before = reached.len();
            for (from, to) in &edges {
                if reached.contains(to) {
                    reached.insert(from.clone());
                }
            }
            if reached.len() == before {
                break;
            }
        }
        reached.contains(name)
    }

    /// A type path or a relative one (`../X`) from `from`, resolved.
    fn resolve_target(&self, from: &str, target: &str) -> bool {
        let mut base: Vec<&str> = from.split('/').collect();
        let mut t = target;
        let relative = t.starts_with("../");
        while let Some(r) = t.strip_prefix("../") {
            base.pop();
            t = r;
        }
        let full = if relative {
            if base.is_empty() {
                return false;
            }
            format!("{}/{t}", base.join("/"))
        } else {
            t.to_string()
        };
        self.sc.node(&full).is_some()
    }

    /// The checks of one node type and, below it, of its child types. The checks of one type are
    /// in `node_checks`, so that the frames of the recursion stay small (a debug build gives the
    /// checks a large frame; an aggregate nests up to 254 deep, issue 136).
    fn node(&mut self, agg: &str, path: &str, n: &NodeType, names: &mut HashSet<String>, codes: &mut HashSet<u16>) {
        let at = self.node_checks(agg, path, n, names, codes);
        let mut cn = HashSet::new();
        for c in &n.children {
            if !cn.insert(c.name.as_str()) {
                self.bad(&at, format!("{}: two child types named {}", n.name, c.name));
            }
            self.node(agg, &format!("{path}/{}", c.name), c, names, codes);
        }
    }

    #[inline(never)]
    fn node_checks(&mut self, agg: &str, path: &str, n: &NodeType, names: &mut HashSet<String>, codes: &mut HashSet<u16>) -> String {
        let at = format!("node/{path}");
        if !names.insert(n.name.clone()) {
            self.bad(&at, format!("{agg}: two node types named {}", n.name));
        }
        if let Some(c) = n.code
            && !codes.insert(c)
        {
            self.bad(&at, format!("{agg}: code {c} used twice"));
        }
        match (n.key.is_empty(), n.twins) {
            (true, Twins::Unique | Twins::Duplicate) => self.bad(&at, format!("{}: {} without a key", n.name, n.twins.word())),
            (false, Twins::Ordered) => self.bad(&at, format!("{}: a keyed type is unique or duplicate, not ordered", n.name)),
            _ => {}
        }
        if n.key.is_empty() && n.key_format != 1 {
            self.bad(&at, format!("{}: an unkeyed type has key format 1", n.name));
        }
        if n.key_format == 1 && !n.key.is_empty() && (n.key.len() != 1 || !matches!(n.key[0].ty, Type::Bytes(_)) || n.key[0].desc) {
            self.bad(&at, format!("{}: a format-1 key is one ascending part of type bytes(n)", n.name));
        }
        let mut kn = HashSet::new();
        for k in &n.key {
            if !kn.insert(k.name.as_str()) {
                self.bad(&at, format!("{}: key part {} twice", n.name, k.name));
            }
            if !Self::key_type_ok(&k.ty) {
                self.bad(&at, format!("{}: key part {} cannot be a ref", n.name, k.name));
            }
            if k.auto && (!matches!(k.ty, Type::Int { bits: 64, .. }) || n.key.last().map(|l| &l.name) != Some(&k.name) || n.key_format != 2) {
                self.bad(&at, format!("{}: key part {}: `auto per_parent` is for the last part of a typed key and an int64 or uint64 part", n.name, k.name));
            }
            if matches!(k.ty, Type::String { len: 0, .. } | Type::Bytes(0)) {
                self.bad(&at, format!("{}.{}: a fixed width of 0 holds nothing", n.name, k.name));
            }
        }
        let mut nums = HashSet::new();
        let mut fnames = HashSet::new();
        for k in &n.key {
            if n.all_fields().any(|f| f.name == k.name && f.optional) {
                self.bad(&at, format!("{}: key part {} cannot be an optional field", n.name, k.name));
            }
        }
        for f in n.all_fields() {
            let fat = format!("field/{path}/{}", f.name);
            if f.auto_time && (!matches!(f.ty, Type::Timestamp) || f.optional || f.backfill.is_some()) {
                self.bad(&fat, format!("{}.{}: `auto commit_time` is for a required timestamp field", n.name, f.name));
            }
            if f.number == 0 {
                self.bad(&fat, format!("{}.{}: field numbers start at 1", n.name, f.name));
            }
            if !nums.insert(f.number) {
                self.bad(&fat, format!("{}: field number {} used twice", n.name, f.number));
            }
            if !fnames.insert(f.name.as_str()) {
                self.bad(&fat, format!("{}: two fields named {}", n.name, f.name));
            }
            if let Type::Ref { target, on_erase, .. } = &f.ty {
                if !self.resolve_target(path, target) {
                    self.bad(&fat, format!("{}.{}: ref {target} names no node type", n.name, f.name));
                } else if *on_erase == OnErase::Cascade {
                    // The aggregate the reference ends in: the one of the node for a relative
                    // path, else the first step of the path.
                    let target_agg = if target.starts_with("../") { path.split('/').next().unwrap_or("") } else { target.split('/').next().unwrap_or("") };
                    if !self.reached_by_erasure(target_agg) {
                        self.bad(&fat, format!("{}.{}: on erase cascade needs a target aggregate that declares a subject, or is itself erased by an `on erase cascade` reference ({target_agg} is neither)", n.name, f.name));
                    }
                }
            }
            if f.optional && f.backfill.is_some() {
                self.bad(
                    &fat,
                    format!("{}.{}: backfill is for a field that was optional and is required now; an optional field has no backfill", n.name, f.name),
                );
            }
            if f.backfill.is_some() && matches!(f.ty, Type::Text | Type::Ref { .. }) {
                self.bad(
                    &fat,
                    format!(
                        "{}.{}: backfill: text and ref values are stored after the fixed area and take no backfill (set a value with oliviadb migrate first)",
                        n.name, f.name
                    ),
                );
            } else if let Some(b) = &f.backfill
                && let Err(e) = crate::codec::backfill_value(&f.ty, b)
            {
                self.bad(&fat, format!("{}.{}: backfill {b:?}: {e}", n.name, f.name));
            }
            if matches!(f.ty, Type::String { len: 0, .. } | Type::Bytes(0)) {
                self.bad(&fat, format!("{}.{}: a fixed width of 0 holds nothing", n.name, f.name));
            }
            if let Type::Enum(v) = &f.ty {
                let mut seen = HashSet::new();
                let mut stored: Vec<(&str, &str)> = vec![];
                for m in v {
                    if !seen.insert(m.name.as_str()) {
                        self.bad(&fat, format!("{}.{}: enum member {} twice", n.name, f.name, m.name));
                    }
                    // Two members with one stored value cannot be told apart when read back
                    // (spec/schema.md 4.1: the value is what is stored; issue 124).
                    if let Some((first, _)) = stored.iter().find(|(_, val)| *val == m.value.as_str()) {
                        self.bad(&fat, format!("{}.{}: enum stored value {:?} twice ({first}, {})", n.name, f.name, m.value, m.name));
                    }
                    stored.push((m.name.as_str(), m.value.as_str()));
                }
            }
        }
        for f in n.variants.iter().flat_map(|v| v.cases.iter().flat_map(|c| c.fields.iter())) {
            if f.optional || f.backfill.is_some() {
                self.bad(
                    format!("field/{path}/{}", f.name),
                    format!("{}.{}: a field of a variant case is required (optional and backfill are for the type's own fields)", n.name, f.name),
                );
            }
        }
        for v in &n.variants {
            if n.fields.iter().any(|f| f.number == v.discriminator && (f.optional || f.backfill.is_some())) {
                self.bad(&at, format!("{}: the discriminator field {} is required", n.name, v.discriminator));
            }
            if !n.fields.iter().any(|f| f.number == v.discriminator) {
                self.bad(&at, format!("{}: variant on field number {}, which is not a field of the type", n.name, v.discriminator));
            }
            let mut seen = HashSet::new();
            for c in &v.cases {
                if c.values.is_empty() {
                    self.bad(&at, format!("{}: a variant case without values", n.name));
                }
                for x in &c.values {
                    if !seen.insert(x.as_str()) {
                        // At the case that repeats the value, not at the type.
                        self.bad(format!("case/{path}/{x}"), format!("{}: discriminator value {x:?} in two cases", n.name));
                    }
                }
            }
        }
        for r in &n.refs {
            if !self.resolve_target(path, &r.target) {
                self.bad(&at, format!("{}: ref {} -> {} names no node type", n.name, r.name, r.target));
            }
        }
        // A `ref` statement (a relationship without a field) in an aggregate with typed keys
        // is a native aggregate, and the server answers every request of it with 501
        // (`codec::unservable`): refused here, not found out at run time (issue 258).
        if !n.refs.is_empty()
            && let Some(a) = self.sc.aggregates.iter().find(|a| a.name == agg)
            && a.ims.is_none()
            && a.root.key_format == 2
        {
            self.bad(&at, format!("{}: ref statements (relationships without a field) are not served natively; declare a ref field", n.name));
        }
        if let Some(t) = &n.tier
            && duration_ms(&t.after).is_none()
        {
            self.bad(&at, format!("{}: tier after {:?} is not a duration", n.name, t.after));
        }
        if let Some(inc) = &n.listing_index {
            let mut seen = HashSet::new();
            for f in inc {
                if !n.all_fields().any(|x| &x.name == f) {
                    self.bad(&at, format!("{}: listing index include ({f}): no such field", n.name));
                } else if !seen.insert(f.as_str()) {
                    self.bad(&at, format!("{}: listing index include ({f}) twice", n.name));
                } else if n.field(f).is_some_and(|x| x.optional) {
                    self.bad(&at, format!("{}: listing index include ({f}): optional fields are not carried by a listing index (spec/schema.md 9)", n.name));
                }
            }
        }
        at
    }

    fn aggregate(&mut self, a: &Aggregate) {
        let at = format!("aggregate/{}", a.name);
        let mut names = HashSet::new();
        let mut codes = HashSet::new();
        self.node(&a.name, &a.name, &a.root, &mut names, &mut codes);
        // The limit the server applies when it opens the aggregate (`Schema::new`: fewer than
        // 255 types), said here, with the aggregate and the count (issue 137).
        if names.len() > MAX_NODE_TYPES {
            self.bad(&at, format!("{}: {} node types, at most {MAX_NODE_TYPES} in one aggregate (docs/limits.md)", a.name, names.len()));
        }
        let key_part = |k: &str| a.root.key.iter().any(|p| p.name == k);
        if let Some(p) = &a.placement {
            if p.on.is_empty() || p.buckets == 0 {
                self.bad(&at, format!("{}: placement hash needs key parts and at least one bucket", a.name));
            }
            for k in &p.on {
                if !key_part(k) {
                    self.bad(&at, format!("{}: placement on {k}, which is not a key part of the root", a.name));
                }
            }
        }
        if let Some(p) = &a.partition {
            for k in &p.on {
                if !key_part(k) {
                    self.bad(&at, format!("{}: partition on {k}, which is not a key part of the root", a.name));
                }
            }
        }
        if let Some(h) = &a.history
            && duration_ms(h).is_none()
        {
            self.bad(&at, format!("{}: history {h:?} is not a duration", a.name));
        }
        if let Some(s) = &a.subject
            && !a.root.has_name(s)
        {
            self.bad(&at, format!("{}: subject {s} is not a key part or field of the root", a.name));
        }
        // The subject's key is named by the root key (spec/schema.md 3, `subject`; the server
        // keeps one key per root key): a root key of several parts has no one subject.
        if a.subject.is_some() && a.root.key.len() > 1 {
            self.bad(&at, format!("{}: subject needs a root key of one part, this one has {}", a.name, a.root.key.len()));
        }
        if let Some(h) = &a.history
            && duration_ms(h) == Some(0)
        {
            self.bad(&at, format!("{}: history {h:?} keeps nothing: use a duration above zero", a.name));
        }
    }

    fn index(&mut self, i: &Index) {
        let at = format!("index/{}", i.name);
        let Some(n) = self.sc.node(&i.on) else {
            self.bad(&at, format!("index {}: on {} names no node type", i.name, i.on));
            return;
        };
        if i.parts.is_empty() {
            self.bad(&at, format!("index {}: no indexed field", i.name));
        }
        if let Some(v) = &i.vector {
            if i.name.is_empty() || i.name.contains('\0') || i.name.len() > 128 {
                self.bad(&at, "vector index names must be 1–128 bytes without NUL");
            }
            if i.unique || !i.asynchronous || i.ims.is_some() || i.parts.iter().any(|p| p.desc) {
                self.bad(&at, "vector indexes are asynchronous and do not support unique, desc or ims");
            }
            if i.cond.is_some() {
                self.bad(&at, "a vector index has no where condition");
            }
            if v.embedder.as_ref().is_some_and(|e| e.is_empty()) {
                self.bad(&at, "vector index embedder id cannot be empty");
            }
            if i.parts.len() > 8 {
                self.bad(&at, "a vector index supports at most 8 fields");
            }
            let mut fields = HashSet::new();
            for p in &i.parts {
                if !fields.insert(&p.field) {
                    self.bad(&at, format!("{}: indexed twice", p.field));
                }
                match n.field(&p.field) {
                    // A vector index embeds the text: an absent one has none (spec/schema.md 3).
                    Some(f) if f.optional => self.bad(&at, format!("{}: optional; a vector index part must be required (spec/schema.md 3)", f.name)),
                    Some(f) if matches!(f.ty, Type::String { .. } | Type::Text) => {
                        if f.pii.is_some() && !v.pii.contains(&f.name) {
                            self.bad(&at, format!("{}: personal data; add pii to this index part to allow embedding", f.name));
                        }
                    }
                    _ => self.bad(&at, format!("{}: a vector index needs a text or string field of {}", p.field, i.on)),
                }
            }
            let mut marked = HashSet::new();
            for p in &v.pii {
                if !fields.contains(p) || !marked.insert(p) {
                    self.bad(&at, format!("{p}: invalid vector index pii opt-in"));
                }
            }
            return;
        }
        if let Some(t) = &i.text {
            if i.name.is_empty() || i.name.contains('\0') || i.name.len() > 128 {
                self.bad(&at, "text index names must be 1–128 bytes without NUL");
            }
            if i.unique || !i.asynchronous || i.ims.is_some() || i.parts.iter().any(|p| p.desc || p.func.is_some()) || i.cond.is_some() {
                self.bad(&at, "text indexes are asynchronous and do not support unique, desc, functions, where or ims");
            }
            if !matches!(t.language.as_str(), "en" | "none") {
                self.bad(&at, format!("text index language {:?}: en or none", t.language));
            }
            if i.parts.len() > 8 {
                self.bad(&at, "a text index supports at most 8 fields");
            }
            let mut fields = HashSet::new();
            for p in &i.parts {
                if !fields.insert(&p.field) {
                    self.bad(&at, format!("{}: indexed twice", p.field));
                }
                match n.field(&p.field) {
                    Some(f) if matches!(f.ty, Type::String { .. } | Type::Text) => {
                        if f.pii.is_some() && !t.pii.contains(&f.name) {
                            self.bad(&at, format!("{}: personal data; add pii to this index part to allow indexing", f.name));
                        }
                    }
                    _ => self.bad(&at, format!("{}: a text index needs a text or string field of {}", p.field, i.on)),
                }
            }
            for p in &t.pii {
                if !fields.contains(p) {
                    self.bad(&at, format!("{p}: invalid text index pii opt-in"));
                }
            }
            return;
        }
        if let Some(c) = &i.cond {
            self.index_cond(&at, i, n, c);
        }
        // An indexed field is a field of the indexed type or of a type under it (the
        // source of an imported secondary index).
        let mut sub = vec![];
        n.walk("", &mut sub);
        for p in &i.parts {
            if !sub.iter().any(|(_, t)| t.has_name(&p.field)) {
                self.bad(&at, format!("index {}: {} is not a field of {} or of a type under it", i.name, p.field, i.on));
            }
            // An optional part is allowed: a node without a value for it has no entry in the
            // index (spec/schema.md 3), so a unique index lets any number of them be absent.
            if let Some(f) = &p.func {
                // An expression part takes a field or key part of the indexed type itself
                // (spec/schema.md 3), of a type the function accepts.
                let ty = n.key.iter().find(|k| k.name == p.field).map(|k| &k.ty).or_else(|| n.field(&p.field).map(|x| &x.ty));
                match ty {
                    None => self.bad(&at, format!("index {}: {}: not a field or key part of {}", i.name, crate::expr::part_text(&p.field, f), i.on)),
                    Some(ty) => {
                        if let Err(e) = f.result_type(ty) {
                            self.bad(&at, format!("index {}: {}: {e}", i.name, crate::expr::part_text(&p.field, f)));
                        }
                    }
                }
            }
        }
    }

    /// The condition of a partial index (`spec/schema.md` 3): a field or key part of the
    /// indexed type, values of a type whose text form is the value's.
    fn index_cond(&mut self, at: &str, i: &Index, n: &NodeType, c: &IndexCond) {
        let ty = match (n.key.iter().find(|k| k.name == c.field), n.field(&c.field)) {
            (Some(k), _) => Some(&k.ty),
            (None, Some(f)) => Some(&f.ty),
            _ => None,
        };
        let Some(ty) = ty else {
            self.bad(at, format!("index {}: where {}: not a field or key part of {}", i.name, c.field, i.on));
            return;
        };
        if c.op == IndexOp::Present {
            return;
        }
        let first = c.values.first();
        if first.is_none() || (c.op != IndexOp::In && c.values.len() != 1) {
            self.bad(
                at,
                format!("index {}: where {}: the operator takes {}", i.name, c.field, if c.op == IndexOp::In { "one or more values" } else { "one value" }),
            );
            return;
        }
        for v in &c.values {
            let ok = match ty {
                Type::Bool => v == "true" || v == "false",
                Type::Int { .. } => v.parse::<i128>().is_ok(),
                Type::Enum(vs) => vs.iter().any(|m| m.name == *v),
                Type::String { .. } | Type::Date | Type::Timestamp | Type::Ref { .. } => true,
                _ => {
                    self.bad(
                        at,
                        format!(
                            "index {}: where {}: a condition on a text, bytes, decimal or floating-point field is not supported; use `is present`",
                            i.name, c.field
                        ),
                    );
                    return;
                }
            };
            if !ok {
                self.bad(at, format!("index {}: where {}: {v:?} is not a value of the field's type", i.name, c.field));
            }
        }
    }

    fn field_ref(&self, r: &str) -> Result<(), String> {
        let (p, f) = r.rsplit_once('.').ok_or_else(|| format!("{r}: write Type/Path.field"))?;
        let n = self.sc.node(p).ok_or_else(|| format!("{p} names no node type"))?;
        if n.has_name(f) { Ok(()) } else { Err(format!("{} has no field {f}", n.name)) }
    }

    fn profile(&mut self, p: &Profile) {
        let pat = format!("profile/{}", p.name);
        if p.id.is_empty() {
            self.bad(&pat, format!("profile {}: the {} it is for is empty", p.name, p.kind.word()));
        }
        // Transactions across records (spec/schema.md 6.2): services may write several
        // records in one transaction; agents only what a person confirms (`propose`); a
        // DL/I program's sync point spans every record it changed, unbounded.
        if p.cross_aggregate
            && p.kind == PrincipalKind::Agent
            && let Some(g) = p.grants.iter().find(|g| g.verb.writes() && !g.propose)
        {
            self.bad(
                &pat,
                format!(
                    "profile {}: an agent writes several records in one transaction only through propose: make `{} {}` a `propose {} {}`, or use txn scope aggregate",
                    p.name,
                    g.verb.word(),
                    g.path,
                    g.verb.word(),
                    g.path
                ),
            );
        }
        // An agent writes only through `propose`: with `txn scope cross` and no `propose` grant
        // (and no direct write, which the check above names) the scope can never be used.
        if p.cross_aggregate && p.kind == PrincipalKind::Agent && !p.grants.iter().any(|g| g.propose) && !p.grants.iter().any(|g| g.verb.writes()) {
            self.bad(
                &pat,
                format!("profile {}: txn scope cross is never used: an agent writes only through propose and this profile has no propose grant", p.name),
            );
        }
        // `propose` is the way an agent writes (spec/schema.md 6.3): a proposal of a service
        // profile could never be approved ("approve proposals of" names agent profiles only).
        if p.kind != PrincipalKind::Agent
            && let Some(g) = p.grants.iter().find(|g| g.propose)
        {
            self.bad(
                &pat,
                format!(
                    "profile {}: `propose {} {}` is for agent profiles; a {} writes with `{} {}`",
                    p.name,
                    g.verb.word(),
                    g.path,
                    p.kind.word(),
                    g.verb.word(),
                    g.path
                ),
            );
        }
        for g in &p.grants {
            if let Some(f) = &g.fields
                && let Some(x) = g.except.iter().find_map(|e| e.rsplit_once('.').map(|(_, field)| field).filter(|field| f.iter().any(|y| y == field)))
            {
                self.bad(&pat, format!("profile {}: {} {}: fields({}) and except name {x}, which contradict", p.name, g.verb.word(), g.path, f.join(", ")));
            }
        }
        if let Some(d) = &p.idempotency
            && crate::ir::duration_ms(d).is_none_or(|m| m == 0)
        {
            self.bad(&pat, format!("profile {}: idempotency keep {d}: a duration above zero", p.name));
        }
        if p.kind == PrincipalKind::Program && (p.txn_max_records.is_some() || !p.txn_on.is_empty()) {
            self.bad(&pat, format!("profile {}: a program's transaction is its DL/I sync point; txn scope cross takes no max or on here", p.name));
        }
        if !p.cross_aggregate && (p.txn_max_records.is_some() || !p.txn_on.is_empty()) {
            self.bad(&pat, format!("profile {}: max and on bound txn scope cross", p.name));
        }
        if p.txn_max_records.is_some_and(|m| m < 2) {
            self.bad(&pat, format!("profile {}: txn scope cross max {} records: at least 2", p.name, p.txn_max_records.unwrap()));
        }
        for (i, a) in p.txn_on.iter().enumerate() {
            if self.sc.aggregate(a).is_none() {
                self.bad(&pat, format!("profile {}: txn scope cross on ({a}): no aggregate of that name", p.name));
            } else if p.txn_on[..i].contains(a) {
                self.bad(&pat, format!("profile {}: txn scope cross on ({a}): named twice", p.name));
            }
        }
        if let Some(q) = &p.quota
            && (q.calls == 0 || !["s", "min", "h"].contains(&q.per.as_str()))
        {
            self.bad(&pat, format!("profile {}: quota needs calls > 0 per s, min or h", p.name));
        }
        // `approve proposals of X` (spec/schema.md 6.3): a service or program, not an agent
        // (an agent's proposal is applied by someone else), of agents' profiles that propose.
        if !p.approves.is_empty() && p.kind == PrincipalKind::Agent {
            self.bad(&pat, format!("profile {}: an agent does not approve proposals; `approve proposals of` is for a service profile", p.name));
        }
        for (i, a) in p.approves.iter().enumerate() {
            match self.sc.profiles.iter().find(|x| x.name == *a) {
                None => self.bad(&pat, format!("profile {}: approve proposals of {a}: no profile of that name", p.name)),
                Some(x) if x.kind != PrincipalKind::Agent => {
                    self.bad(&pat, format!("profile {}: approve proposals of {a}: {a} is not an agent profile", p.name))
                }
                Some(x) if !x.grants.iter().any(|g| g.propose) => {
                    self.bad(&pat, format!("profile {}: approve proposals of {a}: {a} has no propose grant", p.name))
                }
                Some(_) if p.approves[..i].contains(a) => self.bad(&pat, format!("profile {}: approve proposals of {a}: named twice", p.name)),
                Some(_) => {}
            }
        }
        for a in &p.pii_masked {
            if a != "*" && self.sc.aggregate(a).is_none() {
                self.bad(&pat, format!("profile {}: pii masked on {a}, which is no aggregate", p.name));
            }
        }
        for (i, r) in p.rows.iter().enumerate() {
            let at = format!("rows/{}/{i}", p.name);
            let Some(n) = self.sc.node(&r.on) else {
                self.bad(&at, format!("profile {}: rows on {}, which names no node type", p.name, r.on));
                continue;
            };
            if let Some(f) = &r.via {
                match n.field(f).map(|x| &x.ty) {
                    Some(Type::Ref { target, .. }) => {
                        let t = target.split('/').next().unwrap_or("");
                        if !p.rows.iter().any(|o| o.on == *target || o.on.split('/').next() == Some(t)) {
                            self.bad(
                                &at,
                                format!("profile {}: rows on {} via {f}: the profile has no rows rule on {t}, so every node of {t} is visible and the rule would do nothing; write the rule of {t} the records follow", p.name, r.on),
                            );
                        }
                    }
                    _ => self.bad(&at, format!("profile {}: rows on {} via {f}: {f} is not a ref field of {}", p.name, r.on, n.name)),
                }
            }
            if let Some(c) = &r.cond {
                // Imported agent PSBs name the fields of the segments' layouts
                // (copybooks), which their own compilation checks.
                if !n.has_name(&c.field) && p.ims.is_none() {
                    self.bad(&at, format!("profile {}: rows on {}: {} has no field {}", p.name, r.on, n.name, c.field));
                }
                if c.values.is_empty() || (c.op == RowOp::Eq && c.values.len() != 1) {
                    self.bad(&at, format!("profile {}: rows on {}: = takes one value, in and != one or more", p.name, r.on));
                }
            }
        }
        for (i, m) in p.masks.iter().enumerate() {
            if let Err(e) = self.field_ref(&format!("{}.{}", m.on, m.field))
                && (p.ims.is_none() || self.sc.node(&m.on).is_none())
            {
                self.bad(format!("mask/{}/{i}", p.name), format!("profile {}: mask {}.{}: {e}", p.name, m.on, m.field));
            }
        }
        for (i, g) in p.grants.iter().enumerate() {
            let at = format!("grant/{}/{i}", p.name);
            if let Err(e) = self.grant(g) {
                self.bad(at, format!("profile {}: {} {}: {e}", p.name, g.verb.word(), g.path));
            }
        }
    }

    fn grant(&self, g: &Grant) -> Result<(), String> {
        match g.verb {
            Verb::Lookup => {
                let ix = self.sc.index(&g.path).ok_or_else(|| format!("no index {}", g.path))?;
                if ix.vector.is_some() || ix.text.is_some() {
                    return Err(format!("{} is a vector or text index; grant search on its aggregate instead", ix.name));
                }
                let t = g.target.as_deref().unwrap_or("");
                if ix.on.split('/').next() != Some(t) {
                    return Err(format!("index {} is on {}, not in {t}", ix.name, ix.on));
                }
                return Ok(());
            }
            Verb::Search => {
                if self.sc.aggregate(&g.path).is_none() {
                    return Err("search takes an aggregate".into());
                }
                if g.by.as_deref().is_some_and(|b| b != "text") {
                    return Err("search is by text".into());
                }
                return Ok(());
            }
            _ => {}
        }
        if g.propose && !g.verb.writes() {
            return Err("only writes are proposed".into());
        }
        let gp = GrantPath::parse(&g.path)?;
        let (_, n) = gp.resolve(self.sc)?;
        let ends_key = gp.ends_with_key();
        match g.verb {
            Verb::Get | Verb::Update | Verb::Delete if !ends_key && !gp.subtree() => {
                return Err(format!("{} names one node: end the path with a key ({{name}} or *)", g.verb.word()));
            }
            Verb::List | Verb::Range | Verb::Insert if ends_key || gp.subtree() => {
                return Err(format!("{} names a type of nodes: end the path with a type", g.verb.word()));
            }
            _ => {}
        }
        if g.steps_any_rest_inside() {
            return Err("** must be last".into());
        }
        if let Some(b) = &g.by
            && !n.has_name(b)
        {
            return Err(format!("by {b}: {} has no field {b}", n.name));
        }
        if let Some(fs) = &g.fields {
            for f in fs {
                if !n.has_name(f) {
                    return Err(format!("fields: {} has no field {f}", n.name));
                }
            }
        }
        for e in &g.except {
            self.field_ref(e).map_err(|x| format!("except {e}: {x}"))?;
        }
        if gp.steps.iter().any(|s| matches!(s, Step::Rest)) && g.verb.writes() {
            return Err("a write names nodes, not a subtree (**)".into());
        }
        Ok(())
    }
}

trait GrantExt {
    fn steps_any_rest_inside(&self) -> bool;
}

impl GrantExt for Grant {
    fn steps_any_rest_inside(&self) -> bool {
        let p: Vec<&str> = self.path.split('/').collect();
        p.iter().take(p.len().saturating_sub(1)).any(|c| *c == "**")
    }
}

/// Check a schema; an empty list means it passed.
pub fn validate(sc: &Schema) -> Vec<Problem> {
    let mut v = V { sc, out: vec![] };
    if sc.name.is_empty() {
        v.bad("schema", "the schema line (schema <name> version <n>) is missing");
    }
    for a in &sc.aggregates {
        v.aggregate(a);
    }
    for i in &sc.indexes {
        v.index(i);
    }
    for (i, p) in sc.profiles.iter().enumerate() {
        v.profile(p);
        // The first profile of a principal wins at run time and the later one's grants answer 403, so
        // a second profile for the same service, agent or program can never take effect (issue 258).
        if !p.id.is_empty()
            && let Some(first) = sc.profiles[..i].iter().find(|q| q.kind == p.kind && q.id == p.id)
        {
            v.bad(
                format!("profile/{}", p.name),
                format!(
                    "profile {}: the {} {:?} already has profile {}; a principal has one profile, so merge the grants",
                    p.name,
                    p.kind.word(),
                    p.id,
                    first.name
                ),
            );
        }
    }
    v.out
}
