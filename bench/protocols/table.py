#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""The protocol table of docs/benchmarks.md from run.sh's JSON lines.

  bench/protocols/table.py results/X.jsonl [results/Y.jsonl ...]

One row per (group, operation): ops/s, p50, p99, p99.9 (ms), the server's CPU per operation
(us) and the client's; with several files (rounds) the mean of ops/s and of CPU, and each
round's ops/s."""
import json, sys
from collections import OrderedDict

GROUPS = OrderedDict([
    ('native', 'native protocol'), ('mcp', 'MCP (tools/call on POST /mcp)'),
    ('dli-tcp', 'DL/I through the server, TCP'), ('dli-unix', 'DL/I through the server, Unix socket'),
    ('sql', 'SQL projection, data described by an OliviaDB schema'),
    ('sql-dli', 'SQL projection, data described by a DBD/PSB'),
    ('http', 'HTTP API'), ('redis', 'Redis facade'), ('mem0', 'Mem0-compatible routes'),
])
OPS = {
    'get': 'get by key (a customer)', 'page': 'page (50 customers after one)', 'lookup': 'unique-index lookup (card number)',
    'write': 'single write (an account), committed', 'payment': 'small transaction (balance and a new transaction)',
    'txn': 'small transaction (balance and a new transaction)', 'state-put': 'agent state: write a document',
    'state-get': 'agent state: read a document', 'counter': 'agent state: atomic increment', 'remember': 'memory: remember an episode',
    'recall': 'memory: recall within 500 tokens', 'mem0-add': 'add a memory', 'mem0-search': 'search memories',
}

rows = OrderedDict()
for path in sys.argv[1:]:
    for line in open(path):
        v = json.loads(line)
        rows.setdefault((v['group'], v['workload']), []).append(v)


def mean(xs):
    xs = [x for x in xs if x is not None]
    return sum(xs) / len(xs) if xs else None


def f(x, d=0):
    return '–' if x is None else f'{x:,.{d}f}'


print('| protocol | operation | ops/s | p50 ms | p99 ms | p99.9 ms | server CPU µs/op | client CPU µs/op | errors |')
print('|---|---|---:|---:|---:|---:|---:|---:|---:|')
order = list(GROUPS)
for (g, w), vs in sorted(rows.items(), key=lambda kv: (order.index(kv[0][0]) if kv[0][0] in order else 99)):
    tp = mean([v['throughput'] for v in vs])
    rounds = ' / '.join(f(v['throughput']) for v in vs) if len(vs) > 1 else ''
    print(f"| {GROUPS.get(g, g)} | {OPS.get(w, w)} | {f(tp)}{' (' + rounds + ')' if rounds else ''} | "
          f"{f(mean([v['p50_ms'] for v in vs]), 3)} | {f(mean([v['p99_ms'] for v in vs]), 3)} | {f(mean([v['p999_ms'] for v in vs]), 3)} | "
          f"{f(mean([v.get('server_cpu_us_per_op') for v in vs]), 1)} | {f(mean([v.get('client_cpu_us_per_op') for v in vs]), 1)} | "
          f"{sum(v['errors'] for v in vs)} |")
