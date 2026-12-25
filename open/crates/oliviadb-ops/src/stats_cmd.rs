// SPDX-License-Identifier: Apache-2.0
//! `oliviadb stats --native-socket FILE [--refresh] [--json]`: per-type records, bytes, index
//! sizes and growth of an `oliviadb-server`, from its latest sample (`ADMIN_STATS`, path `types`).

use crate::admin::Client;
use crate::cli::usage_err;
use serde_json::Value;
use std::io::Write;
use std::path::Path;

const ADMIN_STATS: u8 = 0x0D;

fn n(v: &Value, k: &str) -> String {
    v[k].as_i64().map_or_else(|| "-".into(), |x| x.to_string())
}

fn rows(out: &mut String, title: &str, items: &Value, cols: [&str; 3]) {
    out.push_str(&format!("{title}\n{:<12} {:<28} {:<24} {:>10} {:>14} {:>14}\n", cols[0], cols[1], cols[2], "records", "bytes", "bytes/hour"));
    for r in items.as_array().into_iter().flatten() {
        let s = |k: &str| r[k].as_str().unwrap_or("").to_string();
        out.push_str(&format!(
            "{:<12} {:<28} {:<24} {:>10} {:>14} {:>14}\n",
            s(cols[0]),
            s(cols[1]),
            s(cols[2]),
            n(r, "records"),
            n(r, "bytes"),
            n(r, "growth_bytes_per_hour")
        ));
    }
}

pub fn run(args: &[String], out: &mut dyn Write) -> Result<i32, String> {
    let (mut socket, mut refresh, mut json) = (None, false, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--native-socket" if socket.is_none() => socket = Some(it.next().ok_or_else(|| usage_err("--native-socket needs a path"))?),
            "--refresh" => refresh = true,
            "--json" => json = true,
            _ => return Err(usage_err(format!("unexpected argument {a}"))),
        }
    }
    let mut client = Client::connect(Path::new(socket.ok_or_else(|| usage_err("--native-socket is required"))?))?;
    let q = if refresh { vec![("refresh", "1")] } else { vec![] };
    let v = client.call(ADMIN_STATS, "types", &q, &[])?;
    if json {
        writeln!(out, "{v}").map_err(|e| e.to_string())?;
        return Ok(0);
    }
    let mut t = format!(
        "sampled at {} ms, version {}, scan {} ms, {} sample(s) over {:.2} h\n\n",
        n(&v, "sampled_at_ms"),
        v["version"].as_str().unwrap_or(""),
        n(&v, "scan_ms"),
        n(&v, "samples"),
        v["window_hours"].as_f64().unwrap_or(0.0)
    );
    rows(&mut t, "Node types", &v["types"], ["tenant", "aggregate", "type"]);
    t.push('\n');
    rows(&mut t, "Indexes", &v["indexes"], ["tenant", "kind", "name"]);
    t.push_str("\nSystem and agent state\n");
    for r in v["system"].as_array().into_iter().flatten() {
        t.push_str(&format!("{:<14} {:>10} records {:>14} bytes\n", r["class"].as_str().unwrap_or(""), n(r, "records"), n(r, "bytes")));
    }
    write!(out, "{t}").map_err(|e| e.to_string())?;
    Ok(0)
}

/// `oliviadb indexes advise --native-socket FILE [--min-examined N] [--json]`: the index advice of
/// an `oliviadb-server` (`ADMIN_STATS`, path `index-advice`): the indexes its reads would have
/// used, the ones it never read, and the ones another index covers.
pub fn advise(args: &[String], out: &mut dyn Write) -> Result<i32, String> {
    let (mut socket, mut min, mut json, mut sub) = (None, None, false, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "advise" if !sub => sub = true,
            "--native-socket" if socket.is_none() => socket = Some(it.next().ok_or_else(|| usage_err("--native-socket needs a path"))?),
            "--min-examined" if min.is_none() => {
                let v = it.next().ok_or_else(|| usage_err("--min-examined needs a number"))?;
                v.parse::<u64>().map_err(|_| usage_err("--min-examined needs a number"))?;
                min = Some(v.as_str());
            }
            "--json" => json = true,
            _ => return Err(usage_err(format!("unexpected argument {a}"))),
        }
    }
    if !sub {
        return Err(usage_err("usage: oliviadb indexes advise --native-socket FILE [--min-examined N] [--json]"));
    }
    let mut client = Client::connect(Path::new(socket.ok_or_else(|| usage_err("--native-socket is required"))?))?;
    let q: Vec<(&str, &str)> = min.map(|m| ("min_examined", m)).into_iter().collect();
    let v = client.call(ADMIN_STATS, "index-advice", &q, &[])?;
    if json {
        writeln!(out, "{v}").map_err(|e| e.to_string())?;
        return Ok(0);
    }
    let list = |k: &str| v[k].as_array().cloned().unwrap_or_default();
    let mut t = format!(
        "observed for {} ms, {} query shape(s) kept, {} dropped\n\nMissing or unused by reads (most wasted work first)\n",
        n(&v, "observed_ms"),
        n(&v, "shapes_tracked"),
        n(&v, "shapes_dropped")
    );
    for r in list("missing") {
        t.push_str(&format!(
            "  {}  [{} calls, {} examined, {} returned, via {}]\n",
            r["suggestion"].as_str().unwrap_or(""),
            n(&r, "calls"),
            n(&r, "examined"),
            n(&r, "returned"),
            r["via"].as_str().unwrap_or("")
        ));
    }
    t.push_str("\nUnused indexes (no lookup read them, every write maintains them)\n");
    for r in list("unused") {
        t.push_str(&format!("  {}\n", r["index"].as_str().unwrap_or("")));
    }
    t.push_str("\nRedundant indexes (another index begins with the same fields)\n");
    for r in list("redundant") {
        t.push_str(&format!("  {} (covered by {})\n", r["index"].as_str().unwrap_or(""), r["covered_by"].as_str().unwrap_or("")));
    }
    write!(out, "{t}").map_err(|e| e.to_string())?;
    Ok(0)
}
