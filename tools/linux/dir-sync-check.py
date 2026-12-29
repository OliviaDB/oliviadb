#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""A new file or directory is durable only when its directory is synced too (fsync(2), the note on
directories). Trace the built binaries with strace and check the paths of OliviaDB/oliviadb#868 that
use the operating system's file system directly (the storage engine's are tested with the simulator,
oliviadb-core tests/dir_sync.rs): `bulk export --out NEW`, `bulk convert --out FILE`,
`pitr ship --out NEW`, the server's clean-shutdown marker and its master key.

For backup, restore, the point-in-time archive and recovery, the server's key files and the change-capture
file and its position (OliviaDB/oliviadb#881) one rule is checked on everything a command leaves behind: a
file it created or wrote is synced after the last write, and a name it created (a file, a directory, a
rename, a link) is followed by a sync of the directory that holds it.

usage: dir-sync-check.py BINDIR     (Linux, strace; BINDIR holds oliviadb and oliviadb-server)
"""

import hashlib
import json
import os
from pathlib import Path
import re
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request

BIN = Path(sys.argv[1]).resolve()
KEY = "dir-sync-check-key"
SCHEMA = """schema shelf version 1
aggregate Book {
  key id: string(6)
  1 title: string(30)
}
profile ops for service "operator" {
  list Book
  get Book/{id}
  insert Book
  consistency strong, as_of allowed
  txn scope cross max 256 records on (Book)
}
"""
CONFIG = {"listen": "127.0.0.1:0", "native_socket": "bulk.sock", "dir": "data", "schema": "shelf.olv",
          "api_keys": [{"sha256": hashlib.sha256(KEY.encode()).hexdigest(), "tenant": "test",
                        "principal": "operator", "scopes": ["admin", "read", "write"]}]}
DBD = """  DBD    NAME=PARTDB,ACCESS=HIDAM
  DATASET DD1=PARTDD,DEVICE=3390
  SEGM   NAME=PART,PARENT=0,BYTES=10
  FIELD  NAME=(PARTNO,SEQ,U),BYTES=4,START=1
  DBDGEN
"""
TRACE = ["strace", "-f", "-y", "-qq", "-e", "trace=fsync,fdatasync,mkdir,mkdirat,unlink,unlinkat"]


def run(args, stdin=None, trace=None):
    cmd = ([*TRACE, "-o", trace] if trace else []) + [str(BIN / args[0]), *args[1:]]
    r = subprocess.run(cmd, input=stdin, capture_output=True, text=True, timeout=120)
    if r.returncode:
        sys.exit(f"{' '.join(args)}: exit {r.returncode}\n{r.stdout}{r.stderr}")
    return r.stdout


class Server:
    def __init__(self, trace, traced=None):
        Path("server.pid").unlink(missing_ok=True)
        # The shell names the process that becomes the server: signals go to it, not to strace.
        self.p = subprocess.Popen([*(traced or TRACE), "-o", trace, "sh", "-c", 'echo $$ > server.pid; exec "$0" --config config.json',
                                   str(BIN / "oliviadb-server")], stdout=subprocess.DEVNULL, stderr=open("server.log", "a"))
        for _ in range(600):
            if Path("bulk.sock").is_socket():
                return
            time.sleep(0.1)
        sys.exit("the server did not start\n" + Path("server.log").read_text())

    def stop(self):
        os.kill(int(Path("server.pid").read_text()), signal.SIGTERM)
        self.p.wait(timeout=120)
        Path("bulk.sock").unlink(missing_ok=True)


ALL = ["strace", "-f", "-y", "-qq", "-s", "0", "-e",
       "trace=openat,creat,write,pwrite64,writev,pwritev,copy_file_range,sendfile,ftruncate,fsync,fdatasync,"
       "rename,renameat,renameat2,mkdir,mkdirat,link,linkat"]
# The same with the removals, for the server start that takes the clean-shutdown marker away.
STOP = [*ALL[:-1], ALL[-1] + ",unlink,unlinkat"]
failures = []


def calls(trace):
    """The successful calls of a trace; a call cut in two by another thread is joined at its end."""
    cut = {}
    for line in Path(trace).read_text(errors="replace").splitlines():
        m = re.match(r"(\d+)\s+(.*)", line)
        pid, rest = (m.group(1), m.group(2)) if m else ("", line)
        if rest.endswith("<unfinished ...>"):
            cut[pid] = rest[: -len("<unfinished ...>")]
            continue
        r = re.match(r"<\.\.\. \w+ resumed>(.*)", rest)
        if r:
            rest = cut.pop(pid, "") + r.group(1)
        if " = -1 " not in rest and "(" in rest:
            yield rest


def left_unsynced(trace, here, before, wanted):
    """What the traced process left unsynced among the paths `wanted` accepts; `before` are the paths
    that existed when it started (their names are not new)."""
    data, names = {}, {}  # path -> written since its last sync; new name -> the directory not synced since

    def absolute(p):
        return os.path.normpath(os.path.join(here, p))

    for c in calls(trace):
        name = c.split("(", 1)[0]
        fds = re.findall(r"\d+<([^<>]*)>", c.split(" = ")[0])
        quoted = [absolute(q) for q in re.findall(r'"((?:[^"\\]|\\.)*)"', c)]
        if name in ("openat", "creat"):
            got = re.search(r"= \d+<([^<>]*)>", c)
            if got and ("O_CREAT" in c or name == "creat") and got.group(1) not in before:
                names.setdefault(got.group(1), os.path.dirname(got.group(1)))
                data.setdefault(got.group(1), False)
        elif name in ("write", "pwrite64", "writev", "pwritev", "ftruncate", "sendfile"):
            if fds and fds[0].startswith("/"):
                data[fds[0]] = True
        elif name == "copy_file_range":
            if len(fds) > 1:
                data[fds[1]] = True
        elif name in ("fsync", "fdatasync"):
            if fds:
                data[fds[0]] = False
                names = {n: d for n, d in names.items() if d != fds[0]}
        elif name.startswith(("rename", "link")):
            src, dst = quoted[0], quoted[1]
            if name.startswith("rename"):
                def moved(x, a=src, b=dst):
                    return b + x[len(a):] if x == a or x.startswith(a + "/") else x

                data = {moved(k): v for k, v in data.items()}
                names = {moved(k): moved(d) for k, d in names.items() if k != src}
            else:
                data[dst] = data.get(src, False)  # a second name of the same file
            names[dst] = os.path.dirname(dst)
        elif name.startswith("mkdir") and quoted:
            names[quoted[0]] = os.path.dirname(quoted[0])
    left = [f"written, not synced: {p}" for p, dirty in data.items() if dirty and wanted(p) and os.path.exists(p)]
    left += [f"name not synced in its directory: {p}" for p in names if wanted(p) and os.path.exists(p)]
    return sorted(left)


def existing(root):
    return {os.path.join(d, x) for d, ds, fs in os.walk(root) for x in ds + fs}


def check_left(what, trace, here, before, wanted):
    left = left_unsynced(trace, str(here), before, wanted)
    check(what, not left)
    for x in left[:20]:
        print("       " + x)


def under(root):
    return lambda p: p == str(root) or p.startswith(str(root) + "/")


def written_durably(what, trace, here, path):
    """The traced process wrote `path`, under its name or a temporary one renamed or linked to it, and left
    the bytes and the name synced."""
    seen = any(c.startswith(("rename", "link", "openat", "creat")) and path.name + '"' in c for c in calls(trace))
    left = left_unsynced(trace, str(here), set(), lambda p: p == str(path))
    check(what, seen and not left)
    for x in left:
        print("       " + x)


def durable(what, here, out, args):
    """Run one offline command traced; everything it leaves under `out` must be durable."""
    before = existing(here)
    r = subprocess.run([*ALL, "-o", "t.all", str(BIN / args[0]), *args[1:]], capture_output=True, text=True, timeout=300)
    if r.returncode:
        sys.exit(f"{' '.join(args)}: exit {r.returncode}\n{r.stdout}{r.stderr}")
    if not (here / out).exists():
        sys.exit(f"{' '.join(args)}: {out} was not written\n{r.stdout}")
    check_left(what, "t.all", here, before, under(here / out))
    return r.stdout


def keys_and_change_capture(here):
    """A server run that makes the master key, a subject's key, destroys it, and feeds a change sink."""
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    keys = {"operator": KEY, "dpo": "dpo-key", "security": "security-key"}
    Path("config2.json").write_text(json.dumps({
        "listen": f"127.0.0.1:{port}", "dir": "data", "schema": "shelf.olv",
        "api_keys": [{"sha256": hashlib.sha256(k.encode()).hexdigest(), "tenant": "test", "principal": p,
                      "scopes": ["admin", "read", "write"]} for p, k in keys.items()],
        "cdc_sinks": [{"tenant": "test", "principal": "operator", "paths": ["Book/*"], "file": "cdc/books.ndjson",
                       "interval_ms": 50}]}))
    Path("cdc").mkdir()

    def call(who, path, body=None):
        req = urllib.request.Request(f"http://127.0.0.1:{port}{path}", method="POST",
                                     data=json.dumps(body or {}).encode(),
                                     headers={"authorization": f"Token {keys[who]}", "content-type": "application/json"})
        with urllib.request.urlopen(req, timeout=60) as r:
            return json.loads(r.read() or b"null")

    before = existing(here)
    Path("server.pid").unlink(missing_ok=True)
    server = subprocess.Popen([*ALL, "-o", "t.keys", "sh", "-c", 'echo $$ > server.pid; exec "$0" --config config2.json',
                               str(BIN / "oliviadb-server")], stdout=subprocess.DEVNULL, stderr=open("server.log", "a"))
    for _ in range(600):
        try:
            urllib.request.urlopen(f"http://127.0.0.1:{port}/readyz", timeout=1)
            break
        except OSError:
            if server.poll() is not None:
                sys.exit("the server did not start\n" + Path("server.log").read_text())
            time.sleep(0.1)
    call("operator", "/v1/aggregates/Book/B00002", {"fields": {"title": "Emma"}})
    call("operator", "/v1/memory/remember", {"step_id": "s1", "thread": "t", "text": "Ann Lee moved to Lyon.",
                                             "entities": ["Ann Lee"]})
    for _ in range(200):
        if Path("cdc/books.ndjson.position").exists():
            break
        time.sleep(0.1)
    ask = call("dpo", "/v1/admin/subjects:erase", {"entity": "Ann Lee"})
    call("security", "/v1/admin/confirmations/" + ask["input_required"]["confirm"]["params"]["url"].rsplit("/", 1)[1])
    done = call("dpo", "/v1/admin/subjects:erase", {"entity": "Ann Lee", "request_state": ask["request_state"]})
    check("erasure: the subject key is destroyed", bool(done.get("key_destroyed")))
    call("operator", "/v1/memory/remember", {"step_id": "s2", "thread": "t", "text": "Bo Ray likes tea.",
                                             "entities": ["Bo Ray"]})
    os.kill(int(Path("server.pid").read_text()), signal.SIGTERM)
    server.wait(timeout=120)

    tombstones = [p for p in here.glob("data/**/*.destroyed")]
    check("the run left a master key and a tombstone", (here / "data" / "master.key").exists() and bool(tombstones))
    if tombstones:
        check_left("server: the subject keys", "t.keys", here, before, under(tombstones[0].parent))
    check_left("server: the change-capture file and its position", "t.keys", here, before, under(here / "cdc"))


def lines(trace):
    return [l for l in Path(trace).read_text().splitlines() if "= -1" not in l]


def synced(trace, path, after=None):
    """Whether `path` is synced in the trace, after the first line that matches `after`."""
    seen = after is None
    for l in lines(trace):
        if not seen:
            seen = re.search(after, l) is not None
        elif re.search(rf"\bf(data)?sync\(\d+<{re.escape(str(path))}>", l):
            return True
    return False


def check(what, ok):
    print(("ok   " if ok else "FAIL ") + what)
    if not ok:
        failures.append(what)


with tempfile.TemporaryDirectory() as tmp:
    os.chdir(tmp)
    here = Path.cwd().resolve()
    Path("shelf.olv").write_text(SCHEMA)
    Path("config.json").write_text(json.dumps(CONFIG))
    Path("part.dbd").write_text(DBD)

    server = Server("t.first", ALL)
    Path("books.ndjson").write_text('{"path":"Book/B00001","fields":{"title":"Dune"}}\n')
    run(["oliviadb", "bulk", "load", "--native-socket", "bulk.sock", "--job", "seed", "--format", "ndjson", "--in", "books.ndjson"], KEY + "\n")
    run(["oliviadb", "bulk", "export", "--native-socket", "bulk.sock", "--kind", "aggregate", "--path", "Book",
         "--format", "ndjson", "--out", "exp"], KEY + "\n", trace="t.export")
    check("bulk export: the new directory's name", synced("t.export", here, after=r'mkdir(at)?\(.*"(\./)?exp"'))
    server.stop()
    written_durably("first start: the master key and its name", "t.first", here, here / "data" / "master.key")
    Server("t.second", STOP).stop()
    check("start: the removal of the marker", synced("t.second", here / "data", after=r'unlink(at)?\(.*clean-shutdown"'))
    written_durably("orderly stop: the clean-shutdown marker and its name", "t.second", here, here / "data" / "clean-shutdown")

    base = str(here / "base")
    durable("pitr begin", here, "base", ["oliviadb", "pitr", "begin", "--server-dir", "data", "--out", base])
    version = next(str(v["version"]) for v in (json.loads(f.read_text()) for f in Path(base).glob("*.json")) if "version" in v)
    run(["oliviadb", "pitr", "ship", "--server-dir", "data", "--backup", base, "--out", str(here / "ship"), "--at", version], trace="t.ship")
    check("pitr ship: the new directory's name", synced("t.ship", here, after=r'mkdir(at)?\(.*ship"'))

    Path("empty.ndjson").write_text("")
    subprocess.run([*ALL, "-o", "t.convert", str(BIN / "oliviadb"), "bulk", "convert", "--dbd", "part.dbd", "--from",
                    "ndjson", "--to", "ims-unload", "--in", "empty.ndjson", "--out", "part.unl"], check=True,
                   capture_output=True, timeout=120)
    written_durably("bulk convert: the file and its name", "t.convert", here, here / "part.unl")
    keys_and_change_capture(here)
    durable("backup", here, "backup", ["oliviadb", "backup", "--server-dir", "data", "--out", "backup"])
    durable("restore", here, "restored", ["oliviadb", "restore", "--backup", "backup", "--server-dir", "restored"])
    archived = durable("pitr archive", here, "log",
                       ["oliviadb", "pitr", "archive", "--server-dir", "data", "--backup", "base", "--out", "log"])
    at = re.search(r"through version (\d+)", archived).group(1)
    durable("pitr restore", here, "recovered",
            ["oliviadb", "pitr", "restore", "--backup", "base", "--log", "log", "--at", at, "--out", "recovered",
             "--keys-from", "data"])
    os.chdir("/")

sys.exit(1 if failures else 0)
