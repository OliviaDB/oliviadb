<!-- SPDX-License-Identifier: Apache-2.0 -->
# Tree workloads: OliviaDB against four PostgreSQL tree patterns

**In short.** On a 33,931-node bill of materials seven levels deep and a 5,000-comment thread,
PostgreSQL 16.6 with nested sets, `ltree` or an adjacency list **reads subtrees, depth-limited subtrees,
ancestors and counts faster than OliviaDB in single-request latency** (a 943-node subtree: 1.2 to 1.7 ms against OliviaDB's 3.1 ms;
the thread's subtrees 0.2 to 0.9 ms against 2.7 to 3.3 ms). For writes the pattern decides: moving a 943-node subtree takes OliviaDB 14.4 ms,
PostgreSQL's adjacency list 6.0, `ltree` 8.9, the closure table 15.1 and nested sets 70; deleting a 157-node subtree takes nested sets 104 ms and OliviaDB 6.9
(the closure table 4.2). The one cell OliviaDB wins outright is deleting a small subtree of the thread (4.0 ms against 4.9 to 11.8 ms).
The closure table is 6.2 times the adjacency list's size on the deep tree (24.8 MB against 4.0 MB; 227,785 closure rows for 33,931 nodes).
This page records what was measured; it does not say any pattern is better in general.

Part of the lab notes ([benchmarks](benchmarks.md)); answers [#245](https://github.com/OliviaDB/oliviadb/issues/245).
The write latencies are dominated by one durable commit (about 1 to 14 ms on this volume, a
bimodal distribution that the brackets show); read the writes by the bracket as well as the median.

## What is measured

One client, one connection per side (TLS on both), one operation at a time: the table is the
latency of **one request**, not throughput. Python 3.14 client on the host, `psycopg` 3.3.10 for
PostgreSQL, `http.client` for OliviaDB's HTTP API, each result fully read and parsed.

**Trees.** *Deep*: a bill of materials, one root, branching 6, 6, 6, 6, 5, 4 below it (33,931 nodes,
7 levels); OliviaDB has one keyed child type per level (`bench` schema `tools/bench/trees/trees.olv`;
a type cannot contain itself, so the depth is fixed by the schema). *Wide*: 5,000 comments, each a
reply to a random earlier one (90 %) or a new top-level comment (10 %), depth up to 17, one top-level
comment holds 3,036 of them; OliviaDB keeps the thread in OliviaDB's own template, a flat `ordered`
list in display order with a `depth` field ([ordered siblings](ordered-siblings.md)).

**PostgreSQL patterns** (each in its own tables, loaded with `COPY`, `VACUUM ANALYZE`d, primary
keys and the indexes below; settings of `bench/postgres/postgresql.conf`: `shared_buffers` 512 MB,
`fsync` and `synchronous_commit` on, `full_page_writes` on, `random_page_cost` 1.1):

* *adjacency + CTE*: `(id, parent, ord)`, index on `(parent, ord)`; reads with `WITH RECURSIVE`.
* *closure table*: node table plus `(ancestor, descendant, depth)`, primary key and an index on the descendant; display order from a stored sort path.
* *ltree*: `path ltree` with a GiST and a B-tree index; order from zero-padded ordinal labels with gaps of 1,024.
* *nested sets*: `(lft, rgt, depth)`, indexes on both.

Siblings of the thread are ordered by an integer ordinal with gaps (1,024) in the first three, so an
insert between two siblings takes the midpoint and writes one row (the usual remedy; it needs a
renumbering when a gap is used up, which these runs do not reach); nested sets shift the numbers.

**Operations** (targets are the same nodes in every system; every pattern is checked to return the same
subtree before and after the writes, and OliviaDB's counts are checked against them):

| name | deep tree | wide tree |
|---|---|---|
| `subtree_N` | the subtree of a node, N nodes (943 is the largest an OliviaDB read answers: the limit is 1,000 nodes) | a comment with its replies, 368 nodes (`subtree_big`) or 40 (`subtree_small`) |
| `depth2` | node and two levels below (43 nodes) | a top-level comment and two levels (the 3,036-node top comment) |
| `ancestors` | the 6 ancestors of a leaf | the 17 ancestors of the deepest comment |
| `count` | the number of descendants (942) | of the 368-node comment |
| `insert` | a new leaf under a node | a reply inserted between two siblings |
| `move_N` | an N-node subtree to another parent, and back | a comment with its replies (3 to 60 nodes) to be the last reply of another top-level comment |
| `reorder` | - | a comment with its replies moved before its first sibling |
| `delete` | a 157-node subtree | a subtree of 3 to 60 nodes |

How OliviaDB does each: `GET ...?tree=true[&depth=2]`, `?ancestors=true`, `?descendants=true` for the deep
tree (one request each; `count` is answered without reading the nodes), one transaction with `move` or
`delete` operations (a `move` carries the whole subtree of the deep tree in one operation; in the thread
every reply is a node of its own, so a moved comment is one `move` per node in one transaction). The thread's
reads are listing pages of 1,000 nodes after the node, stopped by the client at the first node of its depth
or less; ancestors of the thread are a reverse listing from the node (the template has no parent
pointer: the client keeps each node of a smaller depth) and the count reads the subtree and counts it.
The thread's rows therefore compare OliviaDB's flat template with PostgreSQL's tree patterns, not the same
data model; where OliviaDB is slow there, a `parent` field or a keyed tree would change it, and that was not measured.

## Conditions

Host Apple M3 Max, 14 CPUs, 36 GiB, macOS 27.2.1; Docker 29.8.2 (VM 14 CPUs, 7.7 GiB). PostgreSQL 16.6
(`postgres:16.6`, `ltree` 1.2) and OliviaDB (image built from checkout `62f521c8`, 0.5.5 plus unreleased changes) in containers with
4 CPUs and 2 GiB each, data on named volumes, loopback ports, TLS on both. Python 3.14.6. Three rounds,
each started only with the host's one-minute load average below 12 (measured at the start of the rounds:
10.9, 10.1, 10.0; at their end 10.1, 10.0, 9.9); per operation 2 warm-up and 20 timed repetitions for reads, 6 for writes (moves
alternate between two parents, so the subtree ends where it began; deletes take 6 different subtrees per round).
Command: `tools/bench/trees/run.sh` (builds the image if missing, starts both servers from empty volumes, runs, removes
them). Raw results and the environment: `tools/bench/trees/results/20261217-162125.{json,env}` of the run (git-ignored; the tables below are
`tools/bench/trees/table.py` of that file). The host was shared: load of 10 means other work ran.
The raw result file is not in the repository, so these tables cannot be checked against it; rerun the command.

## Results

Median over the three rounds of each round's median latency, in ms, with the lowest and the highest
round median in brackets. Bold: the lowest median of the row.


### deep tree (median ms of the round medians [lowest, highest round])

| operation | OliviaDB | adjacency + CTE | closure table | ltree | nested sets |
|---|---|---|---|---|---|
| subtree_943 | 3.13 [2.99, 3.56] | 1.72 [1.65, 1.82] | 5.15 [5.03, 5.31] | 1.27 [1.18, 1.32] | **1.20 [0.81, 1.42]** |
| subtree_157 | 0.92 [0.68, 1.00] | 0.44 [0.42, 0.53] | 0.97 [0.93, 1.03] | 0.46 [0.37, 0.49] | **0.33 [0.29, 0.35]** |
| depth2_43 | 0.55 [0.40, 0.58] | **0.33 [0.25, 0.34]** | 0.41 [0.39, 0.52] | 0.51 [0.49, 0.61] | 0.84 [0.46, 1.10] |
| ancestors_6 | 0.36 [0.27, 0.42] | **0.21 [0.19, 0.29]** | 0.22 [0.21, 0.32] | 0.24 [0.23, 0.34] | 2.33 [0.29, 3.22] |
| count_942 | 0.78 [0.74, 1.03] | 0.67 [0.65, 0.73] | 0.28 [0.28, 0.32] | 0.45 [0.42, 0.57] | **0.27 [0.19, 0.27]** |
| insert_leaf | 5.94 [0.95, 13.82] | 5.92 [1.69, 13.00] | 6.00 [1.90, 13.31] | 6.03 [1.05, 13.44] | **5.02 [1.37, 13.53]** |
| move_157 | 6.71 [2.49, 28.32] | 5.88 [1.02, 14.17] | 10.0 [5.8, 13.6] | **4.71 [3.97, 14.08]** | 9.95 [6.11, 13.21] |
| move_943 | 14.4 [10.2, 37.7] | **5.98 [1.48, 13.26]** | 15.1 [13.4, 27.0] | 8.87 [8.52, 15.36] | 70.1 [57.0, 106.5] |
| delete_157 | 6.93 [2.06, 31.93] | 6.00 [1.13, 14.27] | **4.20 [2.40, 16.11]** | 6.05 [0.99, 15.12] | 103.9 [97.8, 240.0] |

### wide tree (median ms of the round medians [lowest, highest round])

| operation | OliviaDB | adjacency + CTE | closure table | ltree | nested sets |
|---|---|---|---|---|---|
| subtree_big | 3.26 [3.17, 3.94] | 0.91 [0.87, 1.05] | 2.68 [2.60, 2.69] | 0.50 [0.50, 0.50] | **0.40 [0.36, 0.48]** |
| subtree_small | 2.74 [2.73, 2.83] | 0.32 [0.30, 0.33] | 0.42 [0.40, 0.42] | 0.30 [0.23, 0.32] | **0.23 [0.20, 0.31]** |
| depth2 | 12.7 [12.3, 18.0] | **0.28 [0.27, 0.30]** | 0.72 [0.70, 0.75] | 0.59 [0.58, 0.73] | 0.42 [0.41, 0.51] |
| ancestors_deepest | 3.21 [3.07, 5.65] | 0.24 [0.21, 0.27] | **0.20 [0.20, 0.24]** | 0.31 [0.27, 0.34] | 0.28 [0.23, 0.34] |
| count_big | 3.28 [3.20, 3.80] | 0.41 [0.40, 0.50] | 0.22 [0.21, 0.25] | 0.34 [0.31, 0.35] | **0.21 [0.18, 0.35]** |
| insert_middle | 8.18 [3.52, 10.48] | 6.02 [1.19, 15.87] | **4.02 [2.02, 4.41]** | 4.24 [1.45, 5.97] | 6.33 [4.15, 8.10] |
| reorder_move_up | 18.1 [14.3, 30.0] | 5.97 [1.05, 6.44] | 6.00 [1.46, 6.55] | 5.97 [1.31, 6.03] | **5.18 [1.34, 5.97]** |
| move_subtree_to_other_parent | 15.7 [11.3, 22.3] | 5.97 [1.10, 5.99] | 3.99 [2.71, 4.05] | **3.97 [3.64, 4.42]** | 4.61 [4.01, 4.86] |
| delete_subtree | **3.96 [1.96, 6.22]** | 5.88 [1.37, 6.05] | 4.93 [2.15, 5.18] | 5.85 [1.12, 5.94] | 11.8 [9.4, 12.3] |


Size on disk after the load (bytes, tables and indexes in PostgreSQL; OliviaDB: `du` of its data directory, which also
holds its log, 6.2 MiB for both trees):

| tree | adjacency | closure table | ltree | nested sets | OliviaDB |
|---|---|---|---|---|---|
| deep, 33,931 nodes | 4.0 MB | 24.8 MB (227,785 closure rows) | 13.7 MB | 5.5 MB | 6.2 MiB (both trees) |
| wide, 5,000 nodes | 0.75 MB | 3.9 MB (31,469 rows) | 2.9 MB | 0.77 MB | |

## What the numbers say

* **Reads: PostgreSQL's patterns are faster here.** With a warm cache on one connection nested sets, `ltree` and the
  adjacency CTE return a 943-node subtree in 1.2 to 1.7 ms against OliviaDB's 3.1 ms, and the thread's
  subtrees in 0.2 to 0.9 ms against 2.7 to 3.3 ms. The closure table is the slowest of PostgreSQL's for the large deep read (5.2 ms).
  The depth-limited read of the thread costs OliviaDB 12.7 ms because its listing is read to the end of the top comment's
  subtree and filtered by the client.
* **Counting and ancestors.** OliviaDB's `descendants=true` and `ancestors=true` answer in 0.8 and 0.4 ms in one request;
  PostgreSQL answers in 0.2 to 0.7 ms (nested sets' count is arithmetic on one row; its ancestors cost 2.3 ms with a wide spread).
* **Moving and deleting a subtree.** OliviaDB rewrites the keys of every node; the cost grows with the subtree (157 nodes 6.7 ms, 943 nodes
  14.4 ms). PostgreSQL's adjacency list moves a subtree by updating one row (6.0 ms, which is the commit), the closure table and `ltree` rewrite rows
  in proportion to the subtree (15.1 and 8.9 ms for 943 nodes), nested sets renumber a range of the table (70 ms; 104 ms for deleting 157 nodes).
  An adjacency list reads a subtree with a recursive query, which is what the first table shows.
* **Where OliviaDB is level or ahead:** deleting a small subtree of the thread (4.0 ms against 4.9 to 11.8 ms), moving a large subtree
  against nested sets (ahead) and the closure table (level), and deleting one against nested sets. It is
  not ahead of the closure table for deletes, nor of the adjacency list or `ltree` for moves.
* **Commit time dominates the small writes.** Single-row inserts take 1 to 14 ms in every system, the median of 6 repetitions depends on
  how many of them hit a slow sync; the brackets are the honest figure.
* **Storage.** The closure table pays for its speed of ancestor reads with 6.2 times the adjacency list's size on the deep tree.

## Not measured

Reads and writes at concurrency; trees of more than 34,000 nodes (an OliviaDB read answers 1,000 nodes at most, a
move 10,000); a `parent` field on the thread; PostgreSQL with a materialised path index tuned further; other client
languages. Website text names workloads where OliviaDB is clearly ahead; this run has none for single-request latency, so
none is named.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, take the tree my application keeps (a bill of materials or a category tree),
    write it as an OliviaDB schema with one type per level, and run tools/bench/trees/run.sh with my node counts
    in bench_trees.py (DEEP_BRANCH, WIDE_N) to see which operations of mine are slower or faster than ltree.
    ```


## Profile and changes of 0.6.1

Measured on the same trees (33,931-node deep tree, 943-node and 157-node subtrees) against one
server started from the 0.6.0 sources and one with the changes, on a Mac that was heavily loaded
(load average 80 to 380; the numbers are 3 to 5 times the 0.6.1 benchmark's own, so only the ratio
means anything, and PostgreSQL was not run: Docker did not answer on this machine, so the gap to
PostgreSQL is stated from the table above, not re-measured). Driver: the OliviaDB half of
`tools/bench/trees/bench_trees.py` against `oliviadb-server` directly, TLS on, one client.

What a sampling profile of the server showed (share of the request thread's samples):

* Subtree move, 943 nodes: about 30% re-reading every range the transaction had read, once more
  at commit (`still_valid`), about 10% one search for referrers per node (a point scan each, which
  is also recorded and re-read), about 30% the subtree scan itself, 10% the log sync, the rest per-node
  decoding and key rewriting.
* Subtree read, 943 nodes: about 90% in the storage iterator (merging the sources, decoding each entry);
  rendering the JSON is under 10%.

What changed: no re-read at commit when nothing was committed since the transaction began (the same
check as before otherwise); no search for referrers when no type of any aggregate declares a reference to
this one; a range read without a write of the transaction in it skips a map merge; one-byte varints are
decoded inline (walking a table in cache: 13.0 to 9.9 to 10.6 ns an entry, best of 300 walks,
`walk_cost` in `table.rs`).

| operation (minimum of runs, loaded machine) | 0.6.0 | with the changes |
| --- | --- | --- |
| move_943, ms | 32 to 57 | 18 to 25 |
| move_157, ms | 11 to 13 | 6 to 8 |
| subtree_943, ms | 11.8 to 18.8 | 10.6 to 12.8 (inside the noise) |
| subtree_157, ms | 2.0 to 3.6 | 1.8 to 2.2 (inside the noise) |

What is not closed: the read is dominated by the iterator's per-entry cost (merge, key copy, value
copy), which needs its own change (borrowing keys and values from the block instead of copying them
into the merge buffer); the gap to PostgreSQL's 1.2 to 1.7 ms for a 943-node subtree stays open.
The remaining move cost is the subtree scan and the per-node key rewrite.
