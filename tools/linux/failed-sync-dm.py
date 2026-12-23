#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""A failed fsync on a real Linux kernel, then a restart, acknowledged writes and the loss of the page
cache: the server must still start and have them. The disk is a device-mapper device over a loop file;
for one write the sectors of the logs (filefrag) are switched to the "error" target, the rest of the file
system, its journal included, goes on working. Unmounting afterwards stands for the power cut. A version
that trusts what it reads back after the restart refuses to start here: "damaged record ... followed by
valid records".

usage: failed-sync-dm.py BINDIR [FS]   FS: ext4 (default; data=ordered), ext4-journal (data=journal),
ext4-nojournal or xfs. Linux, root in a privileged container or VM of your own; dmsetup, filefrag, mkfs;
BINDIR holds oliviadb-server; uses /tmp/w, /tmp/disk.img, /mnt/faildev and the dm name faildev.
"""

import json, hashlib, os, re, signal, subprocess, sys, time, urllib.request, urllib.error
BIN = sys.argv[1]
FS = sys.argv[2] if len(sys.argv) > 2 else "ext4"
MKFS, MOUNT = {"ext4": ("mkfs.ext4 -q", "-o data=ordered"), "ext4-journal": ("mkfs.ext4 -q", "-o data=journal"),
               "ext4-nojournal": ("mkfs.ext4 -q -O ^has_journal", ""), "xfs": ("mkfs.xfs -q -f", "")}[FS]
def sh(c):
    r = subprocess.run(c, shell=True, capture_output=True, text=True)
    if r.returncode: sys.exit(f"{c}: {r.stderr}")
    return r.stdout.strip()
SCHEMA = "schema shelf version 1\naggregate Book {\n  key id: string(6)\n  1 title: string(20000)\n}\nprofile ops for service \"operator\" {\n  list Book\n  get Book/{id}\n  insert Book\n  consistency strong, as_of allowed\n}\n"
def server():
    p = subprocess.Popen([BIN + "/oliviadb-server", "--config", "/tmp/w/config.json"], cwd="/tmp/w", stdout=subprocess.DEVNULL, stderr=open("/tmp/w/server.log", "w"))
    for _ in range(100):
        try:
            urllib.request.urlopen("http://127.0.0.1:7777/readyz", timeout=1); return p
        except urllib.error.HTTPError: return p
        except OSError:
            if p.poll() is not None: return None
            time.sleep(0.1)
    sys.exit("no server")
def call(path, body=None):
    req = urllib.request.Request("http://127.0.0.1:7777" + path, method="POST" if body else "GET", data=json.dumps(body).encode() if body else None,
                                 headers={"authorization": "Token k", "content-type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=30) as r: return r.status
    except urllib.error.HTTPError as e: return e.code
# B00002 is larger than a few pages: pages of it that no later append touches stay unwritten
def put(n): return call(f"/v1/aggregates/Book/{n}", {"fields": {"title": n * 2000 if n == "B00002" else n}})
def failing_logs():
    """The table of the device with the sectors of every log file under the data directory failing."""
    bad = []
    for d, _, files in os.walk("/mnt/faildev/data"):
        for f in files:
            if f.startswith("wal-") and f.endswith(".log"):
                for line in sh(f"filefrag -v -b512 {d}/{f}").splitlines():
                    m = re.match(r"\s*\d+:\s*\d+\.\.\s*\d+:\s*(\d+)\.\.\s*(\d+):", line)
                    if m:
                        bad.append((int(m.group(1)), int(m.group(2)) + 1))
    lines, at = [], 0
    for a, b in sorted(bad):
        if a > at:
            lines.append(f"{at} {a - at} linear {loop} {at}")
        lines.append(f"{a} {b - a} error")
        at = b
    lines.append(f"{at} {int(sz) - at} linear {loop} {at}")
    return "\n".join(lines)
def kill(p): p.send_signal(signal.SIGKILL); p.wait()
os.makedirs("/tmp/w", exist_ok=True); os.makedirs("/mnt/faildev", exist_ok=True)
sh("truncate -s 512M /tmp/disk.img")
loop = sh("losetup -f --show /tmp/disk.img"); sz = sh(f"blockdev --getsz {loop}")
good = f"0 {sz} linear {loop} 0"
def table(t):
    sh("dmsetup suspend --noudevsync --noflush --nolockfs faildev"); sh(f"dmsetup load --noudevsync faildev --table '{t}'"); sh("dmsetup resume --noudevsync faildev")
try:
    sh(f"dmsetup create --noudevsync faildev --table '{good}'"); sh("dmsetup mknodes")
    sh(f"{MKFS} /dev/mapper/faildev"); sh(f"mount {MOUNT} /dev/mapper/faildev /mnt/faildev")
    open("/tmp/w/shelf.olv", "w").write(SCHEMA)
    open("/tmp/w/config.json", "w").write(json.dumps({"listen": "127.0.0.1:7777", "dir": "/mnt/faildev/data", "schema": "shelf.olv",
        "api_keys": [{"sha256": hashlib.sha256(b"k").hexdigest(), "tenant": "test", "principal": "operator", "scopes": ["read", "write"]}]}))
    p = server(); first = put("B00001")
    if first == 403:   # releases before 0.5 name a key's rights "profiles"
        kill(p)
        c = open("/tmp/w/config.json").read()
        open("/tmp/w/config.json", "w").write(c.replace('"scopes": ["read", "write"]', '"profiles": ["read", "memory"]'))
        p = server(); first = put("B00001")
    print("insert B00001", first); sh("sync")
    table(failing_logs()); print("disk failing; insert B00002", put("B00002")); table(good)
    kill(p)
    p = server(); print("restart; insert B00003", put("B00003"), "; insert B00004", put("B00004"))
    kill(p)
    sh("umount /mnt/faildev"); sh(f"mount {MOUNT} /dev/mapper/faildev /mnt/faildev")   # the page cache is gone, as after a power cut
    p = server()
    if p is None:
        print("after remount the server does not start:", open("/tmp/w/server.log").read().strip().splitlines()[-1][-220:])
    else:
        found = {n: call(f"/v1/aggregates/Book/{n}") for n in ["B00001", "B00003", "B00004"]}
        print("after remount:", found); kill(p)
    if p is None or any(v != 200 for v in found.values()):
        sys.exit("FAIL: an acknowledged write is not there")
    print("ok")
finally:
    subprocess.run("umount /mnt/faildev; dmsetup remove --noudevsync faildev; losetup -d " + loop, shell=True)
