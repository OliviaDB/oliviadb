#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Fails when a binary or library of a Linux release archive needs a newer glibc than promised.

    tools/linux/check-glibc.py ARCHIVE.tar.gz...

The promise is tools/linux/glibc-floor (OliviaDB/oliviadb#943). The version needed by an ELF file is
the highest GLIBC_2.* name it holds (the names of its version needs, as tools/dli_wheels.py of the
Python client reads them for the wheel tag)."""

from __future__ import annotations

import pathlib
import re
import sys
import tarfile


def needs(data: bytes) -> tuple[int, ...]:
    """The highest GLIBC_2.x[.y] named in an ELF file, as (x, y); empty for none."""
    found = [tuple(int(p) for p in m.split(b".")) for m in re.findall(rb"GLIBC_2\.([0-9]+(?:\.[0-9]+)?)\x00", data)]
    return max(found, default=())


def main() -> None:
    floor_text = (pathlib.Path(__file__).resolve().parent / "glibc-floor").read_text().strip()
    floor = (int(floor_text.split(".")[1]),)
    bad = 0
    for path in sys.argv[1:]:
        seen = 0
        with tarfile.open(path) as tf:
            for m in tf:
                if not m.isfile():
                    continue
                data = tf.extractfile(m).read()
                if data[:4] != b"\x7fELF":
                    continue
                seen += 1
                v = needs(data)
                name = ".".join(["2", *map(str, v)]) if v else "none"
                over = v[:1] > floor
                bad += over
                print(f"{'FAIL' if over else 'ok  '} {m.name}: GLIBC {name} (promised {floor_text})")
        if not seen:
            sys.exit(f"check-glibc: {path} holds no ELF file")
    if not sys.argv[1:]:
        sys.exit("check-glibc: no archive given")
    if bad:
        sys.exit(f"check-glibc: {bad} files need a newer glibc than {floor_text}")


if __name__ == "__main__":
    main()
