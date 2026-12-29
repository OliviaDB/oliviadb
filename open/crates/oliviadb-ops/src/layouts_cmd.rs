// SPDX-License-Identifier: Apache-2.0
//! `oliviadb layouts`: the layout registry of a store (`spec/schema.md` 4.2), read only, and
//! a COBOL copybook from a layout ([`oliviadb_core::copybook`]). Layouts are registered by the
//! programs and clients that use them (a host's call site, the semantic catalog, the Java
//! mapping, the native schema), never by this command.
//!
//! ```text
//! oliviadb layouts list     --store DIR [--map DBD=DIR]... --lib DIR... [--online] [--at VERSION] [--json]
//! oliviadb layouts show     ID --store DIR ... [--at VERSION]
//! oliviadb layouts copybook ID --store DIR ... [--at VERSION] [--out FILE]
//! oliviadb layouts copybook --from FILE|- [--out FILE]
//! ```
//!
//! `ID` is a layout's id (`sha256:` and 64 hexadecimal digits) or a prefix of it that names one
//! layout. `--from` reads a layout as `GET /v1/admin/layouts/{id}` gives it (its `layout`
//! member is used) or a layout's JSON itself.

use crate::cli::usage_err;
use oliviadb_core::json::Json;
use oliviadb_core::layout::Layout;
use oliviadb_dli::registry::LayoutEntry;
use std::collections::BTreeMap;
use std::io::{Read, Write};

/// One layout of a store's registries, with its source texts.
struct Found {
    entry: LayoutEntry,
    texts: Vec<Option<String>>,
}

fn find(all: &[(usize, LayoutEntry)], id: &str) -> Result<usize, String> {
    let hits: Vec<usize> = (0..all.len()).filter(|&i| all[i].1.id().starts_with(id) || all[i].1.id()[7..].starts_with(id)).collect();
    let mut ids: Vec<String> = hits.iter().map(|&i| all[i].1.id()).collect();
    ids.dedup();
    match (hits.first(), ids.len()) {
        (Some(&i), 1) if id.len() >= 8 => Ok(i),
        (Some(_), 1) => Err(format!("{id}: give at least 8 characters of the id")),
        (None, _) => Err(format!("no layout {id}")),
        _ => Err(format!("{id} names {} layouts: {}", ids.len(), ids.join(", "))),
    }
}

fn entry_json(e: &LayoutEntry, store: usize, texts: Option<&[Option<String>]>) -> Json {
    let mut o = BTreeMap::new();
    o.insert("id".to_string(), Json::Str(e.id()));
    o.insert("store".to_string(), Json::Int(store as i64));
    o.insert("number".to_string(), Json::Int(e.number as i64));
    o.insert("node_type".to_string(), Json::Str(e.layout.node_type.clone()));
    o.insert("dbd".to_string(), e.layout.dbd().map_or(Json::Null, |d| Json::Str(d.to_string())));
    o.insert("length".to_string(), Json::Int(e.layout.length as i64));
    let sources = e
        .sources
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let mut j = s.to_json();
            if let (Some(t), Json::Obj(m)) = (texts.and_then(|t| t[i].clone()), &mut j) {
                m.insert("text".into(), Json::Str(t));
            }
            j
        })
        .collect();
    o.insert("sources".to_string(), Json::Arr(sources));
    if texts.is_some() {
        o.insert("layout".to_string(), e.layout.content.clone());
    }
    Json::Obj(o)
}

fn write(out: &mut dyn Write, path: Option<&std::path::Path>, force: bool, text: &str) -> Result<(), String> {
    match path {
        // A file that is there keeps its old content until the new one is whole.
        Some(p) if std::fs::metadata(p).is_ok_and(|m| m.is_file()) => {
            let replaced = crate::cli::will_replace(p, force);
            replace_text(p, text)?;
            if replaced {
                crate::cli::warn_replaced(p);
            }
            Ok(())
        }
        Some(p) => std::fs::write(p, text).map_err(|e| format!("{}: {e}", p.display())),
        None => out.write_all(text.as_bytes()).map_err(|e| e.to_string()),
    }
}

