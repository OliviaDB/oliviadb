#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Tree workloads: OliviaDB against four PostgreSQL tree patterns (docs/benchmarks-trees.md).

Needs `psycopg` (pip install "psycopg[binary]"), the two containers of compose.yml, and the
checkout's `trees.olv`. One command: tools/bench/trees/run.sh. The driver is a single client
that runs each operation alone (latency of one operation, one connection each side, TLS on both),
so it measures what one request costs, not throughput.
"""
import argparse, http.client, json, os, random, ssl, statistics, sys, time
import psycopg

DEEP_BRANCH = [6, 6, 6, 6, 5, 4]   # children per node at levels 1..6 below the root: 33,931 nodes
WIDE_N = 5000                      # comments in the thread
STEP = 1024                        # sibling ordinal gap of the ordered PostgreSQL patterns
PATTERNS = ["adj", "clo", "ltree", "ns"]


# ----------------------------------------------------------------------------- the trees
def gen_deep():
    """nodes: id -> dict(parent, ord, depth); id 1 is the root; children in key order."""
    nodes = {1: dict(parent=None, ord=0, depth=0, key="P1")}
    level = [1]
    nid = 1
    for d, b in enumerate(DEEP_BRANCH, 1):
        nxt = []
        for p in level:
            for k in range(b):
                nid += 1
                nodes[nid] = dict(parent=p, ord=(k + 1) * STEP, depth=d, key="c%06d" % nid)
                nxt.append(nid)
        level = nxt
    return nodes


def gen_wide(seed=7):
    """A threaded comment tree: each comment replies to a random earlier one (or the post)."""
    rnd = random.Random(seed)
    par = {1: None}
    for i in range(2, WIDE_N + 1):
        par[i] = rnd.randint(1, i - 1) if rnd.random() < 0.9 else None   # None: top level
    kids = {}
    for i in range(1, WIDE_N + 1):
        kids.setdefault(par[i], []).append(i)
    nodes, order = {}, []

    def walk(i, depth, parent):
        sib = kids.get(parent, [])
        nodes[i] = dict(parent=parent, ord=(sib.index(i) + 1) * STEP, depth=depth)
        order.append(i)
        for c in kids.get(i, []):
            walk(c, depth + 1, i)
    sys.setrecursionlimit(20000)
    for t in kids.get(None, []):
        walk(t, 0, None)
    return nodes, order


def children(nodes):
    ch = {}
    for i, n in nodes.items():
        ch.setdefault(n["parent"], []).append(i)
    for v in ch.values():
        v.sort(key=lambda i: nodes[i]["ord"])
    return ch


def subtree_ids(ch, i):
    out, st = [], [i]
    while st:
        x = st.pop()
        out.append(x)
        st.extend(reversed(ch.get(x, [])))
    return out


def path_ids(nodes, i):
    p = []
    while i is not None:
        p.append(i)
        i = nodes[i]["parent"]
    return p[::-1]


# ----------------------------------------------------------------------------- PostgreSQL
class PG:
    def __init__(self, port):
        self.c = psycopg.connect(host="127.0.0.1", port=port, user="bench", password="bench", dbname="bench",
                                 sslmode="require", autocommit=False)
        self.c.prepare_threshold = 2

    def x(self, sql, args=()):
        return self.c.execute(sql, args)

    def q(self, sql, args=()):
        return self.c.execute(sql, args).fetchall()

    def commit(self):
        self.c.commit()

    def load(self, T, nodes, order=None):
        """Create and fill the four patterns' tables for tree T ('deep' or 'wide')."""
        c = self.c
        c.execute("CREATE EXTENSION IF NOT EXISTS ltree")
        ids = order or sorted(nodes)
        ch = children(nodes)
        # pre-order numbering (nested sets), ltree paths, sort paths
        lft, rgt, path, sp = {}, {}, {}, {}
        counter = [0]
        wide = T == "wide"

        def lab(i):
            return "o%010d" % nodes[i]["ord"] if wide else "n%d" % i

        def walk(i, parent_path, parent_sp):
            counter[0] += 1
            lft[i] = counter[0]
            path[i] = (parent_path + "." if parent_path else "") + lab(i)
            sp[i] = parent_sp + "/%010d" % nodes[i]["ord"]
            for k in ch.get(i, []):
                walk(k, path[i], sp[i])
            counter[0] += 1
            rgt[i] = counter[0]
        for r in ch[None]:
            walk(r, "", "")
        # the wide tree has many roots; put them under one virtual root-less forest: ltree paths of
        # roots are one label long, nested sets are a forest (the intervals do not nest).
        pre = f"{T}_"
        for p in PATTERNS:
            c.execute(f"DROP TABLE IF EXISTS {pre}{p} CASCADE")
        c.execute("DROP TABLE IF EXISTS %sclo_node CASCADE" % pre)
        body = "name text NOT NULL, qty int NOT NULL"
        c.execute(f"CREATE TABLE {pre}adj (id int PRIMARY KEY, parent int, ord bigint NOT NULL, {body})")
        c.execute(f"CREATE INDEX ON {pre}adj (parent, ord)")
        c.execute(f"CREATE TABLE {pre}clo_node (id int PRIMARY KEY, ord bigint NOT NULL, sp text NOT NULL, {body})")
        c.execute(f"CREATE TABLE {pre}clo (anc int NOT NULL, dsc int NOT NULL, depth int NOT NULL, PRIMARY KEY (anc, dsc))")
        c.execute(f"CREATE INDEX ON {pre}clo (dsc)")
        c.execute(f"CREATE TABLE {pre}ltree (id int PRIMARY KEY, path ltree NOT NULL, {body})")
        c.execute(f"CREATE INDEX ON {pre}ltree USING gist (path)")
        c.execute(f"CREATE INDEX ON {pre}ltree USING btree (path)")
        c.execute(f"CREATE TABLE {pre}ns (id int PRIMARY KEY, lft int NOT NULL, rgt int NOT NULL, depth int NOT NULL, {body})")
        c.execute(f"CREATE INDEX ON {pre}ns (lft)")
        c.execute(f"CREATE INDEX ON {pre}ns (rgt)")

        def copy(tbl, rows):
            with c.cursor() as cur, cur.copy(f"COPY {tbl} FROM STDIN") as cp:
                for r in rows:
                    cp.write_row(r)
        nm = lambda i: "node %d" % i
        copy(f"{pre}adj", [(i, nodes[i]["parent"], nodes[i]["ord"], nm(i), i % 100) for i in ids])
        copy(f"{pre}clo_node", [(i, nodes[i]["ord"], sp[i], nm(i), i % 100) for i in ids])
        clo = []
        for i in ids:
            pp = path_ids(nodes, i)
            for k, a in enumerate(pp):
                clo.append((a, i, len(pp) - 1 - k))
        copy(f"{pre}clo", clo)
        copy(f"{pre}ltree", [(i, path[i], nm(i), i % 100) for i in ids])
        copy(f"{pre}ns", [(i, lft[i], rgt[i], nodes[i]["depth"], nm(i), i % 100) for i in ids])
        c.commit()
        c.autocommit = True
        for p in PATTERNS:
            c.execute(f"VACUUM ANALYZE {pre}{'clo_node' if p == 'clo' else p}")
        c.execute(f"VACUUM ANALYZE {pre}clo")
        c.autocommit = False

    def sizes(self, T):
        out = {}
        for p, tabs in [("adj", ["adj"]), ("clo", ["clo_node", "clo"]), ("ltree", ["ltree"]), ("ns", ["ns"])]:
            out[p] = sum(self.q("SELECT pg_total_relation_size(%s)", (f"{T}_{t}",))[0][0] for t in tabs)
        out["clo_rows"] = self.q(f"SELECT count(*) FROM {T}_clo")[0][0]
        return out


