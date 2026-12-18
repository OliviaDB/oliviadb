#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Makes a macOS dylib export only the symbols of an export list, after the link.

usage: hide-exports.py LIST DYLIB

The Linux cross build links with Zig. Zig 0.16's Mach-O linker accepts `-exported_symbols_list`
and ignores it (a probe: a three-function C file exports all three with and without the list), so
every Rust symbol of a library and its dependencies that survives `-dead_strip` stays in the export
trie and in the symbol table as an external symbol: the generic instantiations of core, alloc,
hashbrown, rustls and tokio (`__R...`), the bundled C libraries. Apple's linker honours the list; this
tool applies it to the finished file, with the same rules (OliviaDB/oliviadb#274):

* LIST has one pattern per line (`*` and `?` wildcards, as the `build.rs` of each library writes it
  for the linker); `__mh_dylib_header` is always kept.
* The export trie is rewritten with the matching symbols only.
* Every other external, defined symbol becomes a local symbol of the same name (the names stay for
  panic backtraces), moved to the end of the local symbols, and the indirect symbol table is
  renumbered. Nothing else in the file changes. The code signature is not valid afterwards: the
  release signs after this step.

Only what Zig produces is handled (64-bit little-endian, LC_DYLD_INFO_ONLY or LC_DYLD_EXPORTS_TRIE);
anything else is an error, never a silent pass.
"""
import fnmatch
import struct
import sys

MH_MAGIC_64 = 0xFEEDFACF
LC_SYMTAB, LC_DYSYMTAB = 0x2, 0xB
LC_DYLD_INFO_ONLY, LC_DYLD_EXPORTS_TRIE = 0x80000022, 0x80000033
LC_DYLD_CHAINED_FIXUPS = 0x80000034
N_EXT, N_TYPE, N_SECT, N_STAB = 0x01, 0x0E, 0x0E, 0xE0
INDIRECT_SPECIAL = 0xC0000000  # INDIRECT_SYMBOL_LOCAL | INDIRECT_SYMBOL_ABS
EXPORT_REEXPORT, EXPORT_STUB_AND_RESOLVER = 0x08, 0x10


def die(msg):
    sys.exit("hide-exports: " + msg)


def uleb(buf, pos):
    v = shift = 0
    while True:
        b = buf[pos]
        pos += 1
        v |= (b & 0x7F) << shift
        shift += 7
        if not b & 0x80:
            return v, pos


def enc_uleb(v):
    out = bytearray()
    while True:
        b = v & 0x7F
        v >>= 7
        if v:
            out.append(b | 0x80)
        else:
            out.append(b)
            return bytes(out)


def cstr(buf, pos):
    end = buf.index(b"\0", pos)
    return buf[pos:end], end + 1


def walk_trie(trie):
    """All (name, terminal info bytes) of an export trie."""
    out = []
    seen = set()

    def node(off, prefix):
        if off in seen and off != 0:
            pass  # a shared node is legal; walk it again under its other prefix
        size, p = uleb(trie, off)
        if size:
            out.append((prefix, bytes(trie[p:p + size])))
        p += size
        n = trie[p]
        p += 1
        for _ in range(n):
            edge, p = cstr(trie, p)
            child, p = uleb(trie, p)
            node(child, prefix + edge)

    node(0, b"")
    return out


class Node:
    def __init__(self):
        self.info = None
        self.kids = []  # (edge bytes, Node)
        self.off = 0

    def size(self):
        s = len(enc_uleb(len(self.info))) + len(self.info) if self.info is not None else 1
        s += 1
        for edge, kid in self.kids:
            s += len(edge) + 1 + len(enc_uleb(kid.off))
        return s


def build_trie(entries):
    """An export trie (bytes) of {name: terminal info}."""
    root = Node()

    def insert(node, name, info):
        if not name:
            node.info = info
            return
        for i, (edge, kid) in enumerate(node.kids):
            k = 0
            while k < min(len(edge), len(name)) and edge[k] == name[k]:
                k += 1
            if k == 0:
                continue
            if k < len(edge):  # split the edge
                mid = Node()
                mid.kids.append((edge[k:], kid))
                node.kids[i] = (edge[:k], mid)
                kid = mid
            insert(kid, name[k:], info)
            return
        leaf = Node()
        leaf.info = info
        node.kids.append((name, leaf))

    for name in sorted(entries):
        insert(root, name, entries[name])
    order = []

    def collect(n):
        order.append(n)
        for _, k in n.kids:
            collect(k)

    collect(root)
    for _ in range(64):  # offsets depend on the sizes of the offsets: iterate to a fixed point
        off, changed = 0, False
        for n in order:
            if n.off != off:
                n.off, changed = off, True
            off += n.size()
        if not changed:
            break
    else:
        die("export trie layout did not settle")
    out = bytearray()
    for n in order:
        if n.info is not None:
            out += enc_uleb(len(n.info)) + n.info
        else:
            out += b"\0"
        out.append(len(n.kids))
        for edge, k in n.kids:
            out += edge + b"\0" + enc_uleb(k.off)
    return bytes(out)


def main():
    if len(sys.argv) != 3:
        die("usage: hide-exports.py LIST DYLIB")
    list_path, path = sys.argv[1:]
    patterns = [l.strip() for l in open(list_path) if l.strip()]
    if not patterns:
        die(f"{list_path} is empty")
    patterns.append("__mh_dylib_header")

    def wanted(name):
        n = name.decode()
        return any(fnmatch.fnmatchcase(n, p) for p in patterns)

    buf = bytearray(open(path, "rb").read())
    magic, _cpu, _sub, _ft, ncmds, _sz, _fl, _r = struct.unpack_from("<8I", buf, 0)
    if magic != MH_MAGIC_64:
        die(f"{path}: not a thin 64-bit little-endian Mach-O file")
    pos = 32
    symtab = dysym = trie_cmd = None
    for _ in range(ncmds):
        cmd, size = struct.unpack_from("<II", buf, pos)
        if cmd == LC_SYMTAB:
            symtab = pos
        elif cmd == LC_DYSYMTAB:
            dysym = pos
        elif cmd == LC_DYLD_INFO_ONLY:
            trie_cmd = (pos, pos + 8 + 32, pos + 8 + 36)  # export_off, export_size fields
        elif cmd == LC_DYLD_EXPORTS_TRIE:
            trie_cmd = (pos, pos + 8, pos + 12)
        elif cmd == LC_DYLD_CHAINED_FIXUPS:
            pass  # carries names, not symbol indices
        pos += size
    if symtab is None or dysym is None or trie_cmd is None:
        die(f"{path}: no symbol table, dynamic symbol table or export trie")
    symoff, nsyms, stroff, strsize = struct.unpack_from("<4I", buf, symtab + 8)
    (iloc, nloc, iext, next_, iund, nund, tocoff, ntoc, modoff, nmod, extref, nextref, indoff, nind) = \
        struct.unpack_from("<14I", buf, dysym + 8)
    if (iloc, iext, iund) != (0, nloc, nloc + next_) or iund + nund != nsyms or ntoc or nmod or nextref:
        die(f"{path}: symbol table layout is not locals, defined externals, undefined")

    # export trie
    cmdpos, offpos, sizepos = trie_cmd
    t_off = struct.unpack_from("<I", buf, offpos)[0]
    t_size = struct.unpack_from("<I", buf, sizepos)[0]
    entries = walk_trie(bytes(buf[t_off:t_off + t_size]))
    keep = {n: i for n, i in entries if wanted(n)}
    new_trie = build_trie(keep)
    if len(new_trie) > t_size:
        die("the rewritten export trie is larger than the original")

    # symbols
    syms = [list(struct.unpack_from("<IBBHQ", buf, symoff + 16 * i)) for i in range(nsyms)]

    def name_of(s):
        return bytes(cstr(buf, stroff + s[0])[0])

    locals_, kept, hidden = [], [], 0
    new_index = {}
    order = []
    for i in range(nloc):
        order.append(i)
    demoted = []
    for i in range(iext, iext + next_):
        s = syms[i]
        if (s[1] & N_STAB) or (s[1] & N_TYPE) != N_SECT or wanted(name_of(s)):
            kept.append(i)
        else:
            s[1] &= ~N_EXT & 0xFF
            demoted.append(i)
    order += demoted + kept + list(range(iund, nsyms))
    for new, old in enumerate(order):
        new_index[old] = new
    missing = [p for p in patterns if "*" not in p and "?" not in p and p != "__mh_dylib_header"
               and p.encode() not in keep]
    if missing:
        die(f"{path}: exports of the list are missing from the file: {', '.join(missing)}")
    kept_names = {name_of(syms[i]) for i in kept}
    if set(keep) - kept_names:
        die(f"{path}: an exported name has no symbol: {sorted(set(keep) - kept_names)[:3]}")
    for new, old in enumerate(order):
        struct.pack_into("<IBBHQ", buf, symoff + 16 * new, *syms[old])
    struct.pack_into("<4I", buf, dysym + 8 + 0, 0, nloc + len(demoted), nloc + len(demoted), len(kept))
    # indirect symbol table: renumber
    for k in range(nind):
        (v,) = struct.unpack_from("<I", buf, indoff + 4 * k)
        if v & INDIRECT_SPECIAL:
            continue
        struct.pack_into("<I", buf, indoff + 4 * k, new_index[v])
    buf[t_off:t_off + t_size] = new_trie + b"\0" * (t_size - len(new_trie))
    open(path, "wb").write(buf)
    print(f"hide-exports: {path}: {len(keep)} exports kept, {len(entries) - len(keep)} hidden "
          f"({len(demoted)} external symbols made local)")


main()
