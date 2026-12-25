// SPDX-License-Identifier: Apache-2.0
//! Fetch plans (spec/native-protocol.md 4.14, OliviaDB/oliviadb#324): `?fetch=` on a node reads it
//! and the children the plan names, all at one version. Each node and listing is the caller's own
//! plain read of it (grants, row rules, masks and limits), so a plan can show nothing that the reads
//! it replaces would not.

use super::*;
use std::collections::BTreeSet;

/// The most nodes a plan reads below the node asked for, as a tree read.
const MAX_FETCHED: usize = 1000;
const MAX_ITEMS: usize = 32;
/// The most segments of one item. No schema nests child types deeper, and the plan is walked by
/// recursion: its depth is bounded before it is built.
const MAX_SEGMENTS: usize = 254;

/// How one listing is read.
#[derive(Clone, Default, PartialEq, Eq)]
struct Window {
    desc: bool,
    limit: Option<usize>,
}

/// What the plan asks of one child type under a node.
#[derive(Clone, Default)]
struct Want {
    /// The whole listing (up to the window): none when only keys are selected.
    all: Option<Option<Window>>,
    /// What is read below each listed child.
    below: Plan,
    /// The children selected by key (decoded), with their path text and what is read below them.
    keyed: BTreeMap<String, (String, Plan)>,
}

type Plan = BTreeMap<String, Want>;

struct Segment<'a> {
    name: &'a str,
    key: Option<&'a str>,
    window: Option<Window>,
}

fn bad(why: impl std::fmt::Display) -> Problem {
    Problem::new(422, "invalid-request", format!("fetch: {why}"))
}

/// The parts of `text` between `sep`s that are not inside `[...]` or `(...)`.
fn split(text: &str, sep: char) -> Result<Vec<&str>, Problem> {
    let (mut out, mut depth, mut from) = (vec![], 0i32, 0);
    for (i, c) in text.char_indices() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            c if c == sep && depth == 0 => {
                out.push(&text[from..i]);
                from = i + 1;
            }
            _ => {}
        }
        if depth < 0 {
            break;
        }
    }
    if depth != 0 {
        return Err(bad(format!("unmatched bracket in {text:?}")));
    }
    out.push(&text[from..]);
    Ok(out)
}

/// `Type`, `Type[key]` or `Type(desc,limit=N)`.
fn segment(text: &str) -> Result<Segment<'_>, Problem> {
    let end = text.find(['[', '(']).unwrap_or(text.len());
    let (name, mut rest) = text.split_at(end);
    let name = name.trim();
    if name.is_empty() {
        return Err(bad(format!("a type name is missing in {text:?}")));
    }
    let mut key = None;
    if let Some(r) = rest.strip_prefix('[') {
        let (k, after) = r.split_once(']').ok_or_else(|| bad(format!("unmatched bracket in {text:?}")))?;
        if k.is_empty() || k.contains('/') {
            return Err(bad(format!("{name}[{k}]: a key, percent-encoded as in a path")));
        }
        key = Some(k);
        rest = after;
    }
    let mut window = None;
    if let Some(r) = rest.strip_prefix('(') {
        let options = r.strip_suffix(')').ok_or_else(|| bad(format!("unmatched bracket in {text:?}")))?;
        if key.is_some() {
            return Err(bad(format!("{name}[...](...): a child selected by its key has no order and no limit")));
        }
        let mut w = Window::default();
        for o in options.split(',').map(str::trim) {
            match o.split_once('=') {
                None if o == "desc" => w.desc = true,
                None if o == "asc" => w.desc = false,
                Some(("limit", n)) => {
                    w.limit =
                        Some(n.parse().ok().filter(|n| (1..=MAX_LIST).contains(n)).ok_or_else(|| bad(format!("{name}: limit is a number, 1 to {MAX_LIST}")))?)
                }
                _ => return Err(bad(format!("{name}: {o:?} is not asc, desc or limit=N"))),
            }
        }
        window = Some(w);
        rest = "";
    }
    if !rest.is_empty() {
        return Err(bad(format!("{rest:?} after {name}")));
    }
    Ok(Segment { name, key, window })
}