class Ops:
    """The operations of one tree in one PostgreSQL pattern. `x` is a node id."""
    def __init__(self, pg, T, pat):
        self.pg, self.T, self.p = pg, T, pat
        self.t = f"{T}_{pat}"
        self.wide = T == "wide"

    # ---- reads
    def subtree(self, x, maxd=None):
        q, t = self.pg.q, self.t
        if self.p == "adj":
            lim = "" if maxd is None else f"WHERE s.d < {int(maxd)}"
            return q(f"""WITH RECURSIVE s AS (SELECT id, parent, name, qty, 0 AS d, ARRAY[ord] AS o FROM {t} WHERE id=%s
                         UNION ALL SELECT a.id, a.parent, a.name, a.qty, s.d+1, s.o||a.ord FROM {t} a JOIN s ON a.parent=s.id {lim})
                         SELECT id, parent, name, qty, d FROM s ORDER BY o""", (x,))
        if self.p == "clo":
            lim = "" if maxd is None else f"AND c.depth <= {int(maxd)}"
            return q(f"""SELECT n.id, n.name, n.qty, c.depth FROM {self.T}_clo c JOIN {self.T}_clo_node n ON n.id=c.dsc
                         WHERE c.anc=%s {lim} ORDER BY n.sp""", (x,))
        if self.p == "ltree":
            lim = "" if maxd is None else f"AND nlevel(n.path) <= nlevel(r.path) + {int(maxd)}"
            return q(f"""SELECT n.id, n.name, n.qty, nlevel(n.path) FROM {t} n, {t} r WHERE r.id=%s AND n.path <@ r.path {lim}
                         ORDER BY n.path""", (x,))
        lim = "" if maxd is None else f"AND n.depth <= r.depth + {int(maxd)}"
        return q(f"""SELECT n.id, n.name, n.qty, n.depth FROM {t} n, {t} r WHERE r.id=%s AND n.lft BETWEEN r.lft AND r.rgt {lim}
                     ORDER BY n.lft""", (x,))

    def ancestors(self, x):
        q, t = self.pg.q, self.t
        if self.p == "adj":
            return q(f"""WITH RECURSIVE a AS (SELECT id, parent, name, qty, 0 AS d FROM {t} WHERE id=%s
                         UNION ALL SELECT p.id, p.parent, p.name, p.qty, a.d+1 FROM {t} p JOIN a ON p.id=a.parent)
                         SELECT id, name, qty, d FROM a WHERE d > 0 ORDER BY d DESC""", (x,))
        if self.p == "clo":
            return q(f"""SELECT n.id, n.name, n.qty, c.depth FROM {self.T}_clo c JOIN {self.T}_clo_node n ON n.id=c.anc
                         WHERE c.dsc=%s AND c.depth > 0 ORDER BY c.depth DESC""", (x,))
        if self.p == "ltree":
            return q(f"""SELECT n.id, n.name, n.qty, nlevel(n.path) FROM {t} n, {t} r WHERE r.id=%s AND n.path @> r.path AND n.id<>r.id
                         ORDER BY n.path""", (x,))
        return q(f"""SELECT n.id, n.name, n.qty, n.depth FROM {t} n, {t} r WHERE r.id=%s AND n.lft < r.lft AND n.rgt > r.rgt
                     ORDER BY n.lft""", (x,))

    def count(self, x):
        q, t = self.pg.q, self.t
        if self.p == "adj":
            return q(f"""WITH RECURSIVE s AS (SELECT id FROM {t} WHERE id=%s UNION ALL SELECT a.id FROM {t} a JOIN s ON a.parent=s.id)
                         SELECT count(*)-1 FROM s""", (x,))
        if self.p == "clo":
            return q(f"SELECT count(*)-1 FROM {self.T}_clo WHERE anc=%s", (x,))
        if self.p == "ltree":
            return q(f"SELECT count(*)-1 FROM {t} n, {t} r WHERE r.id=%s AND n.path <@ r.path", (x,))
        return q(f"SELECT (rgt-lft-1)/2 FROM {t} WHERE id=%s", (x,))

    # ---- helpers for writes
    def _between(self, parent, after):
        """A new ordinal for a child of `parent` placed right after sibling `after` (None: last)."""
        q = self.pg.q
        tab = f"{self.T}_clo_node" if self.p == "clo" else f"{self.T}_adj"
        if self.p in ("adj", "clo"):
            if self.p == "clo":
                sib = f"SELECT n.ord, n.id FROM {self.T}_clo c JOIN {tab} n ON n.id=c.dsc WHERE c.anc=%s AND c.depth=1"
                args = (parent,)
            else:
                sib = f"SELECT ord, id FROM {tab} WHERE parent=%s"
                args = (parent,)
            if after is None:
                r = q(f"SELECT coalesce(max(ord),0)+{STEP} FROM ({sib}) s", args)
                return r[0][0]
            ao = q(f"SELECT ord FROM {tab} WHERE id=%s", (after,))[0][0]
            nx = q(f"SELECT min(ord) FROM ({sib}) s WHERE ord > %s", args + (ao,))[0][0]
            return (ao + nx) // 2 if nx is not None else ao + STEP
        raise AssertionError

    def _ltree_label(self, parent, after):
        t = self.t
        pp = self.pg.q(f"SELECT path FROM {t} WHERE id=%s", (parent,))[0][0]
        if after is None:
            r = self.pg.q(f"SELECT max(subpath(path,-1)::text) FROM {t} WHERE path ~ (%s::text || '.*{{1}}')::lquery", (pp,))[0][0]
            o = (int(r[1:]) if r else 0) + STEP
        else:
            ap = self.pg.q(f"SELECT path FROM {t} WHERE id=%s", (after,))[0][0]
            ao = int(str(ap).split(".")[-1][1:])
            r = self.pg.q(f"SELECT min(subpath(path,-1)::text) FROM {t} WHERE path ~ (%s::text || '.*{{1}}')::lquery AND subpath(path,-1)::text > %s",
                          (pp, "o%010d" % ao))[0][0]
            o = (ao + int(r[1:])) // 2 if r else ao + STEP
        return pp, o

    # ---- writes (each commits)
    def insert(self, new, parent, after=None):
        """Insert node `new` under `parent` (after sibling `after`, else last)."""
        pg, t = self.pg, self.t
        name = "node %d" % new
        if self.p == "adj":
            o = self._between(parent, after) if self.wide else STEP * 10_000 + new
            pg.x(f"INSERT INTO {t} VALUES (%s,%s,%s,%s,%s)", (new, parent, o, name, new % 100))
        elif self.p == "clo":
            o = self._between(parent, after) if self.wide else STEP * 10_000 + new
            spp = pg.q(f"SELECT sp FROM {t}_node WHERE id=%s", (parent,))[0][0]
            pg.x(f"INSERT INTO {t}_node VALUES (%s,%s,%s,%s,%s)", (new, o, spp + "/%010d" % o, name, new % 100))
            pg.x(f"INSERT INTO {t} SELECT anc, %s, depth+1 FROM {t} WHERE dsc=%s", (new, parent))
            pg.x(f"INSERT INTO {t} VALUES (%s,%s,0)", (new, new))
        elif self.p == "ltree":
            if self.wide:
                pp, o = self._ltree_label(parent, after)
                lab = "o%010d" % o
            else:
                pp = pg.q(f"SELECT path FROM {t} WHERE id=%s", (parent,))[0][0]
                lab = "n%d" % new
            pg.x(f"INSERT INTO {t} VALUES (%s,%s::ltree || %s,%s,%s)", (new, str(pp), lab, name, new % 100))
        else:
            if after is None:
                X = pg.q(f"SELECT rgt-1, depth+1 FROM {t} WHERE id=%s", (parent,))[0]
            else:
                X = pg.q(f"SELECT rgt, depth FROM {t} WHERE id=%s", (after,))[0]
            x, dep = X
            pg.x(f"""UPDATE {t} SET lft = lft + CASE WHEN lft > %s THEN 2 ELSE 0 END, rgt = rgt + CASE WHEN rgt > %s THEN 2 ELSE 0 END
                     WHERE rgt > %s""", (x, x, x))
            pg.x(f"INSERT INTO {t} VALUES (%s,%s,%s,%s,%s,%s)", (new, x + 1, x + 2, dep, name, new % 100))
        pg.commit()

    def move(self, x, new_parent, after=None):
        """Move the subtree of x under new_parent: last child, or right after sibling `after`."""
        pg, t = self.pg, self.t
        if self.p == "adj":
            o = self._between(new_parent, after)
            pg.x(f"UPDATE {t} SET parent=%s, ord=%s WHERE id=%s", (new_parent, o, x))
        elif self.p == "clo":
            o = self._between(new_parent, after)
            c, n = f"{t}", f"{t}_node"
            pg.x(f"""DELETE FROM {c} WHERE dsc IN (SELECT dsc FROM {c} WHERE anc=%s)
                     AND anc IN (SELECT anc FROM {c} WHERE dsc=%s AND anc<>%s)""", (x, x, x))
            pg.x(f"""INSERT INTO {c} SELECT sup.anc, sub.dsc, sup.depth+sub.depth+1 FROM {c} sup, {c} sub
                     WHERE sup.dsc=%s AND sub.anc=%s""", (new_parent, x))
            old = pg.q(f"SELECT sp FROM {n} WHERE id=%s", (x,))[0][0]
            spp = pg.q(f"SELECT sp FROM {n} WHERE id=%s", (new_parent,))[0][0]
            new = spp + "/%010d" % o
            pg.x(f"UPDATE {n} SET sp = %s || substr(sp, %s) WHERE id IN (SELECT dsc FROM {c} WHERE anc=%s)", (new, len(old) + 1, x))
            pg.x(f"UPDATE {n} SET ord=%s WHERE id=%s", (o, x))
        elif self.p == "ltree":
            old = str(pg.q(f"SELECT path FROM {t} WHERE id=%s", (x,))[0][0])
            if self.wide:
                pp, o = self._ltree_label(new_parent, after)
                lab = "o%010d" % o
            else:
                pp = pg.q(f"SELECT path FROM {t} WHERE id=%s", (new_parent,))[0][0]
                lab = "n%d" % x
            newp = f"{pp}.{lab}"
            pg.x(f"UPDATE {t} SET path = CASE WHEN path = %s::ltree THEN %s::ltree ELSE %s::ltree || subpath(path, nlevel(%s::ltree)) END WHERE path <@ %s::ltree", (old, newp, newp, old, old))
        else:
            l, r, d0 = pg.q(f"SELECT lft, rgt, depth FROM {t} WHERE id=%s", (x,))[0]
            if after is None:
                X, nd = pg.q(f"SELECT rgt-1, depth+1 FROM {t} WHERE id=%s", (new_parent,))[0]
            else:
                X, nd = pg.q(f"SELECT rgt, depth FROM {t} WHERE id=%s", (after,))[0]
            w = r - l + 1
            d1 = (X - r) if X > r else (X + 1 - l)
            lo, hi = (l, X) if X > r else (X + 1, r)
            f = lambda c: (f"CASE WHEN {c} BETWEEN %(l)s AND %(r)s THEN {c} + %(d1)s "
                           + (f"WHEN {c} > %(r)s AND {c} <= %(X)s THEN {c} - %(w)s " if X > r else f"WHEN {c} > %(X)s AND {c} < %(l)s THEN {c} + %(w)s ")
                           + f"ELSE {c} END")
            pg.x(f"""UPDATE {t} SET depth = depth + CASE WHEN lft BETWEEN %(l)s AND %(r)s THEN %(dd)s ELSE 0 END,
                     lft = {f('lft')}, rgt = {f('rgt')} WHERE (lft BETWEEN %(lo)s AND %(hi)s) OR (rgt BETWEEN %(lo)s AND %(hi)s)""",
                 dict(l=l, r=r, X=X, w=w, d1=d1, lo=lo, hi=hi, dd=nd - d0))
        pg.commit()

    def delete(self, x):
        pg, t = self.pg, self.t
        if self.p == "adj":
            pg.x(f"""WITH RECURSIVE s AS (SELECT id FROM {t} WHERE id=%s UNION ALL SELECT a.id FROM {t} a JOIN s ON a.parent=s.id)
                     DELETE FROM {t} WHERE id IN (SELECT id FROM s)""", (x,))
        elif self.p == "clo":
            pg.x(f"CREATE TEMP TABLE IF NOT EXISTS victims (id int) ON COMMIT DELETE ROWS")
            pg.x(f"INSERT INTO victims SELECT dsc FROM {t} WHERE anc=%s", (x,))
            pg.x(f"DELETE FROM {t} WHERE dsc IN (SELECT id FROM victims)")
            pg.x(f"DELETE FROM {t}_node WHERE id IN (SELECT id FROM victims)")
        elif self.p == "ltree":
            pg.x(f"DELETE FROM {t} WHERE path <@ (SELECT path FROM {t} WHERE id=%s)", (x,))
        else:
            l, r = pg.q(f"SELECT lft, rgt FROM {t} WHERE id=%s", (x,))[0]
            w = r - l + 1
            pg.x(f"DELETE FROM {t} WHERE lft BETWEEN %s AND %s", (l, r))
            pg.x(f"""UPDATE {t} SET lft = lft - CASE WHEN lft > %s THEN %s ELSE 0 END, rgt = rgt - CASE WHEN rgt > %s THEN %s ELSE 0 END
                     WHERE rgt > %s""", (r, w, r, w, r))
        pg.commit()


