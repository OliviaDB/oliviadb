# SPDX-License-Identifier: Apache-2.0
"""Release smoke: oliviadb-lsp over stdio as an editor drives it (Language Server Protocol
3.17: initialize, didOpen, publishDiagnostics, shutdown, exit). A schema with an error gets a
diagnostic; the server names its version.

usage: lsp_check.py OLIVIADB_LSP SCHEMA.olv VERSION
"""

import json
import pathlib
import subprocess
import sys

lsp, schema, version = sys.argv[1], pathlib.Path(sys.argv[2]).resolve(), sys.argv[3]
p = subprocess.Popen([lsp], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
assert p.stdin and p.stdout


def send(m):
    b = json.dumps(m).encode()
    p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(b) + b)
    p.stdin.flush()


def recv():
    h = b""
    while not h.endswith(b"\r\n\r\n"):
        c = p.stdout.read(1)
        if not c:
            sys.exit("FAIL lsp: the server closed its output")
        h += c
    n = next(int(x.split(b":")[1]) for x in h.split(b"\r\n") if x.lower().startswith(b"content-length"))
    return json.loads(p.stdout.read(n))


send({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"processId": None, "rootUri": None, "capabilities": {}}})
info = recv()["result"]["serverInfo"]
assert info == {"name": "oliviadb-lsp", "version": version}, info
send({"jsonrpc": "2.0", "method": "initialized", "params": {}})
text = schema.read_text().replace("decimal(18,2)", "decimal(18,x)", 1)
send({"jsonrpc": "2.0", "method": "textDocument/didOpen",
      "params": {"textDocument": {"uri": schema.as_uri(), "languageId": "olv", "version": 1, "text": text}}})
while True:
    m = recv()
    if m.get("method") == "textDocument/publishDiagnostics":
        assert m["params"]["diagnostics"], "no diagnostic for a broken schema"
        break
send({"jsonrpc": "2.0", "id": 2, "method": "shutdown"})
recv()
send({"jsonrpc": "2.0", "method": "exit"})
assert p.wait(timeout=10) == 0
print("lsp ok:", info)
