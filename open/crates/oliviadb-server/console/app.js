// SPDX-License-Identifier: Apache-2.0
// The OliviaDB console: read-only. Data is fetched with the operator's key through the
// authenticated routes; nothing is written, and values are put into the page as text.
"use strict";

const $ = (id) => document.getElementById(id);
let key = "";
try { key = sessionStorage.getItem("oliviadb-key") || ""; } catch (_) { /* no storage */ }

function el(tag, attrs, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (k === "class") e.className = v; else if (k.startsWith("data-")) e.setAttribute(k, v); else e[k] = v;
  }
  for (const k of kids) e.append(k instanceof Node ? k : document.createTextNode(String(k)));
  return e;
}

function showError(m) { $("error").textContent = m || ""; }

async function get(url) {
  const r = await fetch(url, { headers: { authorization: "Bearer " + key }, cache: "no-store" });
  const body = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(`${r.status}: ${body.detail || body.title || r.statusText}`);
  return body;
}

// ---- catalog -----------------------------------------------------------------------

// The native aggregates of the catalog, read through /v1/aggregates (the others through /v1/path).
let nativeRoots = new Set();
// Child type names by `Aggregate/Type` of the parent, from the catalog.
let nativeKids = {};

async function loadCatalog() {
  const box = $("catalog");
  try {
    const c = await get("/v1/data/catalog");
    box.replaceChildren();
    const cols = c.collections || [];
    // Only what the key reads is browsed: a type it may only write has no `fields`.
    const aggs = (c.aggregates || [])
      .map((a) => ({ ...a, types: (a.types || []).filter((t) => t.fields) }))
      .filter((a) => a.types.length);
    nativeRoots = new Set(aggs.map((a) => a.name));
    nativeKids = {};
    for (const a of aggs) for (const t of a.types || []) if (t.parent) (nativeKids[`${a.name}/${t.parent}`] ||= []).push(t.name);
    if (!cols.length && !aggs.length) { box.append(el("span", { class: "muted" }, "No data for this key.")); return; }
    const ul = el("ul", { class: "links" });
    // Native aggregates (a schema's own): the roots are listed with the key's profile; the
    // child types are reached by browsing a node.
    for (const a of aggs) {
      const types = el("ul");
      for (const t of a.types || []) if (t.parent) types.append(el("li", {}, el("span", { class: "muted" }, t.name)));
      ul.append(el("li", {}, link(a.name, a.name), types));
    }
    for (const col of cols) {
      const types = el("ul");
      for (const t of col.types || []) {
        if (t.parent) continue; // roots: children are reached by browsing
        types.append(el("li", {}, link(`${col.name}/${t.name}`, t.name)));
      }
      ul.append(el("li", {}, link(col.name, col.name), types));
    }
    box.append(ul);
    $("who").textContent = "";
  } catch (e) {
    box.textContent = e.message.startsWith("403") ? "This key has no operational data." : e.message;
    if (e.message.startsWith("401")) $("who").textContent = "key refused";
  }
}

function link(path, text) {
  const a = el("a", { href: "#" + encodeURIComponent(path), "data-path": path }, text ?? path);
  return a;
}

// ---- browse ------------------------------------------------------------------------

function asOfMillis() {
  if ($("latest").checked) return null;
  const v = $("asof").value;
  if (!v) return null;
  const ms = Date.parse(v + "Z");
  return Number.isNaN(ms) ? null : ms;
}

async function read(path, page) {
  showError("");
  $("path").value = path;
  const q = new URLSearchParams();
  const asof = asOfMillis();
  if (asof !== null) q.set("as_of", String(asof));
  if (page) q.set("page", page);
  q.set("limit", "50");
  const full = path + "?" + q.toString();
  crumbs(path);
  try {
    let r;
    if (nativeRoots.has(path.split("/")[0])) {
      if (asof !== null) throw new Error("as of is not available for native aggregates here; untick Latest");
      const nq = new URLSearchParams({ limit: "50" });
      if (page) nq.set("after", page);
      r = await get("/v1/aggregates/" + path + "?" + nq.toString());
    } else {
      r = await get("/v1/path?p=" + encodeURIComponent(full));
    }
    render(path, r, !!page);
  } catch (e) {
    showError(e.message);
    if (!page) $("result").replaceChildren();
  }
}

function crumbs(path) {
  const box = $("crumbs");
  box.replaceChildren();
  const parts = path.split("/");
  parts.forEach((p, i) => {
    const sub = parts.slice(0, i + 1).join("/");
    box.append(i === parts.length - 1 ? el("span", {}, p) : link(sub, p));
  });
}

function fieldNames(nodes) {
  const names = [];
  for (const n of nodes) for (const k of Object.keys(n.fields || {})) if (!names.includes(k)) names.push(k);
  return names;
}

