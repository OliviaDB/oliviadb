#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""The tables of docs/benchmarks.md from run.sh's JSON lines.

  bench/table.py results/X.jsonl [results/X.load.jsonl] ...          # detailed table
  bench/table.py --summary results/A.jsonl results/B.jsonl ...       # one row per workload:
                                                                     # both sides, who wins

Several result files (rounds) may be given: the detailed table shows every round's row, the
summary the mean of the rounds and each round's value. With a .load.jsonl file the detailed
table has a column of the host's 1-minute load average before each workload's runs."""
import json, sys

# Workload id -> (a name an outsider understands, what PostgreSQL runs, what OliviaDB runs).
NAMES = {
    'dossier': ('Read a customer with its accounts, the last 100 transactions of each, and its card',
                'one SELECT: accounts and their newest 100 transactions (LATERAL ... LIMIT 100) UNION ALL the cards (LIMIT 100); without the card up to 2026-12-02',
                '1 HTTP GET: the customer with its subtree, at most 100 of each listing (tree=true&each=100); 4 GETs up to 2026-12-02'),
    'dossier-calls': ('Read a customer with its accounts and the last 100 transactions of each, as separate requests',
                      'one SELECT: join with a LATERAL subquery per account',
                      '4 HTTP GETs: the customer, its accounts, each account\'s newest 100 transactions'),
    'payment': ('Payment: insert a transaction and update the balance, in one transaction',
                'BEGIN; UPDATE balance = balance - x; INSERT; COMMIT',
                '1 POST /v1/txn: a relative update ("add") and the insert'),
    'payment-cas': ('Payment, read-then-conditional-write form',
                    'BEGIN; UPDATE balance = balance - x; INSERT; COMMIT',
                    'read the account, then POST /v1/txn "unchanged since" with the new balance and the insert'),
    'page': ('List customers, 50 per page',
             'SELECT ... WHERE id > $1 ORDER BY id LIMIT 50 (keyset)',
             '1 GET: listing limit=50 after an id'),
    'lookup': ('Find a customer by card number (unique index)',
               'SELECT with a join through the unique index on the card number',
               '1 GET /v1/lookup/card_by_pan (unique index)'),
    'range': ('An account\'s transactions for one week (time range)',
              'SELECT through the index on (customer, account, posted date)',
              'GET listing pages of 16 (100 up to 0ab022c), newest first from the week\'s end, until older than its start'),
    'counter': ('Increment a shared counter under contention (16 counters)',
                'INSERT ... ON CONFLICT DO UPDATE SET n = n + 1',
                '1 POST /v1/state/update with an "inc" operation'),
    'recall': ('AI-agent memory: search the stored episodes for two words',
               'an emulation: full-text match ranked by ts_rank, 10 rows',
               '1 POST /v1/memory/recall (ranked context within 500 tokens)'),
    'remember': ('AI-agent memory: store an episode with one fact',
                 'an emulation: insert an episode row (generated tsvector) and a fact row, one transaction',
                 '1 POST /v1/memory/remember'),
    'cdc': ('Change data capture: read the change stream (1 consumer)',
            'logical decoding (test_decoding slot), changes counted',
            'GET /v1/changes, 1000 changes per call'),
}
ORDER = ['dossier', 'dossier-calls', 'payment', 'payment-cas', 'page', 'lookup', 'range', 'counter', 'recall', 'remember']

args = sys.argv[1:]
summary = '--summary' in args
files = [a for a in args if a != '--summary']
closed, sweep, cdc, load = {}, {}, {}, {}
for f in files:
    for l in open(f):
        if not l.startswith('{'):
            continue
        r = json.loads(l)
        k = (r['workload'], r['target'])
        if 'host_load' in r:
            load.setdefault(k, []).append(r['host_load'].split()[0].rstrip(','))
        elif 'max_rate_at_p99' in r:
            sweep.setdefault(k, []).append({m['p99_ms']: m['rate'] for m in r['max_rate_at_p99']})
        elif r['workload'] == 'cdc':
            cdc.setdefault(r['target'], []).append(r)
        elif r.get('rate') is None and not r.get('sweep'):
            closed.setdefault(k, []).append(r)


def f(x, d=1):
    return '–' if x is None else f'{x:,.{d}f}'


def name(w):
    return NAMES.get(w, (w, '', ''))[0]


def side(t):
    return 'PostgreSQL' if t == 'pg' else 'OliviaDB'


def verdict(olv, pg):
    """Who wins, in words, on throughput (higher is better)."""
    if not olv or not pg:
        return '–'
    ratio = max(olv, pg) / min(olv, pg)
    if ratio < 1.05:
        return f'about equal (within 5 %)'
    return f"{'OliviaDB' if olv > pg else 'PostgreSQL'} {ratio:.1f}× faster"


order = ORDER + sorted({w for w, _ in closed} - set(ORDER))
mean = lambda xs: sum(xs) / len(xs)

if summary:
    print('| workload | id | what PostgreSQL runs | what OliviaDB runs | PostgreSQL ops/s | OliviaDB ops/s | who is faster (throughput) | PostgreSQL p99 ms | OliviaDB p99 ms |')
    print('|---|---|---|---|---:|---:|---|---:|---:|')
    for w in order:
        pg, ol = closed.get((w, 'pg')), closed.get((w, 'olivia'))
        if not pg and not ol:
            continue
        tp = lambda rs: mean([r['throughput'] for r in rs]) if rs else None
        each = lambda rs: ' / '.join(f(r['throughput'], 0) for r in rs) if rs else '–'
        p99 = lambda rs: ' / '.join(f(r['p99_ms'], 2) for r in rs) if rs else '–'
        _, pgq, olq = NAMES.get(w, (w, '', ''))
        print(f"| {name(w)} | `{w}` | {pgq} | {olq} | {each(pg)} | {each(ol)} | {verdict(tp(ol), tp(pg))} | {p99(pg)} | {p99(ol)} |")
    if cdc:
        pg, ol = cdc.get('pg'), cdc.get('olivia')
        tp = lambda rs: mean([r['items_per_s'] for r in rs]) if rs else None
        each = lambda rs: ' / '.join(f(r['items_per_s'], 0) for r in rs) if rs else '–'
        _, pgq, olq = NAMES['cdc']
        print(f"| {name('cdc')} (changes/s) | `cdc` | {pgq} | {olq} | {each(pg)} | {each(ol)} | {verdict(tp(ol), tp(pg))} | – | – |")
    sys.exit(0)

L = bool(load)
print('| workload | id | database | round | ops/s (16 clients) | p50 ms | p99 ms | p99.9 ms | max ms | CPU % | mem MiB | written MiB | max rate, p99 ≤ 10 ms | p99 ≤ 50 ms |' + (' host load |' if L else ''))
print('|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|' + ('---:|' if L else ''))
for w in order:
    for t in ['pg', 'olivia']:
        for n, r in enumerate(closed.get((w, t), [])):
            s = (sweep.get((w, t)) or [{}] * (n + 1))[n] if n < len(sweep.get((w, t), [])) else {}
            hl = (load.get((w, t)) or [])
            hl = hl[n] if n < len(hl) else '–'
            err = f" ({r['errors']} errors)" if r['errors'] else ''
            print(f"| {name(w)} | `{w}` | {side(t)} | {n + 1} | {f(r['throughput'], 0)}{err} | {f(r['p50_ms'], 2)} | {f(r['p99_ms'], 2)} | {f(r['p999_ms'], 2)} | {f(r.get('max_ms'), 1)} | "
                  f"{f(r.get('cpu_pct_avg'), 0)} | {f(r.get('mem_max_mib'), 0)} | {f(r.get('written_mib'), 1)} | {f(s.get(10), 0)} | {f(s.get(50), 0)} |" + (f" {hl} |" if L else ''))
for t, rs in cdc.items():
    for n, r in enumerate(rs):
        hl = load.get(('cdc', t)) or []
        hl = f", host load {hl[n]}" if n < len(hl) else ''
        print(f"\n{name('cdc')}, {side(t)}: {r['items']:,} changes in {r['seconds']:.1f} s = {r['items_per_s']:,.0f} changes/s (batches of 1000), CPU {f(r.get('cpu_pct_avg'), 0)} %{hl}")