fn add(plan: &mut Plan, segments: &[Segment]) -> Result<(), Problem> {
    let Some((s, rest)) = segments.split_first() else { return Ok(()) };
    let want = plan.entry(s.name.to_string()).or_default();
    if let Some(k) = s.key {
        let (_, below) = want.keyed.entry(keys::unpct(k)?).or_insert_with(|| (k.to_string(), Plan::new()));
        return add(below, rest);
    }
    match &want.all {
        Some(Some(w)) if s.window.as_ref().is_some_and(|n| n != w) => return Err(bad(format!("{}: two different orders or limits", s.name))),
        Some(Some(_)) => {}
        _ => want.all = Some(s.window.clone()),
    }
    add(&mut want.below, rest)
}

fn merge(into: &mut Plan, from: &Plan) -> Result<(), Problem> {
    for (name, w) in from {
        let t = into.entry(name.clone()).or_default();
        match (&t.all, &w.all) {
            (Some(Some(a)), Some(Some(b))) if a != b => return Err(bad(format!("{name}: two different orders or limits"))),
            (None, _) | (Some(None), Some(Some(_))) => t.all = w.all.clone(),
            _ => {}
        }
        merge(&mut t.below, &w.below)?;
        for (k, (text, below)) in &w.keyed {
            let (_, b) = t.keyed.entry(k.clone()).or_insert_with(|| (text.clone(), Plan::new()));
            merge(b, below)?;
        }
    }
    Ok(())
}

fn parse(text: &str) -> Result<Plan, Problem> {
    let items = split(text, ',')?;
    if items.len() > MAX_ITEMS {
        return Err(bad(format!("at most {MAX_ITEMS} items")));
    }
    let mut plan = Plan::new();
    for item in items {
        let parts = split(item, '.')?;
        if parts.len() > MAX_SEGMENTS {
            return Err(bad(format!("at most {MAX_SEGMENTS} segments in an item")));
        }
        let segments = parts.into_iter().map(segment).collect::<Result<Vec<_>, _>>()?;
        add(&mut plan, &segments)?;
    }
    Ok(plan)
}

/// Every name of the plan is a child type of the type it stands under.
fn check(agg: &Agg, ty: usize, plan: &Plan) -> Result<(), Problem> {
    for (name, w) in plan {
        let child = agg.types[ty].children.iter().copied().find(|c| agg.types[*c].name == *name);
        let child = child.ok_or_else(|| bad(format!("{} has no child type {name}", agg.types[ty].name)))?;
        check(agg, child, &w.below)?;
        for (_, below) in w.keyed.values() {
            check(agg, child, below)?;
        }
    }
    Ok(())
}

/// The last segment of a node's path, decoded.
fn last_key(node: &Value) -> Result<String, Problem> {
    let p = node["path"].as_str().unwrap_or_default();
    keys::unpct(p.rsplit('/').next().unwrap_or_default())
}

struct Fetch<'a, 'b> {
    native: &'a Native,
    app: &'a App,
    caller: &'a Caller,
    /// `as_of`, as each read is given it.
    base: BTreeMap<String, String>,
    src: &'b mut dyn Src,
    ts: u64,
    left: usize,
    next: serde_json::Map<String, Value>,
    selected: Vec<String>,
}

impl Fetch<'_, '_> {
    fn read(&mut self, path: &str, q: &BTreeMap<String, String>) -> Result<Value, Problem> {
        let mut v = self.native.get_with(self.app, self.caller, path, q, None, None, None, Some((&mut *self.src, self.ts)))?.into_value();
        if let Some(o) = v.as_object_mut() {
            o.remove("version");
        }
        Ok(v)
    }