function render(path, r, append) {
  // A native node (`fields`, `type`; its child listings are the catalog's child types) shows as the
  // other nodes do; a native listing (`nodes`, `next`) is already in the listing form.
  if (!Array.isArray(r.nodes) && !r.node && r.fields && r.type) {
    r = { version: r.version, node: { type: r.type, fields: r.fields }, children: nativeKids[`${path.split("/")[0]}/${r.type}`] || [] };
  }
  const box = $("result");
  const meta = el("div", { class: "meta" }, `version ${r.version ?? "?"}` + (asOfMillis() !== null ? ` · as of ${new Date(asOfMillis()).toISOString()}` : " · latest"));
  if (Array.isArray(r.nodes)) {
    let table = append ? box.querySelector("table") : null;
    const names = fieldNames(r.nodes);
    if (!table) {
      box.replaceChildren(meta);
      table = el("table", {}, el("tr", {}, el("th", {}, "path"), ...names.map((n) => el("th", {}, n))));
      table.dataset.cols = JSON.stringify(names);
      box.append(el("div", { class: "scroll" }, table));
    }
    const cols = JSON.parse(table.dataset.cols);
    for (const n of r.nodes) {
      const last = n.path.split("/").pop();
      table.append(el("tr", {}, el("td", {}, link(n.path, last)), ...cols.map((c) => cell(n.fields?.[c]))));
    }
    box.querySelector(".more")?.remove();
    if (r.next) {
      const b = el("button", { class: "more", type: "button" }, "More");
      b.addEventListener("click", () => read(path, r.next));
      box.append(b);
    }
    if (!r.nodes.length && !append) box.append(el("p", { class: "muted" }, "Nothing here."));
  } else if (r.node) {
    const kv = el("table", { class: "kv" });
    for (const [k, v] of Object.entries(r.node.fields || {})) kv.append(el("tr", {}, el("th", {}, k), cell(v)));
    const kids = el("ul", { class: "links" });
    for (const c of r.children || []) kids.append(el("li", {}, link(`${path}/${c}`, c)));
    box.replaceChildren(meta, el("h2", {}, r.node.type || "segment"), kv, el("h2", {}, "Children"), (r.children || []).length ? kids : el("p", { class: "muted" }, "none"));
  } else {
    box.replaceChildren(meta, el("pre", {}, JSON.stringify(r, null, 2)));
  }
}

function cell(v) {
  const s = v === undefined || v === null ? "" : typeof v === "object" ? JSON.stringify(v) : String(v);
  return el("td", { class: /^-?\d+(\.\d+)?$/.test(s) ? "num" : "" }, s);
}

// ---- statistics and check ----------------------------------------------------------

function kvTable(obj) {
  const t = el("table", { class: "kv" });
  for (const [k, v] of Object.entries(obj)) {
    t.append(el("tr", {}, el("th", {}, k), cell(typeof v === "object" && v !== null && !Array.isArray(v) ? JSON.stringify(v) : Array.isArray(v) ? `${v.length} entries` : v)));
  }
  return t;
}

async function loadStats() {
  showError("");
  try {
    const s = await get("/v1/admin/stats");
    const out = $("statsout");
    out.replaceChildren(el("h2", {}, s.trees ? "Server" : "Replica"), kvTable({ version: s.version, frozen: s.frozen, block_cache: s.block_cache, since_millis: s.since_millis }));
    const lags = Object.entries(s.replica_lag || {});
    if (lags.length) {
      const t = el("table", {}, el("tr", {}, el("th", {}, "database"), el("th", {}, "lag (ms)"), el("th", {}, "last unit delay (ms)"), el("th", {}, "last applied"), el("th", {}, "feed last read")));
      const at = (ms) => (ms === null || ms === undefined ? "" : new Date(ms).toISOString());
      for (const [db, l] of lags) t.append(el("tr", {}, cell(db), cell(l.lag_ms === null ? "unknown" : l.lag_ms), cell(l.delay_ms), cell(at(l.applied_ms)), cell(at(l.polled_ms))));
      out.append(el("h2", {}, "Lag behind the source"), t);
    }
    if (s.trees) {
      const t = el("table", {}, el("tr", {}, el("th", {}, "tree"), el("th", {}, "last version"), el("th", {}, "commits"), el("th", {}, "flushes"), el("th", {}, "compactions"), el("th", {}, "frozen")));
      for (const x of s.trees) t.append(el("tr", {}, cell(x.tree), cell(x.last_version), cell(x.commits), cell(x.flushes), cell(x.compactions), cell(x.frozen ? x.frozen.kind : "no")));
      out.append(el("h2", {}, "Storage"), t);
      return;
    }
    const progs = s.programs || [];
    out.append(el("h2", {}, "DL/I calls by program"), progs.length ? el("pre", {}, JSON.stringify(progs, null, 2)) : el("p", { class: "muted" }, "No DL/I calls recorded in this process."));
  } catch (e) { showError(e.message); }
}