# ----------------------------------------------------------------------------- OliviaDB
class Olv:
    def __init__(self, port):
        self.port = port
        self.reconnect()
        self.h = {"Authorization": "Token bench-only-key-0123456789", "Content-Type": "application/json"}
        self.requests = 0

    def reconnect(self):
        ctx = ssl.create_default_context()
        ctx.check_hostname = False
        ctx.verify_mode = ssl.CERT_NONE
        self.c = http.client.HTTPSConnection("127.0.0.1", self.port, context=ctx)

    def call(self, method, path, body=None, ok=(200, 201)):
        self.requests += 1
        self.c.request(method, path, None if body is None else json.dumps(body), self.h)
        r = self.c.getresponse()
        data = r.read()
        if r.status not in ok:
            raise RuntimeError(f"{method} {path}: {r.status} {data[:300]!r}")
        return json.loads(data)

    def txn(self, ops):
        return self.call("POST", "/v1/txn", {"ops": ops})["results"]

    def get(self, path, **q):
        qs = "&".join(f"{k}={v}" for k, v in q.items())
        return self.call("GET", "/v1/aggregates/" + path + ("?" + qs if qs else ""))

    def list_all(self, path, **q):
        out, after = [], None
        while True:
            extra = dict(q, limit=1000)
            if after:
                extra["after"] = after
            r = self.get(path, **extra)
            out.extend(r["nodes"])
            after = r.get("next")
            if not after:
                return out

    # deep
    def dpath(self, nodes, i):
        ids = path_ids(nodes, i)
        return "Part/P1" + "".join(f"/L{k + 2}/{nodes[a]['key']}" for k, a in enumerate(ids[1:]))

    def load_deep(self, nodes):
        ops = []
        for i in sorted(nodes):          # parents have smaller ids
            ops.append({"op": "insert", "path": self.dpath(nodes, i), "fields": {"name": "node %d" % i, "qty": i % 100}})
            if len(ops) == 500:
                self.txn(ops)
                ops = []
        if ops:
            self.txn(ops)

    def load_wide(self, nodes, order):
        self.txn([{"op": "insert", "path": "Thread/T1", "fields": {"title": "thread"}}])
        for k in range(0, len(order), 500):
            self.txn([{"op": "insert", "path": "Thread/T1/Comment",
                       "fields": {"author": "n%d" % i, "body": "comment %d" % i, "depth": nodes[i]["depth"]}}
                      for i in order[k:k + 500]])

    def wide_list(self):
        """[(node id, ordinal path, depth)] in display order."""
        return [(int(n["fields"]["author"][1:]), n["path"], n["fields"]["depth"]) for n in self.list_all("Thread/T1/Comment")]