    fn below(&mut self, node: &mut Value, plan: &Plan) -> Result<(), Problem> {
        if plan.is_empty() {
            return Ok(());
        }
        let path = node["path"].as_str().ok_or_else(|| internal("fetch: a node without a path"))?.to_string();
        let mut children = serde_json::Map::new();
        for (name, want) in plan {
            let listing = format!("{path}/{name}");
            let mut nodes: Vec<Value> = vec![];
            if let Some(window) = &want.all {
                if self.left == 0 {
                    self.next.insert(listing.clone(), json!(""));
                } else {
                    let w = window.clone().unwrap_or_default();
                    let mut q = self.base.clone();
                    if w.desc {
                        q.insert("order".into(), "desc".into());
                    }
                    // The limit asked, else a plain listing's own; never more than the plan has left.
                    if let Some(n) = w.limit.or((self.left < DEFAULT_LIST).then_some(self.left)) {
                        q.insert("limit".into(), n.min(self.left).to_string());
                    }
                    let mut page = self.read(&listing, &q)?;
                    if let Value::Array(a) = page["nodes"].take() {
                        nodes = a;
                    }
                    if page["next"].is_string() {
                        self.next.insert(listing.clone(), page["next"].take());
                    }
                    self.left = self.left.saturating_sub(nodes.len());
                }
            } else {
                self.selected.push(listing.clone());
            }
            let mut found = BTreeSet::new();
            for node in nodes.iter_mut() {
                let key = last_key(node)?;
                let mut below = want.below.clone();
                if let Some((_, more)) = want.keyed.get(&key) {
                    merge(&mut below, more)?;
                    found.insert(key);
                }
                self.below(node, &below)?;
            }
            // The selected children that are not among those listed follow them.
            for (key, (text, below)) in &want.keyed {
                if found.contains(key) || self.left == 0 {
                    continue;
                }
                let mut node = match self.read(&format!("{listing}/{text}"), &self.base.clone()) {
                    Ok(n) => n,
                    Err(p) if p.status == 404 => continue,
                    Err(p) => return Err(p),
                };
                self.left -= 1;
                let mut all = want.below.clone();
                merge(&mut all, below)?;
                self.below(&mut node, &all)?;
                nodes.push(node);
            }
            children.insert(name.clone(), Value::Array(nodes));
        }
        node["children"] = Value::Object(children);
        Ok(())
    }
}

impl Native {
    pub(super) fn get_fetched(&self, app: &App, caller: &Caller, p: &str, q: &BTreeMap<String, String>, text: &str) -> Result<Reply, Problem> {
        if let Some(k) = q.keys().find(|k| !matches!(k.as_str(), "fetch" | "as_of" | "traceparent")) {
            return Err(bad(format!("it does not combine with {k}")));
        }
        let plan = parse(text)?;
        if gap::has_gap(p) {
            return Err(bad("the node is named by its full path"));
        }
        let (agg, steps, list) = self.parse(p, false)?;
        let (Some(last), None) = (steps.last(), list) else { return Err(bad("answers for one node (a path ending with a key), not a listing")) };
        check(agg, last.ty, &plan)?;
        let as_of = q.get("as_of").map(|x| parse_as_of(x)).transpose()?;
        let mut base = BTreeMap::new();
        if let Some(a) = as_of {
            base.insert("as_of".to_string(), a.to_string());
        }
        self.read_at(as_of, |mut src, ts| {
            let mut f =
                Fetch { native: self, app, caller, base: base.clone(), src: &mut src, ts, left: MAX_FETCHED, next: Default::default(), selected: vec![] };
            let mut node = f.read(p, &base)?;
            f.below(&mut node, &plan)?;
            node["version"] = big(ts);
            if !f.next.is_empty() {
                node["next"] = Value::Object(f.next);
            }
            if !f.selected.is_empty() {
                node["selected"] = json!(f.selected);
            }
            Ok(Reply::Json(node))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// spec/native-protocol.md 4.14: at most 254 segments. On a stack smaller than a worker's,
    /// so that a plan that is built without the bound ends this test.
    #[test]
    fn a_plan_is_as_deep_as_a_schema_and_no_deeper() {
        std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(|| {
                for keyed in ["A", "A[k]"] {
                    let item = |n: usize| vec![keyed; n].join(".");
                    let mut plan = parse(&item(MAX_SEGMENTS)).unwrap();
                    let other = parse(&item(MAX_SEGMENTS)).unwrap();
                    merge(&mut plan, &other).unwrap();
                    drop(plan.clone());
                    for n in [MAX_SEGMENTS + 1, 100_000] {
                        let p = parse(&item(n)).err().expect("too deep");
                        assert_eq!(p.status, 422, "{}", p.detail);
                    }
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
