# SPDX-License-Identifier: Apache-2.0
"""Release smoke: oliviadb-crewai from PyPI, its README example (llm="none", an offline
embedder), and the recalled record checked."""

import hashlib
import os
import uuid

from crewai.memory.unified_memory import Memory
from oliviadb import OliviaDbClient
from oliviadb_crewai import OliviaDBStorage


def embed(texts: list[str]) -> list[list[float]]:
    out = []
    for t in texts:
        v = [0.0] * 64
        for w in t.lower().split():
            v[int(hashlib.sha1(w.encode()).hexdigest(), 16) % 64] += 1.0
        n = sum(x * x for x in v) ** 0.5 or 1.0
        out.append([x / n for x in v])
    return out


client = OliviaDbClient(os.environ["OLIVIADB_URL"], api_key=os.environ["OLIVIADB_KEY"], ca_file=os.environ["OLIVIADB_CA_FILE"])
memory = Memory(storage=OliviaDBStorage(client, root=("crewai", uuid.uuid4().hex)), embedder=embed, llm="none")
memory.remember("The customer Acme prefers invoices in EUR.", scope="/customers/acme", categories=["billing"])
hits = memory.recall("which currency for Acme invoices", depth="shallow")
assert hits and "EUR" in hits[0].record.content, hits
print("PASS py-crewai")