/// A layout from `--from`: the admin API's document (its `layout`) or a layout's JSON.
fn from_file(p: &std::path::Path) -> Result<(Layout, String), String> {
    let mut text = String::new();
    if p.as_os_str() == "-" {
        std::io::stdin().read_to_string(&mut text).map_err(|e| e.to_string())?;
    } else {
        text = std::fs::read_to_string(p).map_err(|e| crate::cli::path_err(p, e))?;
    }
    let j = Json::parse(&text).map_err(|e| format!("{}: {e}", p.display()))?;
    let layout = j.get("layout").cloned().unwrap_or(j);
    let (l, _) = Layout::parse(&layout.canonical()).map_err(|e| e.to_string())?;
    let id = l.id();
    Ok((l, id))
}

/// What the command takes besides the store: `--from`, `--out`, `--json`, `--at`.
pub(crate) struct Opts<'a> {
    pub from: Option<&'a std::path::Path>,
    pub out: Option<&'a std::path::Path>,
    pub json: bool,
    pub at: Option<u64>,
    pub force: bool,
}

/// `oliviadb layouts SUB [ID]`; `open` opens the store's system (and names a snapshot
/// directory to remove afterwards).
pub(crate) fn run(
    sub: &str,
    id: Option<&str>,
    a: &Opts,
    open: impl FnOnce() -> Result<(oliviadb_dli::System, Option<std::path::PathBuf>), String>,
    out: &mut dyn Write,
) -> Result<i32, String> {
    if sub == "copybook"
        && let Some(f) = a.from
    {
        let (l, lid) = from_file(f)?;
        write(out, a.out, a.force, &oliviadb_core::copybook::copybook(&l, &lid)?)?;
        return Ok(0);
    }
    let (sys, tmp) = open()?;
    let at = a.at.unwrap_or(u64::MAX);
    let r = (|| -> Result<i32, String> {
        let all = sys.layouts(at).map_err(|e| e.to_string())?;
        match sub {
            "list" => {
                if a.json {
                    let v: Vec<Json> = all.iter().map(|(ix, e)| entry_json(e, *ix, None)).collect();
                    write(out, None, false, &format!("{}\n", Json::Arr(v).canonical()))?;
                } else {
                    let mut t = format!("{:<5} {:<6} {:<8} {:<8} {:>6}  {:<20} sources\n", "store", "number", "dbd", "segment", "bytes", "id");
                    for (ix, e) in &all {
                        let s: Vec<String> =
                            e.sources.iter().map(|s| format!("{} {}{}", s.kind, s.name, if s.digest.is_some() { " (text)" } else { "" })).collect();
                        t += &format!(
                            "{:<5} {:<6} {:<8} {:<8} {:>6}  {:<20} {}\n",
                            ix,
                            e.number,
                            e.layout.dbd().unwrap_or("-"),
                            e.layout.node_type,
                            e.layout.length,
                            &e.id()[..20],
                            s.join(", ")
                        );
                    }
                    write(out, None, false, &t)?;
                }
                Ok(0)
            }
            "show" | "copybook" => {
                let id = id.ok_or_else(|| usage_err(format!("oliviadb layouts {sub}: the layout's id is required")))?;
                let i = find(&all, id)?;
                let (ix, e) = &all[i];
                if sub == "copybook" {
                    write(out, a.out, a.force, &oliviadb_core::copybook::copybook(&e.layout, &e.id())?)?;
                    return Ok(0);
                }
                let mut texts = vec![];
                for s in &e.sources {
                    texts.push(match &s.digest {
                        Some(d) => sys.layout_source_text(*ix, d, at).map_err(|e| e.to_string())?,
                        None => None,
                    });
                }
                let f = Found { entry: e.clone(), texts };
                write(out, a.out, a.force, &format!("{}\n", entry_json(&f.entry, *ix, Some(&f.texts)).canonical()))?;
                Ok(0)
            }
            _ => Err(usage_err(format!("oliviadb layouts: list, show or copybook, not {sub}"))),
        }
    })();
    if let Some(t) = tmp {
        let _ = std::fs::remove_dir_all(t);
    }
    r
}

/// `text` takes the name `p` only when it is whole.
#[cfg(unix)]
fn replace_text(p: &std::path::Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    crate::bulk_cmd::replace_when_done(p, |mut f| f.write_all(text.as_bytes()).map_err(|e| format!("{}: {e}", p.display())))
}

/// As above, where `bulk` (and its writer) is not built.
#[cfg(not(unix))]
fn replace_text(p: &std::path::Path, text: &str) -> Result<(), String> {
    let tmp = p.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, p)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", p.display())
    })
}
