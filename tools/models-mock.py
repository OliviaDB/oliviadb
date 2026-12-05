#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""A stand-in for an embedding and rerank service, for the documentation's examples of models
behind a service (docs/models.md, "Your own models"; tools/docs-snippets.py starts it for the
guide-models group, where a LiteLLM proxy or Ollama would be).

  python3 tools/models-mock.py PORT[=DIMS] [PORT[=DIMS]...]

Answers on each port, on 127.0.0.1:
* POST .../embeddings  {"model", "input": [texts] or text}  as the OpenAI embeddings API:
  {"object": "list", "data": [{"object": "embedding", "index", "embedding"}], "model", "usage"};
  vectors of DIMS components (the port's, default 1024), feature hashing of the words, so
  that texts sharing words are close. Not a language model: it only has the API's shape.
* POST .../rerank  {"model", "query", "documents", "top_n"}  as the Cohere rerank API:
  {"results": [{"index", "relevance_score"}]} by the share of the query's words in each
  document, best first.
With `MOCK_KEY` set, a request without `Authorization: Bearer $MOCK_KEY` is answered 401.
Each request is logged on stderr as one line: path, model, number of texts (never the key).
"""

import hashlib
import http.server
import json
import math
import os
import re
import sys
import threading

KEY = os.environ.get("MOCK_KEY")


def words(s):
    return [w for w in re.findall(r"[a-z0-9]+", s.lower()) if len(w) > 2]


def vector(text, dims):
    v = [0.0] * dims
    for w in words(text):
        h = int.from_bytes(hashlib.sha256(w.encode()).digest()[:8], "big")
        v[h % dims] += 1.0
    v[0] += 0.01
    n = math.sqrt(sum(x * x for x in v))
    return [x / n for x in v]


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def answer(self, status, body):
        b = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(b)))
        self.end_headers()
        self.wfile.write(b)

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))) or b"{}")
        if KEY and self.headers.get("Authorization") != f"Bearer {KEY}":
            return self.answer(401, {"error": {"message": "invalid key"}})
        if self.path.endswith("/embeddings"):
            texts = req.get("input", [])
            texts = [texts] if isinstance(texts, str) else texts
            sys.stderr.write(f"models-mock: {self.path} model={req.get('model')} texts={len(texts)}\n")
            data = [{"object": "embedding", "index": i, "embedding": vector(t, self.server.dims)} for i, t in enumerate(texts)]
            return self.answer(200, {"object": "list", "data": data, "model": req.get("model"),
                                     "usage": {"prompt_tokens": 0, "total_tokens": 0}})
        if self.path.endswith("/rerank"):
            q = set(words(req.get("query", "")))
            docs = req.get("documents", [])
            sys.stderr.write(f"models-mock: {self.path} model={req.get('model')} documents={len(docs)}\n")
            scores = [len(q & set(words(d if isinstance(d, str) else d.get("text", "")))) / max(len(q), 1) for d in docs]
            order = sorted(range(len(docs)), key=lambda i: -scores[i])[: req.get("top_n") or len(docs)]
            return self.answer(200, {"id": "mock", "results": [{"index": i, "relevance_score": scores[i]} for i in order]})
        self.answer(404, {"error": {"message": f"no route {self.path}"}})

    def log_message(self, *a):
        pass


def main():
    ports = [(int(a.split("=")[0]), int(a.split("=")[1]) if "=" in a else 1024) for a in sys.argv[1:] or ["4000"]]
    servers = []
    for p, dims in ports:
        s = http.server.ThreadingHTTPServer(("127.0.0.1", p), Handler)
        s.dims = dims
        servers.append(s)
    for s in servers[1:]:
        threading.Thread(target=s.serve_forever, daemon=True).start()
    sys.stderr.write(f"models-mock: listening on {', '.join('%d (%d dimensions)' % pd for pd in ports)}\n")
    sys.stderr.flush()
    servers[0].serve_forever()


if __name__ == "__main__":
    main()
