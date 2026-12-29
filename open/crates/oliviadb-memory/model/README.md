<!-- SPDX-License-Identifier: Apache-2.0 -->
# oliviadb-memory-model (test fixture)

The source of `oliviadb-memory` at core commit c111746: agent memory with its
recall index rebuilt in process memory at every open. `oliviadb-memory`'s test
`tests/index_model.rs` runs the same random operations on it and on the current crate
(whose recall index is on disk, spec `memory-index.md`) and requires the same answers.
Three changes, each marked `test fixture` in `src/memory.rs`: RECALL's mention channel,
thread channel and k-hop walk take a hash set's ids in id order before their stable sorts.
c111746 took them in hash order, so candidates tied on the sort key (claims written in one
call, episodes of the same time) came out in an order that changed from run to run; the
on-disk index reads them in id order. The feedback rules follow the crate's: utilities and weights are kept per principal and an item is credited once per principal per hour (`feedback_inner`, `utility`, `weights`). A retraction makes the claims the retracted one had ended hold again, as in the crate. Nothing else differs.

It is a regression oracle only: not a dependency of anything but that test, not published,
and not part of a release. Do not change it; delete it when the on-disk index has its own
independent checks for every case it covers.