async function runCheck() {
  showError("");
  const out = $("checkout");
  out.replaceChildren(el("p", { class: "muted" }, "Checking..."));
  try {
    const c = await get("/v1/admin/check");
    const head = el("p", {}, el("span", { class: "badge " + (c.result === "clean" ? "clean" : c.result) }, c.result), ` at version ${c.version}`);
    const dbs = el("table", {}, el("tr", {}, el("th", {}, "database"), el("th", {}, "segments"), el("th", {}, "index entries"), el("th", {}, "link entries")));
    for (const d of c.databases || []) dbs.append(el("tr", {}, cell(d.name), cell(d.segments), cell(d.index_entries), cell(d.link_entries)));
    const f = el("table", {}, el("tr", {}, el("th", {}, "severity"), el("th", {}, "code"), el("th", {}, "where"), el("th", {}, "detail")));
    for (const x of c.findings || []) f.append(el("tr", {}, cell(x.severity), cell(x.code), cell(x.database ?? x.store ?? ""), cell(x.detail ?? x.message ?? JSON.stringify(x))));
    const st = el("table", {}, el("tr", {}, el("th", {}, "store"), el("th", {}, "tables"), el("th", {}, "entries"), el("th", {}, "last version")));
    for (const x of c.stores || []) st.append(el("tr", {}, cell(x.path), cell(x.tables), cell(x.entries), cell(x.last_version)));
    out.replaceChildren(head, el("h2", {}, "Stores"), st, el("h2", {}, "Databases"), dbs, el("h2", {}, "Findings"), (c.findings || []).length ? f : el("p", { class: "muted" }, "none"));
  } catch (e) { out.replaceChildren(); showError(e.message); }
}

// The layout registries, read only (GET /v1/admin/layouts, docs/layouts.md): every layout
// with its sources; a layout's row opens its canonical JSON and its source texts.
async function loadLayouts() {
  showError("");
  const out = $("layoutsout");
  try {
    const r = await get("/v1/admin/layouts");
    const t = el("table", {}, el("tr", {}, el("th", {}, "registry"), el("th", {}, "number"), el("th", {}, "node type"), el("th", {}, "database"), el("th", {}, "length"), el("th", {}, "sources"), el("th", {}, "id")));
    for (const l of r.layouts) {
      const reg = l.registry.kind + (l.registry.store === undefined ? "" : " " + l.registry.store);
      const srcs = l.sources.map((s) => s.kind + " " + s.name + (s.digest ? " (text)" : "")).join("; ");
      const a = el("a", { href: "#" }, l.id.slice(0, 19) + "...");
      a.addEventListener("click", (e) => { e.preventDefault(); showLayout(l.id); });
      t.append(el("tr", {}, cell(reg), cell(l.number), cell(l.node_type), cell(l.dbd ?? ""), cell(l.length), cell(srcs), el("td", {}, a)));
    }
    out.replaceChildren(r.layouts.length ? t : el("p", { class: "muted" }, "No layouts registered: a layout is registered by the first write that uses it."), el("div", { id: "layoutone" }));
  } catch (e) { out.replaceChildren(); showError(e.message); }
}

async function showLayout(id) {
  showError("");
  try {
    const l = await get("/v1/admin/layouts/" + encodeURIComponent(id));
    const box = el("div", {}, el("h2", {}, l.node_type + " " + l.id), el("pre", {}, JSON.stringify(l.layout, null, 2)));
    for (const s of l.sources) {
      box.append(el("h2", {}, "Source: " + s.kind + " " + s.name), s.text === null || s.text === undefined ? el("p", { class: "muted" }, "registered without its text") : el("pre", {}, s.text));
    }
    $("layoutone").replaceChildren(box);
  } catch (e) { showError(e.message); }
}

// ---- wiring ------------------------------------------------------------------------

function setKey(k) {
  key = k;
  try { if (k) sessionStorage.setItem("oliviadb-key", k); else sessionStorage.removeItem("oliviadb-key"); } catch (_) { /* no storage */ }
  $("logout").hidden = !k;
  $("key").value = "";
  $("key").placeholder = k ? "key set" : "key or bearer token";
  if (k) loadCatalog(); else { $("catalog").textContent = "Enter a key to load the catalog."; $("result").replaceChildren(); }
}

document.addEventListener("DOMContentLoaded", () => {
  $("login").addEventListener("submit", (e) => { e.preventDefault(); setKey($("key").value.trim()); });
  $("logout").addEventListener("click", () => setKey(""));
  $("pathbar").addEventListener("submit", (e) => { e.preventDefault(); const p = $("path").value.trim(); if (p) read(p); });
  $("latest").addEventListener("change", () => { $("asof").disabled = $("latest").checked; });
  document.body.addEventListener("click", (e) => {
    const a = e.target.closest("a[data-path]");
    if (!a) return;
    e.preventDefault();
    selectTab("browse");
    read(a.dataset.path);
  });
  for (const b of document.querySelectorAll("#tabs button")) b.addEventListener("click", () => selectTab(b.dataset.tab));
  $("loadstats").addEventListener("click", loadStats);
  $("runcheck").addEventListener("click", runCheck);
  $("loadlayouts").addEventListener("click", loadLayouts);
  setKey(key);
  const h = decodeURIComponent(location.hash.slice(1));
  if (h && key) read(h);
});

function selectTab(t) {
  for (const b of document.querySelectorAll("#tabs button")) b.setAttribute("aria-selected", String(b.dataset.tab === t));
  for (const id of ["browse", "stats", "check", "layouts"]) $(id).hidden = id !== t;
}
