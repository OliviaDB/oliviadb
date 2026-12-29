// SPDX-License-Identifier: Apache-2.0
//! Nodes written as JSON straight from their stored bytes.
//!
//! [`Native::render_into`] decodes a node's data into a `Vec` of named [`Json`] values, then
//! sorts them into a map and writes them, asking the profile for every field of every node
//! whether it is shown and masked. In a dossier read that was the largest cost per node
//! (docs/benchmarks.md, "The cost per node, stage by stage": the decode 0.64 µs, the writing
//! 0.82 µs of 2.3 µs). Here the decisions that depend only on the node's type, its writer's
//! layout and the grant are taken once per request ([`Plan`]): the fields shown, in the
//! order they are written (sorted by name), each with its place in the data, its mask, its
//! name already as JSON text; the defaults of fields added since the writer's layout,
//! already written; the layout id and the type name as JSON text. A node is then written
//! field by field from its bytes ([`Codec::write_json`]), with no allocation per field.
//!
//! The text is the one [`Native::render_into`] writes, byte for byte (the tests compare the
//! two on the same stored nodes). Nodes whose type has row rules (the rows need the decoded
//! fields) and layouts with variant cases or conditional text fields take the general path.

use super::*;
use oliviadb_schema::codec::FieldAt;

/// How one shown field is written.
enum Out {
    /// From the data, as stored.
    At(FieldAt),
    /// From the data, masked.
    Masked(FieldAt, oliviadb_memory::policy::MaskHow),
    /// A field the writer's layout did not have: its default, written (and masked) once.
    Const(Vec<u8>),
}

struct Item {
    /// `"name":` (with the comma before it for every item but the first).
    head: Vec<u8>,
    out: Out,
}

/// What a read decided once for nodes of one type written with one layout under one grant.
pub(crate) struct Plan {
    layout: u32,
    ty: usize,
    fields: Option<Vec<String>>,
    except: Vec<String>,
    codec: Arc<Codec>,
    /// `None`: the general path ([`Native::render_into`]).
    items: Option<Vec<Item>>,
    /// `,"layout":"…"` and `,"type":"…"`.
    layout_json: Vec<u8>,
    type_json: Vec<u8>,
}

/// The plans of one request.
#[derive(Default)]
/// The plans of a read, and the listings a tree read cut (`each`): listing path and the `next`
/// that continues it.
pub(crate) struct Plans(Vec<Plan>, pub(crate) Vec<(String, String)>);