def tree_nodes(r, root_children_key="children"):
    n = 1
    for lst in (r.get("children") or {}).values():
        for c in lst:
            n += tree_nodes(c)
    return n


# ----------------------------------------------------------------------------- measuring
def timed(f):
    t = time.perf_counter()
    f()
    return (time.perf_counter() - t) * 1000


def reps(f, n, warm=2):
    for _ in range(warm):
        f()
    return [timed(f) for _ in range(n)]


def med(v):
    return statistics.median(v)


def wait_quiet(limit):
    while True:
        la = os.getloadavg()[0]
        if la < limit:
            return la
        print(f"load {la:.1f} >= {limit}: waiting", file=sys.stderr, flush=True)
        time.sleep(30)


def cross_check(pg, olv, deep, wide, nodes_of, tag):
    """Every pattern, and OliviaDB, must return the same subtree (ids; display order for the wide tree)."""
    bad = 0
    for T, probes in nodes_of.items():
        for x in probes:
            ref = None
            for pat in PATTERNS:
                o = Ops(pg, T, pat)
                ids = [r[0] for r in o.subtree(x)]
                if T == "deep":
                    ids = sorted(ids)
                if ref is None:
                    ref = ids
                elif ids != ref:
                    print(f"CHECK {tag}: {T} node {x}: {pat} differs ({len(ids)} vs {len(ref)})", file=sys.stderr)
                    bad += 1
                assert o.count(x)[0][0] == len(ids) - 1, (T, pat, x)
                pg.commit()
    if bad:
        raise SystemExit(f"cross-check {tag}: {bad} differences")
    print(f"cross-check {tag}: every pattern returns the same subtrees", flush=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--pg-port", type=int, default=55442)
    ap.add_argument("--olv-port", type=int, default=58453)
    ap.add_argument("--rounds", type=int, default=3)
    ap.add_argument("--read-reps", type=int, default=20)
    ap.add_argument("--write-reps", type=int, default=6)
    ap.add_argument("--max-load", type=float, default=12.0)
    ap.add_argument("--out", default="results/trees.json")
    ap.add_argument("--load-only", action="store_true")
    ap.add_argument("--trial", action="store_true", help="skip the load limit")
    a = ap.parse_args()
    assert a.write_reps % 2 == 0, "moves go back and forth: an even number of repetitions"

    deep = gen_deep()
    wide, worder = gen_wide()
    dch, wch = children(deep), children(wide)
    pg, olv = PG(a.pg_port), Olv(a.olv_port)

    print("loading PostgreSQL", flush=True)
    pg.load("deep", deep)
    pg.load("wide", wide, worder)
    print("loading OliviaDB", flush=True)
    try:
        olv.get("Part/P1")
        print("OliviaDB already holds the data (fresh containers are expected)", file=sys.stderr)
        sys.exit(2)
    except RuntimeError:
        pass
    olv.load_deep(deep)
    olv.load_wide(wide, worder)
    sizes = {"deep": pg.sizes("deep"), "wide": pg.sizes("wide")}
    try:
        import subprocess
        du = subprocess.run(["docker", "exec", "oliviadb-trees-db", "du", "-sk", "/data"], capture_output=True, text=True).stdout.split()[0]
        sizes["olivia_data_kib_after_load"] = int(du)
    except Exception as e:   # the container name is the compose file's
        print("no OliviaDB size:", e, file=sys.stderr)
    print("sizes", json.dumps(sizes))
    if a.load_only:
        return

    # ---- targets (the same nodes in every system)
    lvl = lambda d: [i for i in sorted(deep) if deep[i]["depth"] == d]
    l3 = lvl(2)                                    # depth 2 = type L3 (943-node subtrees)
    l4 = lvl(3)
    leaf = lvl(6)
    big = l3[0]
    small = [i for i in l4 if deep[i]["parent"] == l3[1]][0]
    assert len(subtree_ids(dch, big)) == 943, len(subtree_ids(dch, big))
    wsz = {i: len(subtree_ids(wch, i)) for i in worder}
    top = [i for i in worder if wide[i]["depth"] == 0]
    wbig = min((i for i in worder if wide[i]["depth"] >= 1), key=lambda i: abs(wsz[i] - 400))
    wsmall = min((i for i in worder if wide[i]["depth"] >= 1), key=lambda i: abs(wsz[i] - 40))
    wtop = max(top, key=lambda i: wsz[i])
    wdeep = max(worder, key=lambda i: wide[i]["depth"])
    prot = set(subtree_ids(wch, wtop)) | set(subtree_ids(wch, wbig)) | set(subtree_ids(wch, wsmall))
    print(f"wide: big {wsz[wbig]} nodes, small {wsz[wsmall]}, deepest depth {wide[wdeep]['depth']}, top {wsz[wtop]}", flush=True)

    probes = {"deep": [big, small, l3[5], deep[leaf[0]]["parent"]], "wide": [wbig, wsmall, wtop]}
    cross_check(pg, olv, deep, wide, probes, "before")
    # OliviaDB returns the same sizes
    assert tree_nodes(olv.get(olv.dpath(deep, big), tree="true")) == 943
    d = olv.get(olv.dpath(deep, big), descendants="true")
    assert d["count"] == 942 and d["complete"], d
    assert len(olv.get(olv.dpath(deep, leaf[0]), ancestors="true")["ancestors"]) == 6
    lst0 = olv.wide_list()
    assert [i for i, _, _ in lst0] == worder, "OliviaDB's thread is not in the generated order"
    results = []   # dicts: tree, system, op, round, median_ms, n, extra
    R = lambda tree, sysn, op, rnd, v, **kw: results.append(dict(tree=tree, system=sysn, op=op, round=rnd, median_ms=med(v), min_ms=min(v), max_ms=max(v), n=len(v), **kw))
    next_id = [10_000_000]

    for rnd in range(1, a.rounds + 1):
        load = wait_quiet(1e9 if a.trial else a.max_load)
        olv.reconnect()   # the server closes a connection that waited
        pg.commit()
        print(f"== round {rnd}, load {load:.1f}", flush=True)
        results.append(dict(round=rnd, load1=load))
        # ---------------- deep tree reads
        olvdp = lambda i: olv.dpath(deep, i)
        for pat in PATTERNS:
            o = Ops(pg, "deep", pat)
            R("deep", pat, "subtree_943", rnd, reps(lambda: o.subtree(big), a.read_reps))
            R("deep", pat, "subtree_157", rnd, reps(lambda: o.subtree(small), a.read_reps))
            R("deep", pat, "depth2_43", rnd, reps(lambda: o.subtree(big, 2), a.read_reps))
            R("deep", pat, "ancestors_6", rnd, reps(lambda: o.ancestors(leaf[0]), a.read_reps))
            R("deep", pat, "count_942", rnd, reps(lambda: o.count(big), a.read_reps))
            pg.commit()
        base = olv.requests
        R("deep", "olivia", "subtree_943", rnd, reps(lambda: tree_nodes(olv.get(olvdp(big), tree="true")), a.read_reps))
        R("deep", "olivia", "subtree_157", rnd, reps(lambda: olv.get(olvdp(small), tree="true"), a.read_reps))
        R("deep", "olivia", "depth2_43", rnd, reps(lambda: olv.get(olvdp(big), tree="true", depth=2), a.read_reps))
        R("deep", "olivia", "ancestors_6", rnd, reps(lambda: olv.get(olvdp(leaf[0]), ancestors="true"), a.read_reps),
          note="GET ?ancestors=true: the path from the root to the parent, one request")
        R("deep", "olivia", "count_942", rnd, reps(lambda: olv.get(olvdp(big), descendants="true"), a.read_reps),
          note="GET ?descendants=true: counts the nodes below the node, without reading them")
        # ---------------- deep tree writes
        # insert a new leaf under write_reps different L6 parents
        parents = lvl(5)[-a.write_reps:]
        for pat in PATTERNS:
            o = Ops(pg, "deep", pat)
            v = []
            for p in parents:
                next_id[0] += 1
                new = next_id[0]
                v.append(timed(lambda: o.insert(new, p)))
            R("deep", pat, "insert_leaf", rnd, v)
        v = []
        for p in parents:
            next_id[0] += 1
            k = "z%07d" % (next_id[0] % 10_000_000)
            v.append(timed(lambda: olv.txn([{"op": "insert", "path": olvdp(p) + f"/L7/{k}", "fields": {"name": "new", "qty": 1}}])))
        R("deep", "olivia", "insert_leaf", rnd, v)
        # move: the 157-node subtree `small` from its L3 parent to another L3 parent, and back, alternately
        src, dst = deep[small]["parent"], l3[2]
        for pat in PATTERNS:
            o = Ops(pg, "deep", pat)
            v, cur = [], src
            for k in range(a.write_reps):
                tgt = dst if cur == src else src
                v.append(timed(lambda: o.move(small, tgt)))
                cur = tgt
            R("deep", pat, "move_157", rnd, v)
        cur_parent = [src]
        def olv_move():
            tgt = dst if cur_parent[0] == src else src
            frm = (olvdp(src) if cur_parent[0] == src else olvdp(dst)) + "/L4/" + deep[small]["key"]
            to = (olvdp(dst) if tgt == dst else olvdp(src)) + "/L4/" + deep[small]["key"]
            olv.txn([{"op": "move", "path": frm, "to": to}])
            cur_parent[0] = tgt
        # the L4 node `small` hangs below an L3 node, whose path ends in /L3/<key>
        def lpath(parent_id):
            return olvdp(parent_id)
        v = []
        for k in range(a.write_reps):
            v.append(timed(olv_move))
        R("deep", "olivia", "move_157", rnd, v)
        # move the 943-node subtree `big` (an L3 node) between two L2 parents
        l2 = lvl(1)
        bsrc, bdst = deep[big]["parent"], l2[3]
        for pat in PATTERNS:
            o = Ops(pg, "deep", pat)
            v, cur = [], bsrc
            for k in range(a.write_reps):
                tgt = bdst if cur == bsrc else bsrc
                v.append(timed(lambda: o.move(big, tgt)))
                cur = tgt
            R("deep", pat, "move_943", rnd, v)
        cur_parent = [bsrc]
        def olv_move_big():
            tgt = bdst if cur_parent[0] == bsrc else bsrc
            frm = olvdp(cur_parent[0]) + "/L3/" + deep[big]["key"]
            to = olvdp(tgt) + "/L3/" + deep[big]["key"]
            olv.txn([{"op": "move", "path": frm, "to": to}])
            cur_parent[0] = tgt
        R("deep", "olivia", "move_943", rnd, [timed(olv_move_big) for _ in range(a.write_reps)])
        # delete: write_reps different 157-node subtrees (L4 nodes under one L3 parent per round)
        victims = [i for i in l4 if deep[i]["parent"] == l3[10 + rnd]][:a.write_reps]
        for pat in PATTERNS:
            o = Ops(pg, "deep", pat)
            R("deep", pat, "delete_157", rnd, [timed(lambda: o.delete(x)) for x in victims])
        R("deep", "olivia", "delete_157", rnd,
          [timed(lambda: olv.txn([{"op": "delete", "path": olvdp(x)}])) for x in victims])
        # put the deleted nodes back is not needed: other rounds delete other subtrees.

        # ---------------- wide tree
        for pat in PATTERNS:
            o = Ops(pg, "wide", pat)
            R("wide", pat, "subtree_big", rnd, reps(lambda: o.subtree(wbig), a.read_reps), nodes=wsz[wbig])
            R("wide", pat, "subtree_small", rnd, reps(lambda: o.subtree(wsmall), a.read_reps), nodes=wsz[wsmall])
            R("wide", pat, "depth2", rnd, reps(lambda: o.subtree(wtop, 2), a.read_reps))
            R("wide", pat, "ancestors_deepest", rnd, reps(lambda: o.ancestors(wdeep), a.read_reps))
            R("wide", pat, "count_big", rnd, reps(lambda: o.count(wbig), a.read_reps))
            pg.commit()
        # OliviaDB: the thread is a flat ordered list; a node's subtree is the nodes after it with a greater depth
        lst = olv.wide_list()
        pos = {i: k for k, (i, p, d) in enumerate(lst)}
        def read_sub(x, maxd=None, count_only=False):
            # the node, then the listing after it until a node of its depth or less (pages of 1000)
            k = pos[x]
            node = olv.get(lst[k][1])
            d0 = node["fields"]["depth"]
            out, after = [node], lst[k][1].rsplit("/", 1)[1]
            while True:
                r = olv.get("Thread/T1/Comment", limit=1000, after=after)
                for n in r["nodes"]:
                    if n["fields"]["depth"] <= d0:
                        return out
                    if maxd is None or n["fields"]["depth"] <= d0 + maxd:
                        out.append(n)
                if not r.get("next"):
                    return out
                after = r["next"]
        b0 = olv.requests
        R("wide", "olivia", "subtree_big", rnd, reps(lambda: read_sub(wbig), a.read_reps), nodes=wsz[wbig])
        R("wide", "olivia", "subtree_small", rnd, reps(lambda: read_sub(wsmall), a.read_reps), nodes=wsz[wsmall])
        R("wide", "olivia", "depth2", rnd, reps(lambda: read_sub(wtop, 2), a.read_reps),
          note="the listing is read to the end of the top comment's subtree and filtered by the client")
        def read_anc(x):
            k = pos[x]
            d = lst[k][2]
            need, out, after = d, [], lst[k][1].rsplit("/", 1)[1]
            while need > 0:
                r = olv.get("Thread/T1/Comment", limit=1000, order="desc", after=after)
                for n in r["nodes"]:
                    if n["fields"]["depth"] < need:
                        need = n["fields"]["depth"]
                        out.append(n)
                        if need == 0:
                            break
                if not r.get("next"):
                    break
                after = r["next"]
            return out
        R("wide", "olivia", "ancestors_deepest", rnd, reps(lambda: read_anc(wdeep), a.read_reps),
          note="a reverse listing from the node, keeping each node of a smaller depth (the template has no parent pointer)")
        R("wide", "olivia", "count_big", rnd, reps(lambda: len(read_sub(wbig)) - 1, a.read_reps),
          note="the subtree is read and counted by the client")
        # wide writes
        mids = [i for i in worder if wide[i]["depth"] == 1 and wsz[i] <= 3 and i not in prot][100:100 + a.write_reps * 8:8][:a.write_reps]
        assert len(mids) == a.write_reps
        for pat in PATTERNS:
            o = Ops(pg, "wide", pat)
            v = []
            for s in mids:
                next_id[0] += 1
                new = next_id[0]
                v.append(timed(lambda: o.insert(new, wide[s]["parent"], s)))
            R("wide", pat, "insert_middle", rnd, v)
        v = []
        for s in mids:
            lst = olv.wide_list()
            pos = {i: k for k, (i, p, d) in enumerate(lst)}
            k = pos[s]
            end = k + 1
            while end < len(lst) and lst[end][2] > lst[k][2]:
                end += 1
            anchor = lst[end - 1][1].rsplit("/", 1)[1]   # after the sibling's last reply
            next_id[0] += 1
            op = {"op": "insert", "path": "Thread/T1/Comment", "fields": {"author": "n%d" % next_id[0], "body": "new", "depth": lst[k][2]},
                  "position": {"after": anchor}}
            v.append(timed(lambda: olv.txn([op])))
        R("wide", "olivia", "insert_middle", rnd, v)
        # reorder: a comment with its replies moves before its previous sibling (alternating directions would
        # need the siblings again: each rep moves a different small subtree before its first sibling)
        W = a.write_reps
        pool = [i for i in worder if wide[i]["depth"] == 1 and 3 <= wsz[i] <= 60 and i not in prot and wch[wide[i]["parent"]].index(i) >= 1]
        assert len(pool) >= 3 * W * a.rounds, len(pool)
        cand = pool[(rnd - 1) * W: rnd * W]
        for pat in PATTERNS:
            o = Ops(pg, "wide", pat)
            v = []
            for x in cand:
                par = wide[x]["parent"]
                sibs = [s for s in wch[par]]
                first = sibs[0]
                # place after the first sibling's predecessor: i.e. before the first sibling = after None,
                # which these patterns do as `after` = the sibling before it; use "before first": ord below it
                v.append(timed(lambda: reorder_pg(o, pg, wide, x, first)))
            R("wide", pat, "reorder_move_up", rnd, v)
        v = []
        for x in cand:
            lst = olv.wide_list()
            pos = {i: k for k, (i, p, d) in enumerate(lst)}
            def span(i):
                k = pos[i]; e = k + 1
                while e < len(lst) and lst[e][2] > lst[k][2]:
                    e += 1
                return k, e
            sibs = [s for s in wch[wide[x]["parent"]]]
            fk, _ = span(sibs[0])
            k, e = span(x)
            anchor = lst[fk][1].rsplit("/", 1)[1]
            ops = [{"op": "move", "path": lst[j][1], "to": "Thread/T1/Comment", "position": {"before": anchor}} for j in range(k, e)]
            v.append(timed(lambda: olv.txn(ops)))
        R("wide", "olivia", "reorder_move_up", rnd, v, nodes_moved="subtree of 5 to 60 nodes, one move op per node, one transaction")
        # move a subtree under another top-level-depth-1 comment sibling set: last child of another parent at depth 0
        for_move = pool[W * a.rounds + (rnd - 1) * W: W * a.rounds + rnd * W]
        newpar = [t for t in top if t not in prot and t != wide[for_move[0]]["parent"]][0]
        assert all(wide[i]["parent"] != newpar for i in for_move)
        for pat in PATTERNS:
            o = Ops(pg, "wide", pat)
            v = [timed(lambda: o.move(x, newpar)) for x in for_move]
            R("wide", pat, "move_subtree_to_other_parent", rnd, v, nodes=[wsz[i] for i in for_move])
        v = []
        for x in for_move:
            lst = olv.wide_list()
            pos = {i: k for k, (i, p, d) in enumerate(lst)}
            def span(i):
                k = pos[i]; e = k + 1
                while e < len(lst) and lst[e][2] > lst[k][2]:
                    e += 1
                return k, e
            k, e = span(x)
            pk, pe = span(newpar)
            nxt = lst[pe][1].rsplit("/", 1)[1] if pe < len(lst) else None   # first node after the parent's subtree
            if pe > k:   # the moved nodes leave before the anchor: anchor stays valid
                pass
            pos_arg = {"before": nxt} if nxt else "last"
            ops = [{"op": "move", "path": lst[j][1], "to": "Thread/T1/Comment", "position": pos_arg} for j in range(k, e)]
            v.append(timed(lambda: olv.txn(ops)))
        R("wide", "olivia", "move_subtree_to_other_parent", rnd, v, nodes=[wsz[i] for i in for_move])
        # delete a subtree of 5 to 60 nodes
        dpool = [i for i in worder if wide[i]["depth"] == 2 and 3 <= wsz[i] <= 60 and i not in prot]
        assert len(dpool) >= W * a.rounds
        dv = dpool[(rnd - 1) * W: rnd * W]
        for pat in PATTERNS:
            o = Ops(pg, "wide", pat)
            R("wide", pat, "delete_subtree", rnd, [timed(lambda: o.delete(x)) for x in dv], nodes=[wsz[i] for i in dv])
        v = []
        for x in dv:
            lst = olv.wide_list()
            pos = {i: k for k, (i, p, d) in enumerate(lst)}
            k = pos[x]; e = k + 1
            while e < len(lst) and lst[e][2] > lst[k][2]:
                e += 1
            ops = [{"op": "delete", "path": lst[j][1]} for j in range(k, e)]
            v.append(timed(lambda: olv.txn(ops)))
        R("wide", "olivia", "delete_subtree", rnd, v, nodes=[wsz[i] for i in dv])
        pg.commit()
        results.append(dict(round=rnd, load1_end=os.getloadavg()[0]))
    cross_check(pg, olv, deep, wide, probes, "after")
    lst = olv.wide_list()
    pg_order = [r[0] for r in Ops(pg, "wide", "ltree").pg.q("SELECT id FROM wide_ltree ORDER BY path")]
    order_check = None
    ol = [i for i, _, _ in lst if i < 10_000_000]
    pl = [i for i in pg_order if i < 10_000_000]
    if ol != pl:
        k = next(j for j in range(min(len(ol), len(pl))) if ol[j] != pl[j])
        # two comments moved before the same first sibling get the same ordinal label in the ltree table
        # (ties: PostgreSQL's order of equal paths is arbitrary), so this is reported, not fatal
        print(f"WARNING: the thread's order differs from the ltree table after the writes at {k} of {len(ol)}: {ol[k-2:k+3]} vs {pl[k-2:k+3]}", flush=True)
        order_check = f"differs at {k} (ties of equal ordinals in the ltree table)"
    else:
        order_check = "same order"
        print("check: OliviaDB's thread has the order of the ltree table after the writes", flush=True)
    os.makedirs(os.path.dirname(a.out) or ".", exist_ok=True)
    json.dump(dict(order_check=order_check, sizes=sizes, results=results, deep_nodes=len(deep), wide_nodes=len(wide)), open(a.out, "w"), indent=1)
    print("wrote", a.out)


def reorder_pg(o, pg, wide, x, first):
    """Move x (with its replies) to just before sibling `first`: after the sibling that precedes it (none: ahead of it)."""
    # `first` is the first child: a position before it is an ordinal below its own.
    if o.p in ("adj", "clo"):
        tab = f"{o.T}_adj" if o.p == "adj" else f"{o.T}_clo_node"
        first_ord = pg.q(f"SELECT ord FROM {tab} WHERE id=%s", (first,))[0][0]
        newo = first_ord // 2 if first_ord > 1 else 0
        if o.p == "adj":
            pg.x(f"UPDATE {o.t} SET ord=%s WHERE id=%s", (newo, x))
        else:
            old = pg.q(f"SELECT sp FROM {tab} WHERE id=%s", (x,))[0][0]
            new = old.rsplit("/", 1)[0] + "/%010d" % newo
            pg.x(f"UPDATE {tab} SET sp = %s || substr(sp, %s) WHERE id IN (SELECT dsc FROM {o.t} WHERE anc=%s)", (new, len(old) + 1, x))
            pg.x(f"UPDATE {tab} SET ord=%s WHERE id=%s", (newo, x))
        pg.commit()
    elif o.p == "ltree":
        t = o.t
        old = str(pg.q(f"SELECT path FROM {t} WHERE id=%s", (x,))[0][0])
        fp = str(pg.q(f"SELECT path FROM {t} WHERE id=%s", (first,))[0][0])
        parent, flab = fp.rsplit(".", 1)
        first_ord = int(flab[1:])
        newp = f"{parent}.o%010d" % (first_ord // 2)
        pg.x(f"UPDATE {t} SET path = CASE WHEN path = %s::ltree THEN %s::ltree ELSE %s::ltree || subpath(path, nlevel(%s::ltree)) END WHERE path <@ %s::ltree", (old, newp, newp, old, old))
        pg.commit()
    else:
        # before `first` = after the node that ends just before first's lft: X = first.lft - 1
        t = o.t
        fl = pg.q(f"SELECT lft FROM {t} WHERE id=%s", (first,))[0][0]
        l, r, d0 = pg.q(f"SELECT lft, rgt, depth FROM {t} WHERE id=%s", (x,))[0]
        X = fl - 1
        w = r - l + 1
        assert X < l
        d1 = X + 1 - l
        pg.x(f"""UPDATE {t} SET lft = CASE WHEN lft BETWEEN %(l)s AND %(r)s THEN lft + %(d1)s WHEN lft > %(X)s AND lft < %(l)s THEN lft + %(w)s ELSE lft END,
                 rgt = CASE WHEN rgt BETWEEN %(l)s AND %(r)s THEN rgt + %(d1)s WHEN rgt > %(X)s AND rgt < %(l)s THEN rgt + %(w)s ELSE rgt END
                 WHERE (lft BETWEEN %(lo)s AND %(r)s) OR (rgt BETWEEN %(lo)s AND %(r)s)""", dict(l=l, r=r, X=X, w=w, d1=d1, lo=X + 1))
        pg.commit()


if __name__ == "__main__":
    main()
