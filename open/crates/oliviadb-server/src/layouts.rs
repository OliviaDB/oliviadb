// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The layout registries, read only (`spec/schema.md` 4.2, `docs/layouts.md`):
//!
//! * `GET /v1/admin/layouts`: every registered layout of the native aggregates' registry and
//!   of the served DL/I system's registries, with its number in that registry, its id, node
//!   type, database, length and sources (`kind`, `name`, `digest` of the source text when one
//!   was registered).
//! * `GET /v1/admin/layouts/{id}`: one layout by id, `sha256:<hex>`: its canonical JSON
//!   (`layout`), where it is registered, and its sources with their texts.
//!
//! Both need the admin profile: sources may hold application code. Nothing here writes;
//! layouts are registered by the writers that use them (native writes, the client
//! libraries, the semantic catalog), never by a command of this API.

use crate::auth::Caller;
use crate::native::keys::{Snap, Src, internal};
use crate::{App, Problem};
use oliviadb_core::Txn;
use oliviadb_core::json::Json;
use oliviadb_core::layout::{Layout, Source};
use oliviadb_memory::state::NATIVE_LAYOUTS;
use serde_json::{Value, json};

/// One registered layout, in one registry.
struct Entry {
    registry: Value,
    number: u32,
    layout: Layout,
    sources: Vec<Source>,
}

fn rk(kind: &[u8], rest: &[u8]) -> Vec<u8> {
    [NATIVE_LAYOUTS, kind, rest].concat()
}

/// The smallest key after every key that starts with `p`.
fn after(p: &[u8]) -> Option<Vec<u8>> {
    let mut e = p.to_vec();
    while let Some(b) = e.pop() {
        if b < 0xFF {
            e.push(b + 1);
            return Some(e);
        }
    }
    None
}

fn native_sources(src: &mut dyn Src, digest: &[u8]) -> Result<Vec<Source>, Problem> {
    let pre = rk(b"s/", digest);
    let mut out = vec![];
    for (k, _) in src.scan(&pre, after(&pre).as_deref())? {
        if let Ok(t) = std::str::from_utf8(&k[pre.len()..])
            && let Ok(j) = Json::parse(t)
            && let Ok(s) = Source::from_json(&j)
        {
            out.push(s);
        }
    }
    out.sort();
    Ok(out)
}

/// The native aggregates' registry (in the native tree), at its visible version; with the
/// source texts when `texts`.
fn native_entries(app: &App, only: Option<&[u8; 32]>, texts: bool) -> Result<Vec<Entry>, Problem> {
    app.core.memory().state.native_read(|db, visible| {
        let mut src = Snap { db, txn: Txn::new(visible) };
        let digests: Vec<Vec<u8>> = match only {
            Some(d) => vec![d.to_vec()],
            None => {
                let pre = rk(b"n/", b"");
                src.scan(&pre, after(&pre).as_deref())?.into_iter().map(|(_, v)| v).collect()
            }
        };
        let mut out = vec![];
        for d in digests {
            let Some(e) = src.get(&rk(b"d/", &d))? else { continue };
            let number = u32::from_be_bytes(e.get(..4).and_then(|x| x.try_into().ok()).ok_or_else(|| internal("layout registry entry"))?);
            let text = std::str::from_utf8(&e[4..]).map_err(|_| internal("layout registry entry"))?;
            let (layout, _) = Layout::parse(text).map_err(internal)?;
            let mut sources = native_sources(&mut src, &d)?;
            if texts {
                for s in &mut sources {
                    if let Some(raw) = s.digest.as_deref().and_then(oliviadb_dli::registry::parse_digest) {
                        s.text = src.get(&rk(b"x/", &raw))?.and_then(|t| String::from_utf8(t).ok());
                    }
                }
            }
            out.push(Entry { registry: json!({"kind": "native"}), number, layout, sources });
        }
        Ok(out)
    })
}

/// The served DL/I system's registries (one per store tree, or the HA node's layout tree).
fn dli_entries(app: &App, only: Option<&[u8; 32]>, texts: bool) -> Result<Vec<Entry>, Problem> {
    let Some(d) = &app.dli else { return Ok(vec![]) };
    d.engine().with_system(|sys| {
        let mut out = vec![];
        for (ix, e) in sys.layouts(u64::MAX).map_err(internal)? {
            if only.is_some_and(|o| *o != e.digest) {
                continue;
            }
            let mut sources = e.sources;
            if texts {
                for s in &mut sources {
                    if let Some(dg) = s.digest.clone() {
                        s.text = sys.layout_source_text(ix, &dg, u64::MAX).map_err(internal)?;
                    }
                }
            }
            out.push(Entry { registry: json!({"kind": "dli", "store": ix}), number: e.number, layout: e.layout, sources });
        }
        Ok(out)
    })
}

fn source_json(s: &Source, text: bool) -> Value {
    let mut v = json!({"kind": s.kind, "name": s.name});
    if let Some(d) = &s.digest {
        v["digest"] = json!(d);
    }
    if text {
        v["text"] = json!(s.text);
    }
    v
}

fn summary(e: &Entry) -> Value {
    json!({
        "registry": e.registry, "number": e.number, "id": e.layout.id(), "node_type": e.layout.node_type,
        "dbd": e.layout.dbd(), "length": e.layout.length,
        "sources": e.sources.iter().map(|s| source_json(s, false)).collect::<Vec<_>>(),
    })
}

/// The routes of this module, when `path` is one of them.
pub fn handle(app: &App, caller: &Caller, method: &str, path: &str) -> Option<Result<(u16, Value), Problem>> {
    let rest = path.strip_prefix("/v1/admin/layouts")?;
    if !rest.is_empty() && !rest.starts_with('/') {
        return None;
    }
    Some((|| {
        if method != "GET" {
            return Err(Problem::new(405, "method-not-allowed", "the layout registry is read with GET; layouts are registered by their writers"));
        }
        if !caller.identity.profiles.contains(&oliviadb_mcp::Profile::Admin) {
            return Err(Problem::new(403, "forbidden", "the layout registry needs the admin profile"));
        }
        let id = rest.trim_start_matches('/');
        if id.is_empty() {
            let mut all = native_entries(app, None, false)?;
            all.extend(dli_entries(app, None, false)?);
            return Ok((200, json!({"layouts": all.iter().map(summary).collect::<Vec<_>>()})));
        }
        let id = crate::native::keys::unpct(id)?;
        let none = || Problem::new(404, "not-found", format!("no layout {id} in the registry"));
        let digest = oliviadb_dli::registry::parse_digest(&id).ok_or_else(none)?;
        let mut found = native_entries(app, Some(&digest), true)?;
        found.extend(dli_entries(app, Some(&digest), true)?);
        let first = found.first().ok_or_else(none)?;
        let layout: Value = serde_json::from_str(&first.layout.canonical()).map_err(internal)?;
        let mut sources: Vec<Source> = found.iter().flat_map(|e| e.sources.iter().cloned()).collect();
        sources.sort();
        sources.dedup();
        let registries: Vec<Value> = found.iter().map(|e| json!({"registry": e.registry, "number": e.number})).collect();
        Ok((
            200,
            json!({
                "id": first.layout.id(), "node_type": first.layout.node_type, "dbd": first.layout.dbd(), "length": first.layout.length,
                "layout": layout, "registries": registries,
                "sources": sources.iter().map(|s| source_json(s, true)).collect::<Vec<_>>(),
            }),
        ))
    })())
}