impl Native {
    /// The mask a profile puts on a field of a type (its own masks, then PII redaction).
    pub(crate) fn mask_of(v: &View, agg: &Agg, ty: &TypeInfo, field: &str) -> Option<oliviadb_memory::policy::MaskHow> {
        let p = &v.guard.profile;
        let how = p.masks.iter().find(|m| m.on == ty.tpath && m.field == field).map(|m| match m.how {
            MaskHow::Redact => oliviadb_memory::policy::MaskHow::Redact,
            MaskHow::Token => oliviadb_memory::policy::MaskHow::Token,
            MaskHow::Partial(n) => oliviadb_memory::policy::MaskHow::Partial(n as usize),
            MaskHow::PartialFixed(n) => oliviadb_memory::policy::MaskHow::PartialFixed(n as usize),
        });
        how.or_else(|| {
            let pii = p.pii_masked.iter().any(|a| a == "*" || *a == agg.name);
            (pii && ty.node.field(field).is_some_and(|f| f.pii.is_some())).then_some(oliviadb_memory::policy::MaskHow::Redact)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn plan<'p>(&self, plans: &'p mut Plans, v: &View, src: &mut dyn Src, agg: &Agg, ty: usize, layout: u32, d: &Decision) -> Result<&'p Plan, Problem> {
        if let Some(i) = plans.0.iter().position(|p| p.layout == layout && p.ty == ty && p.fields == d.fields && p.except == d.except) {
            return Ok(&plans.0[i]);
        }
        let t = &agg.types[ty];
        let codec = self.read_codec(src, layout, &t.codec)?;
        let mut layout_json = b",\"layout\":".to_vec();
        write_str(&mut layout_json, codec.shown_id());
        let mut type_json = b",\"type\":".to_vec();
        write_str(&mut type_json, &t.name);
        let items = match codec.fields_at() {
            Some(at) if !Self::has_rows(v, t) && t.expiry.is_none() && !(t.codec.id != codec.id && t.codec.backfills_over(&codec)) => {
                let shown = |k: &str| !(d.fields.as_ref().is_some_and(|f| !f.iter().any(|x| x == k)) || d.except.iter().any(|x| x == k));
                // In the order the general path's map has them: by name, a later field of
                // the same name (a default) replacing an earlier one.
                let mut m: BTreeMap<String, Out> = BTreeMap::new();
                for (k, at) in at {
                    if shown(&k) {
                        let o = match Self::mask_of(v, agg, t, &k) {
                            Some(h) => Out::Masked(at, h),
                            None => Out::At(at),
                        };
                        m.insert(k, o);
                    }
                }
                let cur = &t.codec;
                if cur.id != codec.id {
                    for (k, x) in cur.defaults_since(&codec) {
                        if shown(&k) {
                            let mut b = vec![];
                            match Self::mask_of(v, agg, t, &k) {
                                Some(h) => write_str(&mut b, &oliviadb_memory::policy::mask_value(&h, &text_of(&x), &v.tkey)),
                                None => write_sv(&mut b, &x),
                            }
                            m.insert(k, Out::Const(b));
                        }
                    }
                }
                Some(
                    m.into_iter()
                        .enumerate()
                        .map(|(i, (k, out))| {
                            let mut head = if i > 0 { vec![b','] } else { vec![] };
                            write_str(&mut head, &k);
                            head.push(b':');
                            Item { head, out }
                        })
                        .collect(),
                )
            }
            _ => None,
        };
        plans.0.push(Plan { layout, ty, fields: d.fields.clone(), except: d.except.clone(), codec, items, layout_json, type_json });
        Ok(plans.0.last().unwrap())
    }

    /// [`Native::render_into`] by the request's plans; `path`: the node's path text when the
    /// caller has it. False: the node is hidden, nothing written.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_planned(
        &self,
        plans: &mut Plans,
        out: &mut Vec<u8>,
        v: &View,
        src: &mut dyn Src,
        agg: &Agg,
        steps: &[Step],
        path: Option<&str>,
        key: &[u8],
        stored: &[u8],
        d: &Decision,
        version: Option<u64>,
    ) -> Result<bool, Problem> {
        let (m, n) = Meta::decode(stored).ok_or_else(|| internal("a native node without a version header"))?;
        if m.layout == 0 {
            return Err(internal("a native node without a writer layout"));
        }
        let last = steps.last().unwrap();
        let plan = self.plan(plans, v, src, agg, last.ty, m.layout, d)?;
        let Some(items) = &plan.items else { return self.render_into(out, v, src, agg, steps, key, stored, d, version) };
        let plain;
        let data = if agg.subject {
            let id = Self::subject_kek(agg, v.tenant(), &steps[0]);
            let Some(k) = self.record_key(&id)? else { return Ok(false) };
            plain = oliviadb_memory::crypto::open_raw(&k, &stored[n..], key).map_err(|e| internal(format!("sealed node: {e}")))?;
            &plain[..]
        } else {
            &stored[n..]
        };
        let c = &plan.codec;
        let mut tails: Vec<&[u8]> = Vec::new();
        c.tail_of(data, &mut tails).map_err(internal)?;
        out.extend_from_slice(b"{\"fields\":{");
        for it in items {
            out.extend_from_slice(&it.head);
            match &it.out {
                Out::At(at) => {
                    if !c.write_json(at, data, &tails, out).map_err(internal)? {
                        write_sv(out, &c.decode_at(at, data, &tails).map_err(internal)?);
                    }
                }
                Out::Masked(at, h) => {
                    let x = c.decode_at(at, data, &tails).map_err(internal)?;
                    write_str(out, &oliviadb_memory::policy::mask_value(h, &text_of(&x), &v.tkey));
                }
                Out::Const(b) => out.extend_from_slice(b),
            }
        }
        out.extend_from_slice(b"},\"key\":");
        agg.write_key_obj(out, last);
        out.extend_from_slice(&plan.layout_json);
        out.extend_from_slice(b",\"path\":");
        match path {
            Some(p) => write_str(out, p),
            None => write_str(out, &agg.path_text(steps)),
        }
        out.extend_from_slice(&plan.type_json);
        if let Some(ts) = version {
            out.extend_from_slice(b",\"version\":");
            write_big(out, ts);
        }
        out.push(b'}');
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    //! The planned writer against the general one (`render_into`, the writer whose text
    //! the earlier tests fixed): the same stored nodes, every profile and grant below, the
    //! same bytes. Values cover every logical type of the layout table (`oliviadb_schema::
    //! codec`), strings with every character serde_json escapes, integers on both sides of
    //! 2^53, negative and small decimals; masks, PII redaction, field grants, row rules,
    //! variant cases, and defaults of fields a later schema version adds.

    use super::*;
    use crate::auth::{AuthConfig, Caller};
    use crate::{AccessProfiles, App, MemoryOnly};
    use oliviadb_mcp::{Core, Identity, Profile};
    use oliviadb_memory::{Config, Memory};

    const V1: &str = r#"schema t version 1
aggregate Doc {
  key id: string(8)
  1 s: string(60) pii(name)
  2 b: bytes(3)
  3 i8: int8
  4 u64: uint64
  5 i64: int64
  6 dec: decimal(9,3)
  7 d: date
  8 ts: timestamp
  9 ok: bool
  10 f: float64
  11 e: enum { red = "R", green = "GR" }
  12 t: text
  child Mix [m: int16] unique {
    child Zed [z: int16] unique { 1 q: int16 }
    child Alt [a: int16] unique { 1 q: int16 }
  }
  child Note ordered { 1 text: text 2 at: timestamp }
  child Sub [n: int32] unique {
    1 v: int16
    child Leaf [l: int16] unique { 1 w: int16 }
  }
  child Var [k: int32] unique {
    1 kind: enum { a = "A", b = "B" }
    variant on kind {
      a { 2 x: int16 }
      b { 3 y: string(3) }
    }
  }
}
profile all for service "all" {
  get Doc/{id}/**
  list Doc/{id}/Var
  list Doc/{id}/Note
  list Doc/{id}/Sub
  list Doc/{id}/Sub/{n}/Leaf
  list Doc/{id}/Mix
  list Doc/{id}/Mix/{m}/Zed
  list Doc/{id}/Mix/{m}/Alt
  insert Doc/{id}/Mix
  insert Doc/{id}/Mix/{m}/Zed
  insert Doc/{id}/Mix/{m}/Alt
  insert Doc
  insert Doc/{id}/Sub
  insert Doc/{id}/Sub/{n}/Leaf
  insert Doc/{id}/Var
  insert Doc/{id}/Note
}
profile masked for service "masked" {
  pii masked
  mask Doc.b partial(2)
  mask Doc.t redact
  mask Doc.e token
  get Doc/{id}/** except Doc.i8
}
profile some for service "some" {
  rows Doc/Var where kind = "a"
  get Doc/{id}/** fields(s, dec, ts)
}
"#;

    fn caller(p: &str) -> Caller {
        Caller {
            key_id: None,
            identity: Identity { tenant: "t1".into(), principal: p.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
            user: None,
            attrs: HashMap::new(),
            method: "api-key",
        }
    }

    fn app(mem: &Arc<Memory>, schema: &str) -> App {
        App::new(Core::new(mem.clone()), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap()
    }

    /// Every node of the tenant, through both writers, under each profile and each grant.
    fn compare(app: &App, mem: &Arc<Memory>) -> usize {
        let native = app.native.clone().unwrap();
        let agg = &native.aggs["Doc"];
        let grants = [
            Decision { allowed: true, observed: false, reason: String::new(), fields: None, except: vec![], status: 200, limit: None, txn: None },
            Decision {
                allowed: true,
                observed: false,
                reason: String::new(),
                fields: Some(vec!["s".into(), "ts".into(), "x".into(), "extra".into()]),
                except: vec![],
                status: 200,
                limit: None,
                txn: None,
            },
            Decision {
                allowed: true,
                observed: false,
                reason: String::new(),
                fields: None,
                except: vec!["f".into(), "text".into(), "when".into()],
                status: 200,
                limit: None,
                txn: None,
            },
        ];
        let mut compared = 0;
        for p in ["all", "masked", "some"] {
            let c = caller(p);
            let v = native.view(app, &c).unwrap();
            mem.state.native_read(|db, vis| {
                let txn = Txn::new(vis);
                let mut it = txn.iter(db);
                let ns = agg.ns("t1");
                it.seek(&ns).unwrap();
                let mut src = Snap { db, txn: Txn::new(vis) };
                let mut plans = Plans::default();
                while it.valid() && it.key().starts_with(&ns) {
                    let (k, val) = (it.key().to_vec(), it.value().to_vec());
                    let steps = agg.steps_of(&k[ns.len()..]).unwrap();
                    // Plan step 2: the last level and the path text from the parent's.
                    let (parent, n) = (&steps[..steps.len() - 1], steps.len());
                    let at = if n > 1 { agg.key("t1", parent).unwrap().len() - ns.len() } else { 0 };
                    let last = agg.child_step(&k[ns.len()..], at, parent.last().map(|s| s.ty)).unwrap();
                    assert_eq!(last, steps[n - 1]);
                    let pp = (n > 1).then(|| agg.path_text(parent));
                    assert_eq!(agg.child_path(pp.as_deref(), &last), agg.path_text(&steps));
                    for d in &grants {
                        for version in [None, Some(7), Some(1 << 60)] {
                            let (mut a, mut b) = (vec![], vec![]);
                            let sa = native.render_into(&mut a, &v, &mut src, agg, &steps, &k, &val, d, version).unwrap();
                            let sb = native.render_planned(&mut plans, &mut b, &v, &mut src, agg, &steps, None, &k, &val, d, version).unwrap();
                            assert_eq!(
                                (sb, String::from_utf8_lossy(&b)),
                                (sa, String::from_utf8_lossy(&a)),
                                "{p} {:?}: planned, general",
                                agg.path_text(&steps)
                            );
                            compared += 1;
                        }
                    }
                    it.next().unwrap();
                }
            });
        }
        compared
    }

    /// Plan step 3: the one-pass tree writer against the nested one, every root, profile,
    /// `each` and node budget: the same bytes and nodes left, or the same refusal.
    fn trees(app: &App, mem: &Arc<Memory>) {
        let native = app.native.clone().unwrap();
        let agg = &native.aggs["Doc"];
        let none = BTreeMap::new();
        let all = caller("all");
        // Children of every kind under D0: subtrees, leaves, an empty listing (D2's Sub 1),
        // a listing with no children at all (D1's Sub), hidden nodes (rows, profile some).
        for n in 1..=3 {
            let (st, _) = handle_reply(app, &all, "POST", &format!("/v1/aggregates/Doc/D0/Sub/{n}"), &none, json!({"fields": {"v": n}}).to_string().as_bytes())
                .unwrap()
                .unwrap();
            assert_eq!(st, 201);
            for l in 1..=4 {
                let p = format!("/v1/aggregates/Doc/D0/Sub/{n}/Leaf/{l}");
                let (st, _) = handle_reply(app, &all, "POST", &p, &none, json!({"fields": {"w": l * 10}}).to_string().as_bytes()).unwrap().unwrap();
                assert_eq!(st, 201);
            }
        }
        let (st, _) =
            handle_reply(app, &all, "POST", "/v1/aggregates/Doc/D2/Sub/1", &none, json!({"fields": {"v": 0}}).to_string().as_bytes()).unwrap().unwrap();
        assert_eq!(st, 201);
        let mut compared = 0;
        for p in ["all", "masked", "some"] {
            let c = caller(p);
            let v = native.view(app, &c).unwrap();
            let d = Decision { allowed: true, observed: false, reason: String::new(), fields: None, except: vec![], status: 200, limit: None, txn: None };
            mem.state.native_read(|db, vis| {
                for root in ["D0", "D1", "D2"] {
                    let mut src = super::keys::ReadView::Tree(Snap { db, txn: Txn::new(vis) });
                    let (_, ps, _) = native.parse(&format!("Doc/{root}"), false).unwrap();
                    let (steps, _) = agg.resolve(&mut src, "t1", &ps, false).unwrap();
                    let k = agg.key("t1", &steps).unwrap();
                    let stored = src.get(&k).unwrap().unwrap();
                    let path = agg.path_text(&steps);
                    for each in [None, Some(1), Some(2), Some(3), Some(100)] {
                        for depth in [None, Some(0), Some(1), Some(2)] {
                            for budget in [0, 1, 3, 5, 8, 13, 20, 1000] {
                                let (mut a, mut b) = (vec![], vec![]);
                                let (mut ba, mut bb) = (budget, budget);
                                let mut st = steps.clone();
                                let ra = native.tree_into(
                                    &mut a,
                                    &v,
                                    &mut src,
                                    agg,
                                    &mut st,
                                    &path,
                                    &k,
                                    &stored,
                                    &d,
                                    Some(9),
                                    &mut ba,
                                    each,
                                    depth,
                                    &mut Plans::default(),
                                );
                                assert_eq!(st, steps);
                                let rb = native.tree_into_nested(
                                    &mut b,
                                    &v,
                                    &mut src,
                                    agg,
                                    &mut st,
                                    &path,
                                    &k,
                                    &stored,
                                    &d,
                                    Some(9),
                                    &mut bb,
                                    each,
                                    depth,
                                    &mut Plans::default(),
                                );
                                let what = format!("{p} {root} each {each:?} depth {depth:?} budget {budget}");
                                match (ra, rb) {
                                    (Ok(x), Ok(y)) => {
                                        assert_eq!(x, y, "{what}");
                                        assert_eq!(String::from_utf8_lossy(&a), String::from_utf8_lossy(&b), "{what}");
                                        assert_eq!(ba, bb, "{what}: nodes left");
                                    }
                                    (Err(x), Err(y)) => assert_eq!((x.status, x.detail), (y.status, y.detail), "{what}"),
                                    (x, y) => panic!("{what}: one-pass {:?}, nested {:?}", x.map(|_| ()), y.map(|_| ())),
                                }
                                compared += 1;
                            }
                        }
                    }
                }
            });
        }
        assert_eq!(compared, 3 * 3 * 5 * 4 * 8);
    }

    #[test]
    fn planned_nodes_are_written_as_the_general_writer_writes_them() {
        let dir = std::env::temp_dir().join(format!("oliviadb-fast-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mem = Arc::new(Memory::open(Config::new(&dir, oliviadb_testkit::key("master-5"))).unwrap());
        let a1 = app(&mem, V1);
        let none = BTreeMap::new();
        let all = caller("all");
        let post = |a: &App, path: &str, body: Value| {
            let (st, _) = handle_reply(a, &all, "POST", path, &none, body.to_string().as_bytes()).unwrap().unwrap();
            assert_eq!(st, 201, "{path}");
        };
        let every_escape: String = (0u8..0x20).map(char::from).chain("\"\\/ é€\u{7f}".chars()).collect();
        let docs = [
            json!({"s": every_escape, "b": "00ff7a", "i8": -128, "u64": "18446744073709551615", "i64": -9007199254740992i64, "dec": "-0.005",
                   "d": "1969-12-31", "ts": "1970-01-01T00:00:00.000001Z", "ok": true, "f": -1e300, "e": "green", "t": "line\nbreak \"q\""}),
            json!({"s": "", "b": "000000", "i8": 127, "u64": 9007199254740991u64, "i64": 9007199254740992i64, "dec": "999999.999",
                   "d": "0001-01-01", "ts": "9999-12-31T23:59:59.999999Z", "ok": false, "f": 0.1, "e": "red", "t": ""}),
            json!({"s": "trailing  ", "b": "abcdef", "i8": 0, "u64": 0, "i64": -1, "dec": "0", "d": "2026-02-28", "ts": "2026-12-02T10:11:12.5Z",
                   "ok": true, "f": 1.0, "e": "red", "t": "три"}),
        ];
        for (i, f) in docs.iter().enumerate() {
            post(&a1, &format!("/v1/aggregates/Doc/D{i}"), json!({"fields": f}));
            post(&a1, &format!("/v1/aggregates/Doc/D{i}/Var/1"), json!({"fields": {"kind": "a", "x": -3}}));
            post(&a1, &format!("/v1/aggregates/Doc/D{i}/Var/2"), json!({"fields": {"kind": "b", "y": "q\""}}));
            post(&a1, &format!("/v1/aggregates/Doc/D{i}/Note"), json!({"fields": {"text": "n\u{1}", "at": "2026-01-01T00:00:00Z"}}));
        }
        let n1 = compare(&a1, &mem);
        assert_eq!(n1, 3 * 3 * 3 * 3 * 4, "nodes x profiles x grants x versions");
        trees(&a1, &mem);
        let n1 = compare(&a1, &mem);
        // A later version adds fields: nodes written with version 1 read with their defaults.
        let v2 = V1
            .replace("version 1", "version 2")
            .replace("  12 t: text\n", "  12 t: text\n  13 extra: int32\n  14 when: date\n")
            .replace("  mask Doc.e token\n", "  mask Doc.e token\n  mask Doc.extra partial(1)\n")
            .replace("fields(s, dec, ts)", "fields(s, dec, ts, extra)");
        let a2 = app(&mem, &v2);
        assert_eq!(compare(&a2, &mem), n1);
        drop((a1, a2));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
