<!-- SPDX-License-Identifier: Apache-2.0 -->
# Portable change file, version 1

Committed segment changes of a source hierarchical database, as a text file: what a capture
program on the source writes and `oliviadb apply` (`System::apply_changes`, format name
`ims-changes`) reads. It carries changes, not a database: the database it applies to was
loaded first, from an unload (`spec/unload-format.md`).

One JSON object per line; empty lines are ignored.

```
change = {"op":"ISRT"|"REPL"|"DLET", "dbd":NAME, "segment":NAME, "ckey":BYTES,
          "data":BYTES, "before":BYTES (optional), "time":T}
commit = {"commit":true, "time":T}
BYTES  = "x:" followed by two hexadecimal digits per byte (upper or lower case)
T      = a non-negative integer (at most 2^63 - 1): the source's time, in the units the
         source writes
```

* `ckey` is the concatenated key of the segment's path above the segment: the sequence field
  values of its ancestors, root first, each as long as its field (empty for a root; a segment
  without a sequence field contributes nothing). The segment's own key is taken from `data`.
* `data` is the segment's bytes as the source holds them (EBCDIC stays EBCDIC); for DLET the
  data of the deleted segment; for REPL the new data, and `before` the data it replaced when
  the capture program has it (it picks the twin among segments without a unique key).
* A `commit` line ends a unit of work: the change lines since the previous commit line were
  committed together at time `T`, and are applied as one OliviaDB commit. Change lines after
  the last commit line are not applied. A commit line with no change lines, a commit time
  before the previous commit's, and a unit whose changes name databases in different stores
  are refused.
* Units are applied in file order. The position reached (the time of the last unit applied) is
  stored with the database: a unit whose time is at or before it is skipped, so applying the
  same file again, or a longer file that starts with the same units, changes nothing. Units
  must therefore have increasing commit times.

A change that finds the copy different from what the source had (a segment to replace or delete
that is not there, or one to insert that is) is counted and reported; `oliviadb apply` exits 4.
What the reader does with an insert among twins is the segment's `RULES=` (`FIRST` or `LAST`);
an insert `HERE` among twins is refused, as the file does not carry the position.
