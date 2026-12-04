// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Immutable sorted tables (`t-<id>.sst`).
//!
//! ```text
//! [data block]... [filter partition]... [index block] [footer: 64 bytes]
//! ```
//!
//! Entries are ordered by (key ascending, version descending). A data block holds
//! prefix-compressed entries with a restart point every 8 entries and ends with a
//! CRC-32C of its content. Each data block has its own Bloom filter partition over the
//! user keys it holds. The index has one entry per data block (its last key and
//! version, offset and length, and its filter partition's offset and length); only the
//! index stays in memory, blocks and filter partitions go through the node's shared
//! cache. The footer locates the index and carries its own checksum. The bytes of a
//! table depend only on its entries and the options, so the same input gives the same
//! file on every replica.

use crate::codec::{get_bytes, get_u64, get_varint, put_varint};
use crate::crc32c::crc32c;
use crate::error::{Error, Result, corrupt};
use crate::fxhash::FxHashMap;
use crate::node::Node;
use crate::vfs::Vfs;
use std::cmp::Ordering;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering as AtomicOrdering};

/// Format 2: one index block, held in memory while the table is open.
pub const MAGIC2: u64 = 0x3230_4C42_5442_4448; // "HDBTBL02" little-endian
/// Format 3 (written): a two-level index, partitions paged through the node cache.
pub const MAGIC: u64 = 0x3330_4C42_5442_4448; // "HDBTBL03" little-endian
/// Target size of an index partition.
const PART_TARGET: usize = 4096;
const FOOTER: usize = 64;
/// Entries between restart points a writer puts (spec/storage-format.md; readers take any).
/// 8 rather than 16: a seek's scan from its restart point is half as long (a page of 50
/// roots in process: 4 % less CPU) for 4.8 % more table bytes on the benchmark's data.
const RESTART_EVERY: usize = 8;

/// Compare internal keys: key ascending, then version descending.
#[inline]
pub fn cmp_ikey(ak: &[u8], at: u64, bk: &[u8], bt: u64) -> Ordering {
    ak.cmp(bk).then(bt.cmp(&at))
}

fn hash64(data: &[u8]) -> u64 {
    // FNV-1a followed by a SplitMix finalizer: stable across platforms and versions.
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h ^= h >> 30;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^ (h >> 31)
}

const BLOOM_K: u32 = 7;

fn bloom_build(hashes: &[u64], bits_per_key: usize) -> Vec<u8> {
    let nbits = (hashes.len() * bits_per_key).max(64);
    let nbytes = nbits.div_ceil(8);
    let nbits = nbytes * 8;
    let mut v = vec![0u8; nbytes + 1];
    v[nbytes] = BLOOM_K as u8;
    for &h in hashes {
        let (mut a, b) = (h as u32, (h >> 32) as u32 | 1);
        for _ in 0..BLOOM_K {
            let bit = a as usize % nbits;
            v[bit / 8] |= 1 << (bit % 8);
            a = a.wrapping_add(b);
        }
    }
    v
}

fn bloom_may_contain(filter: &[u8], key: &[u8]) -> bool {
    if filter.len() < 2 {
        return true;
    }
    let nbytes = filter.len() - 1;
    let nbits = nbytes * 8;
    let k = filter[nbytes] as u32;
    let h = hash64(key);
    let (mut a, b) = (h as u32, (h >> 32) as u32 | 1);
    for _ in 0..k {
        let bit = a as usize % nbits;
        if filter[bit / 8] & (1 << (bit % 8)) == 0 {
            return false;
        }
        a = a.wrapping_add(b);
    }
    true
}

/// Metadata of a written table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableMeta {
    pub id: u64,
    pub size: u64,
    pub entries: u64,
    pub smallest: Vec<u8>,
    pub smallest_ts: u64,
    pub largest: Vec<u8>,
    pub largest_ts: u64,
    pub max_ts: u64,
}

/// A data block written: (last key, last version, offset, length, Bloom filter).
type FinishedBlock = (Vec<u8>, u64, u64, u64, Vec<u8>);

/// Builds a table in memory; the caller writes the bytes.
pub struct TableBuilder {
    block_size: usize,
    bits_per_key: usize,
    out: Vec<u8>,
    block: Vec<u8>,
    restarts: Vec<u32>,
    in_block: usize,
    last_key: Vec<u8>,
    last_ts: u64,
    blocks: Vec<FinishedBlock>,
    hashes: Vec<u64>,
    last_hashed: Option<Vec<u8>>,
    entries: u64,
    smallest: Option<(Vec<u8>, u64)>,
    max_ts: u64,
}

impl TableBuilder {
    pub fn new(block_size: usize, bits_per_key: usize) -> TableBuilder {
        TableBuilder {
            block_size,
            bits_per_key,
            out: vec![],
            block: vec![],
            restarts: vec![],
            in_block: 0,
            last_key: vec![],
            last_ts: 0,
            blocks: vec![],
            hashes: vec![],
            last_hashed: None,
            entries: 0,
            smallest: None,
            max_ts: 0,
        }
    }

    /// Add an entry; entries must arrive in internal-key order.
    pub fn add(&mut self, key: &[u8], ts: u64, val: Option<&[u8]>) {
        if self.entries > 0 {
            debug_assert_eq!(cmp_ikey(&self.last_key, self.last_ts, key, ts), Ordering::Less);
        }
        if self.smallest.is_none() {
            self.smallest = Some((key.to_vec(), ts));
        }
        let shared = if self.in_block.is_multiple_of(RESTART_EVERY) {
            self.restarts.push(self.block.len() as u32);
            0
        } else {
            self.last_key.iter().zip(key).take_while(|(a, b)| a == b).count()
        };
        put_varint(&mut self.block, shared as u64);
        put_varint(&mut self.block, (key.len() - shared) as u64);
        put_varint(&mut self.block, val.map_or(0, |v| v.len() as u64 + 1));
        self.block.extend_from_slice(&ts.to_le_bytes());
        self.block.extend_from_slice(&key[shared..]);
        if let Some(v) = val {
            self.block.extend_from_slice(v);
        }
        self.in_block += 1;
        self.entries += 1;
        self.max_ts = self.max_ts.max(ts);
        if self.last_hashed.as_deref() != Some(key) {
            self.hashes.push(hash64(key));
            self.last_hashed = Some(key.to_vec());
        }
        self.last_key.clear();
        self.last_key.extend_from_slice(key);
        self.last_ts = ts;
        if self.block.len() >= self.block_size {
            self.finish_block();
        }
    }

    fn finish_block(&mut self) {
        if self.in_block == 0 {
            return;
        }
        for r in &self.restarts {
            self.block.extend_from_slice(&r.to_le_bytes());
        }
        self.block.extend_from_slice(&(self.restarts.len() as u32).to_le_bytes());
        let crc = crc32c(&self.block);
        self.block.extend_from_slice(&crc.to_le_bytes());
        let off = self.out.len() as u64;
        self.out.extend_from_slice(&self.block);
        let mut f = bloom_build(&self.hashes, self.bits_per_key);
        let fcrc = crc32c(&f);
        f.extend_from_slice(&fcrc.to_le_bytes());
        self.blocks.push((self.last_key.clone(), self.last_ts, off, self.block.len() as u64, f));
        self.hashes.clear();
        self.last_hashed = None;
        self.block.clear();
        self.restarts.clear();
        self.in_block = 0;
    }

    pub fn entries(&self) -> u64 {
        self.entries
    }

    pub fn approx_size(&self) -> usize {
        self.out.len() + self.block.len()
    }

    /// Finish the table: its bytes and its metadata (with `id`).
    pub fn finish(mut self, id: u64) -> (Vec<u8>, TableMeta) {
        self.finish_block();
        let blocks = std::mem::take(&mut self.blocks);
        let mut foffs = vec![];
        for (_, _, _, _, filter) in &blocks {
            foffs.push(self.out.len() as u64);
            self.out.extend_from_slice(filter);
        }
        // Index partitions: entries, then each entry's offset, the count and a CRC.
        let mut index = vec![];
        let mut part = vec![];
        let mut offs: Vec<u32> = vec![];
        let mut first = 0usize;
        let nblocks = blocks.len();
        for (b, (last_key, last_ts, off, len, filter)) in blocks.iter().enumerate() {
            offs.push(part.len() as u32);
            put_varint(&mut part, last_key.len() as u64);
            part.extend_from_slice(last_key);
            part.extend_from_slice(&last_ts.to_le_bytes());
            put_varint(&mut part, *off);
            put_varint(&mut part, *len);
            put_varint(&mut part, foffs[b]);
            put_varint(&mut part, filter.len() as u64);
            if part.len() >= PART_TARGET || b + 1 == nblocks {
                for o in &offs {
                    part.extend_from_slice(&o.to_le_bytes());
                }
                part.extend_from_slice(&(offs.len() as u32).to_le_bytes());
                let c = crc32c(&part);
                part.extend_from_slice(&c.to_le_bytes());
                let poff = self.out.len() as u64;
                self.out.extend_from_slice(&part);
                // Top level: the partition's last key and version, place, first block.
                put_varint(&mut index, last_key.len() as u64);
                index.extend_from_slice(last_key);
                index.extend_from_slice(&last_ts.to_le_bytes());
                put_varint(&mut index, poff);
                put_varint(&mut index, part.len() as u64);
                put_varint(&mut index, first as u64);
                first = b + 1;
                part.clear();
                offs.clear();
            }
        }
        let icrc = crc32c(&index);
        index.extend_from_slice(&icrc.to_le_bytes());
        let index_off = self.out.len() as u64;
        self.out.extend_from_slice(&index);
        let mut f = Vec::with_capacity(FOOTER);
        for v in [index_off, index.len() as u64, nblocks as u64, 0, self.entries, self.max_ts, MAGIC] {
            f.extend_from_slice(&v.to_le_bytes());
        }
        let crc = crc32c(&f);
        f.extend_from_slice(&crc.to_le_bytes());
        f.resize(FOOTER, 0);
        self.out.extend_from_slice(&f);
        let (smallest, smallest_ts) = self.smallest.unwrap_or_default();
        let meta = TableMeta {
            id,
            size: self.out.len() as u64,
            entries: self.entries,
            smallest,
            smallest_ts,
            largest: self.last_key.clone(),
            largest_ts: self.last_ts,
            max_ts: self.max_ts,
        };
        (self.out, meta)
    }
}

/// A decoded data block.
pub struct Block {
    data: Vec<u8>,
    restarts: Vec<u32>,
    end: usize,
    /// The entry at each restart point, decoded once when the block is read (a restart
    /// entry shares no prefix, so its key is one slice of `data`): a seek compares these and
    /// starts its scan from one without decoding varints.
    rkeys: Vec<RestartEntry>,
    /// An index partition's entries (last key, version, location of each data block),
    /// decoded once when the partition is read: a block search compares these.
    parts: Vec<PartEntry>,
}

/// An entry of an index partition, decoded: its last key in the partition's data, the last
/// version, and the block's location.
#[derive(Clone, Copy)]
struct PartEntry {
    key: u32,
    key_len: u32,
    ts: u64,
    loc: Loc,
}

/// An entry at a restart point: where its key and value lie in the block's data, its
/// version, and where the next entry starts.
#[derive(Clone, Copy)]
struct RestartEntry {
    key: u32,
    key_len: u32,
    ts: u64,
    /// The value's range; `None`: a tombstone.
    val: Option<(u32, u32)>,
    next: u32,
}

impl Block {
    fn parse(mut data: Vec<u8>) -> Result<Block> {
        if data.len() < 8 {
            return corrupt("table: block too short");
        }
        let n = data.len();
        let crc = u32::from_le_bytes(data[n - 4..].try_into().unwrap());
        if crc32c(&data[..n - 4]) != crc {
            return corrupt("table: block checksum mismatch");
        }
        let count = u32::from_le_bytes(data[n - 8..n - 4].try_into().unwrap()) as usize;
        let rs = n - 8 - count * 4;
        if count == 0 || count * 4 + 8 > n {
            return corrupt("table: bad restart count");
        }
        let restarts: Vec<u32> = (0..count).map(|i| u32::from_le_bytes(data[rs + i * 4..rs + i * 4 + 4].try_into().unwrap())).collect();
        data.truncate(n);
        let mut rkeys = Vec::with_capacity(count);
        for &r in &restarts {
            let d = &data[..rs];
            let mut p = r as usize;
            if p == rs {
                // A restart point at the end: no entry there (an empty block).
                break;
            }
            if p > rs {
                return corrupt("table: restart point past the entries");
            }
            if get_varint(d, &mut p)? != 0 {
                return corrupt("table: restart entry shares a prefix");
            }
            let unshared = get_varint(d, &mut p)? as usize;
            let vl = get_varint(d, &mut p)? as usize;
            let ts = get_u64(d, &mut p)?;
            let key = p;
            get_bytes(d, &mut p, unshared)?;
            let val = if vl == 0 {
                None
            } else {
                let start = p;
                get_bytes(d, &mut p, vl - 1)?;
                Some((start as u32, p as u32))
            };
            rkeys.push(RestartEntry { key: key as u32, key_len: unshared as u32, ts, val, next: p as u32 });
        }
        Ok(Block { data, restarts, end: rs, rkeys, parts: vec![] })
    }

    /// An index partition held in the cache (checksum verified), its entries decoded.
    fn index_part(data: Vec<u8>) -> Result<Block> {
        let mut b = Block::filter(data)?;
        let n = part_count(&b.data)?;
        let mut parts = Vec::with_capacity(n);
        for j in 0..n {
            let (k, ts, loc) = part_entry(&b.data, j)?;
            let key = k.as_ptr() as usize - b.data.as_ptr() as usize;
            parts.push(PartEntry { key: key as u32, key_len: k.len() as u32, ts, loc });
        }
        b.parts = parts;
        Ok(b)
    }

    /// A filter partition held in the cache (checksum verified).
    fn filter(mut data: Vec<u8>) -> Result<Block> {
        let n = data.len();
        if n < 4 || crc32c(&data[..n - 4]) != u32::from_le_bytes(data[n - 4..].try_into().unwrap()) {
            return corrupt("table: filter partition checksum mismatch");
        }
        data.truncate(n - 4);
        Ok(Block { end: data.len(), data, restarts: vec![], rkeys: vec![], parts: vec![] })
    }

    pub fn mem_size(&self) -> usize {
        self.data.len()
            + self.restarts.len() * 4
            + self.rkeys.len() * std::mem::size_of::<RestartEntry>()
            + self.parts.len() * std::mem::size_of::<PartEntry>()
            + 48
    }
}

/// Cursor inside one block.
struct BlockCursor {
    block: Arc<Block>,
    pos: usize, // offset of the next entry to decode
    key: Vec<u8>,
    ts: u64,
    val: Option<(usize, usize)>, // value range in block data; None = tombstone
    valid: bool,
}

impl BlockCursor {
    fn new(block: Arc<Block>) -> BlockCursor {
        BlockCursor { block, pos: 0, key: vec![], ts: 0, val: None, valid: false }
    }

    fn decode_next(&mut self) -> Result<bool> {
        let b = &self.block;
        if self.pos >= b.end {
            self.valid = false;
            return Ok(false);
        }
        let d = &b.data[..b.end];
        let mut p = self.pos;
        let shared = get_varint(d, &mut p)? as usize;
        let unshared = get_varint(d, &mut p)? as usize;
        let vl = get_varint(d, &mut p)? as usize;
        let ts = get_u64(d, &mut p)?;
        if shared > self.key.len() {
            return corrupt("table: bad prefix length");
        }
        self.key.truncate(shared);
        self.key.extend_from_slice(get_bytes(d, &mut p, unshared)?);
        self.ts = ts;
        if vl == 0 {
            self.val = None;
        } else {
            let start = p;
            get_bytes(d, &mut p, vl - 1)?;
            self.val = Some((start, p));
        }
        self.pos = p;
        self.valid = true;
        Ok(true)
    }

    /// Position at the first entry >= (key, ts).
    fn seek(&mut self, key: &[u8], ts: u64) -> Result<bool> {
        // Binary search the restart entries (decoded when the block was read) for the last
        // one whose key is < target; the scan starts from it.
        let b = &self.block;
        let rk = |i: usize| -> (&[u8], u64) {
            let e = &b.rkeys[i];
            (&b.data[e.key as usize..(e.key + e.key_len) as usize], e.ts)
        };
        if b.rkeys.is_empty() {
            self.valid = false;
            return Ok(false);
        }
        let (mut lo, mut hi) = (0usize, b.rkeys.len());
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            let (k, t) = rk(mid);
            if cmp_ikey(k, t, key, ts) == Ordering::Less {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        // The cursor at the restart entry, as decode_next would leave it.
        let e = b.rkeys[lo];
        self.key.clear();
        self.key.extend_from_slice(&self.block.data[e.key as usize..(e.key + e.key_len) as usize]);
        self.ts = e.ts;
        self.val = e.val.map(|(a, z)| (a as usize, z as usize));
        self.pos = e.next as usize;
        self.valid = true;
        if cmp_ikey(&self.key, self.ts, key, ts) != Ordering::Less {
            return Ok(true);
        }
        while self.decode_next()? {
            if cmp_ikey(&self.key, self.ts, key, ts) != Ordering::Less {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn value(&self) -> Option<&[u8]> {
        self.val.map(|(a, b)| &self.block.data[a..b])
    }
}

struct IndexEntry {
    last_key: Vec<u8>,
    last_ts: u64,
    off: u64,
    len: u64,
    foff: u64,
    flen: u64,
}

/// A top-level index entry (format 3): one index partition.
struct TopEntry {
    last_key: Vec<u8>,
    last_ts: u64,
    off: u64,
    len: u64,
    /// Number of the partition's first data block.
    first: usize,
}

/// Where a data block and its filter partition are.
#[derive(Clone, Copy)]
struct Loc {
    off: u64,
    len: u64,
    foff: u64,
    flen: u64,
}

/// An open table: its top-level index in memory (format 2: the whole index); index
/// partitions, blocks and filters read through the node.
pub struct Table {
    pub id: u64,
    /// Identity in the node's block cache.
    cache_id: u64,
    path: String,
    vfs: Arc<dyn Vfs>,
    node: Arc<Node>,
    /// Format 2 tables: every block's entry.
    flat: Vec<IndexEntry>,
    /// Format 3 tables: one entry per index partition.
    top: Vec<TopEntry>,
    nblocks: usize,
    pub entries: u64,
    pub max_ts: u64,
    /// Where the index starts: every block and filter partition lies before it.
    data_end: u64,
}

/// Does `len` bytes at `off` end at or before `end` (without overflow)?
fn within(off: u64, len: u64, end: u64) -> bool {
    off.checked_add(len).is_some_and(|e| e <= end)
}

/// One entry of an index partition: (last key, last version, location).
fn part_entry(data: &[u8], j: usize) -> Result<(&[u8], u64, Loc)> {
    let n = data.len();
    let count = u32::from_le_bytes(data[n - 4..].try_into().unwrap()) as usize;
    let ob = n - 4 - 4 * count;
    let mut p = u32::from_le_bytes(data[ob + 4 * j..ob + 4 * j + 4].try_into().unwrap()) as usize;
    let kl = get_varint(data, &mut p)? as usize;
    let key = get_bytes(data, &mut p, kl)?;
    let ts = get_u64(data, &mut p)?;
    let off = get_varint(data, &mut p)?;
    let len = get_varint(data, &mut p)?;
    let foff = get_varint(data, &mut p)?;
    let flen = get_varint(data, &mut p)?;
    Ok((key, ts, Loc { off, len, foff, flen }))
}

fn part_count(data: &[u8]) -> Result<usize> {
    let n = data.len();
    if n < 4 {
        return corrupt("table: index partition too short");
    }
    let c = u32::from_le_bytes(data[n - 4..].try_into().unwrap()) as usize;
    if 4 + 4 * c > n {
        return corrupt("table: index partition count out of range");
    }
    Ok(c)
}

const FILTER_TAG: u32 = 1 << 31;
const PART_TAG: u32 = 1 << 30;
/// CLOCK sweeps a filter partition survives without being used (data blocks: 1).
const FILTER_PRIO: u8 = 4;

impl Table {
    /// Open a table file.
    pub fn open(id: u64, vfs: Arc<dyn Vfs>, path: &str, node: Arc<Node>) -> Result<Table> {
        let len = vfs.open(path)?.len()?;
        let len = usize::try_from(len).map_err(|_| Error::Corruption(format!("table {id}: {len} bytes exceed this platform's memory")))?;
        let read = |off: u64, buf: &mut [u8]| node.read(vfs.as_ref(), path, off, buf);
        Table::parse(id, &vfs, path, &node, len, read)
    }

    /// Open a table whose bytes the caller still holds (just written): the footer and
    /// index are parsed from `bytes` instead of being read back.
    pub fn open_written(id: u64, vfs: Arc<dyn Vfs>, path: &str, node: Arc<Node>, bytes: &[u8]) -> Result<Table> {
        let read = |off: u64, buf: &mut [u8]| -> Result<()> {
            buf.copy_from_slice(&bytes[off as usize..off as usize + buf.len()]);
            Ok(())
        };
        Table::parse(id, &vfs, path, &node, bytes.len(), read)
    }

    fn parse(id: u64, vfs: &Arc<dyn Vfs>, path: &str, node: &Arc<Node>, len: usize, read: impl Fn(u64, &mut [u8]) -> Result<()>) -> Result<Table> {
        if len < FOOTER {
            return corrupt(format!("table {id}: shorter than its footer"));
        }
        let mut f = vec![0u8; FOOTER];
        read((len - FOOTER) as u64, &mut f)?;
        let crc = u32::from_le_bytes(f[56..60].try_into().unwrap());
        if crc32c(&f[..56]) != crc {
            return corrupt(format!("table {id}: footer checksum mismatch"));
        }
        let mut p = 0;
        let index_off = get_u64(&f, &mut p)?;
        let index_len = get_u64(&f, &mut p)?;
        let nblocks3 = get_u64(&f, &mut p)? as usize;
        let _ = get_u64(&f, &mut p)?;
        let entries = get_u64(&f, &mut p)?;
        let max_ts = get_u64(&f, &mut p)?;
        let magic = get_u64(&f, &mut p)?;
        if magic != MAGIC && magic != MAGIC2 {
            return corrupt(format!("table {id}: bad magic"));
        }
        // The footer's checksum only shows it was written whole, not that its numbers are
        // sane: the index must lie inside the file before the footer, checked without
        // overflow and before anything is allocated for it.
        let body = (len - FOOTER) as u64;
        let (index_off, index_len) = match index_off.checked_add(index_len) {
            Some(end) if end <= body && index_len >= 4 => (index_off, index_len as usize),
            _ => return corrupt(format!("table {id}: bad footer offsets (index at {index_off}, {index_len} bytes; {body} bytes before the footer)")),
        };
        let mut idx = vec![0u8; index_len];
        read(index_off, &mut idx)?;
        let n = idx.len();
        if crc32c(&idx[..n - 4]) != u32::from_le_bytes(idx[n - 4..].try_into().unwrap()) {
            return corrupt(format!("table {id}: index checksum mismatch"));
        }
        let mut flat = vec![];
        let mut top = vec![];
        let mut p = 0;
        while p < n - 4 {
            let kl = get_varint(&idx, &mut p)? as usize;
            let last_key = get_bytes(&idx, &mut p, kl)?.to_vec();
            let last_ts = get_u64(&idx, &mut p)?;
            if magic == MAGIC2 {
                let off = get_varint(&idx, &mut p)?;
                let len = get_varint(&idx, &mut p)?;
                let foff = get_varint(&idx, &mut p)?;
                let flen = get_varint(&idx, &mut p)?;
                if !within(off, len, index_off) || !within(foff, flen, index_off) {
                    return corrupt(format!("table {id}: bad index entry"));
                }
                flat.push(IndexEntry { last_key, last_ts, off, len, foff, flen });
            } else {
                let off = get_varint(&idx, &mut p)?;
                let len = get_varint(&idx, &mut p)?;
                let first = get_varint(&idx, &mut p)? as usize;
                if !within(off, len, index_off) || first > nblocks3 || top.last().is_some_and(|t: &TopEntry| t.first >= first) {
                    return corrupt(format!("table {id}: bad top-level index entry"));
                }
                top.push(TopEntry { last_key, last_ts, off, len, first });
            }
        }
        let nblocks = if magic == MAGIC2 { flat.len() } else { nblocks3 };
        Ok(Table {
            id,
            cache_id: node.cache_id(),
            path: path.to_string(),
            vfs: vfs.clone(),
            node: node.clone(),
            flat,
            top,
            nblocks,
            entries,
            max_ts,
            data_end: index_off,
        })
    }

    /// Bytes of memory held by the open table (its index), not counting cached blocks.
    pub fn mem_size(&self) -> usize {
        self.flat.iter().map(|e| e.last_key.len() + 56).sum::<usize>() + self.top.iter().map(|e| e.last_key.len() + 64).sum::<usize>() + 160
    }

    fn cached(&self, slot: u32, off: u64, len: u64, filter: bool) -> Result<Arc<Block>> {
        let pool = &self.node.cache;
        if let Some(b) = pool.get(self.cache_id, slot) {
            return Ok(b);
        }
        // Locations come from the index (format 3: from an index partition), whose checksum
        // does not make them sane: one outside the table's data is damage like a bad
        // checksum, never a read (or an allocation) of that size.
        let parsed = if !within(off, len, self.data_end) {
            corrupt(format!("location {off}+{len} outside the table's {} data bytes", self.data_end))
        } else {
            let mut data = vec![0u8; len as usize];
            self.node.read(self.vfs.as_ref(), &self.path, off, &mut data)?;
            // Filter and index partitions: raw bytes after their checksum check.
            if slot & PART_TAG != 0 && slot & FILTER_TAG == 0 {
                Block::index_part(data)
            } else if filter {
                Block::filter(data)
            } else {
                Block::parse(data)
            }
        };
        let b = Arc::new(parsed.map_err(|err| match err {
            crate::Error::Corruption(s) => {
                // A block that fails its checksum: the disk is not to be trusted, the node
                // stops writing (docs/operations.md, "Write freeze").
                let s = format!("table {} slot {slot:#x}: {s}", self.id);
                self.node.freeze(crate::node::FreezeKind::Checksum, format!("{}: {s}", self.path));
                crate::Error::Corruption(s)
            }
            other => other,
        })?);
        pool.put_prio(self.cache_id, slot, b.clone(), if filter { FILTER_PRIO } else { 1 });
        Ok(b)
    }

    /// Index partition `p` (format 3), through the cache.
    fn part(&self, p: usize) -> Result<Arc<Block>> {
        let t = &self.top[p];
        let b = self.cached(p as u32 | PART_TAG, t.off, t.len, true)?;
        let c = part_count(&b.data)?;
        let expect = self.top.get(p + 1).map_or(self.nblocks, |n| n.first) - t.first;
        if c != expect {
            return corrupt(format!("table {}: index partition {p} has {c} entries, not {expect}", self.id));
        }
        Ok(b)
    }

    /// Where block `i` and its filter partition are.
    fn loc(&self, i: usize) -> Result<Loc> {
        if !self.top.is_empty() {
            let p = self.top.partition_point(|t| t.first <= i) - 1;
            let b = self.part(p)?;
            return Ok(part_entry(&b.data, i - self.top[p].first)?.2);
        }
        let e = &self.flat[i];
        Ok(Loc { off: e.off, len: e.len, foff: e.foff, flen: e.flen })
    }

    /// Block `i`, its location read from `held` when that is its index partition (else the
    /// partition is read and kept there): a cursor walking or seeking through one partition
    /// looks up only the blocks themselves in the shared cache.
    fn block_with(&self, i: usize, held: &mut Option<(usize, Arc<Block>)>) -> Result<Arc<Block>> {
        if self.top.is_empty() {
            return self.block(i);
        }
        let p = self.top.partition_point(|t| t.first <= i) - 1;
        if held.as_ref().is_none_or(|(hp, _)| *hp != p) {
            *held = Some((p, self.part(p)?));
        }
        let parts = &held.as_ref().unwrap().1.parts;
        let l = parts
            .get(i - self.top[p].first)
            .map(|e| e.loc)
            .ok_or_else(|| crate::Error::Corruption(format!("table {}: block {i} not in its index partition", self.id)))?;
        self.cached(i as u32, l.off, l.len, false)
    }

    fn block(&self, i: usize) -> Result<Arc<Block>> {
        let l = self.loc(i)?;
        self.cached(i as u32, l.off, l.len, false)
    }

    /// Whether block `i` may hold `key` (its Bloom filter partition).
    fn block_may_contain(&self, i: usize, key: &[u8]) -> Result<bool> {
        let l = self.loc(i)?;
        if l.flen == 0 {
            return Ok(true);
        }
        let f = self.cached(i as u32 | FILTER_TAG, l.foff, l.flen, true)?;
        Ok(bloom_may_contain(&f.data, key))
    }

    /// Index of the first block whose last entry is >= (key, ts).
    fn find_block(&self, key: &[u8], ts: u64) -> Result<usize> {
        self.find_block_with(key, ts, &mut None)
    }

    /// [`Table::find_block`], with the index partition of the caller's last search kept in
    /// `held` (taken from there when it is the one again, else read and kept).
    fn find_block_with(&self, key: &[u8], ts: u64, held: &mut Option<(usize, Arc<Block>)>) -> Result<usize> {
        if self.top.is_empty() {
            return Ok(self.flat.partition_point(|e| cmp_ikey(&e.last_key, e.last_ts, key, ts) == Ordering::Less));
        }
        let p = self.top.partition_point(|e| cmp_ikey(&e.last_key, e.last_ts, key, ts) == Ordering::Less);
        if p == self.top.len() {
            return Ok(self.nblocks);
        }
        if held.as_ref().is_none_or(|(hp, _)| *hp != p) {
            *held = Some((p, self.part(p)?));
        }
        let b = &held.as_ref().unwrap().1;
        let (mut lo, mut hi) = (0usize, b.parts.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            let e = &b.parts[mid];
            let (k, t) = (&b.data[e.key as usize..(e.key + e.key_len) as usize], e.ts);
            if cmp_ikey(k, t, key, ts) == Ordering::Less {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        Ok(self.top[p].first + lo)
    }

    /// Newest version of `key` at or below `ts`: `Some(None)` is a tombstone.
    pub fn get(&self, key: &[u8], ts: u64) -> Result<Option<Option<Vec<u8>>>> {
        // The block holding the first entry at or after (key, ts) holds the key's
        // version at or below ts if there is one.
        let b = self.find_block(key, ts)?;
        if b >= self.nblocks || !self.block_may_contain(b, key)? {
            return Ok(None);
        }
        let mut it = TableIter::new(self);
        it.seek(key, ts)?;
        if it.valid() && it.key() == key {
            return Ok(Some(it.value().map(|v| v.to_vec())));
        }
        Ok(None)
    }

    /// Read every index partition, data block and filter partition of the table from the
    /// file (not through the cache), check each checksum, the order of all entries (key
    /// ascending, version descending, no duplicates), each block's last entry against the
    /// index, and the entry count against the footer. Problems are collected, not raised:
    /// a damaged block is reported and the scrub goes on with the next one.
    pub fn scrub(&self) -> Scrub {
        let mut sc = Scrub::default();
        let raw = |off: u64, len: u64| -> Result<Vec<u8>> {
            if !within(off, len, self.data_end) {
                return corrupt(format!("location {off}+{len} outside the table's {} data bytes", self.data_end));
            }
            let mut d = vec![0u8; len as usize];
            self.node.read(self.vfs.as_ref(), &self.path, off, &mut d)?;
            Ok(d)
        };
        // Every block's location and its index entry's last key and version.
        let mut locs: Vec<Option<(Loc, Vec<u8>, u64)>> = vec![];
        if self.top.is_empty() {
            for e in &self.flat {
                locs.push(Some((Loc { off: e.off, len: e.len, foff: e.foff, flen: e.flen }, e.last_key.clone(), e.last_ts)));
            }
        } else {
            for (p, t) in self.top.iter().enumerate() {
                let n = self.top.get(p + 1).map_or(self.nblocks, |x| x.first) - t.first;
                let part = raw(t.off, t.len).and_then(Block::filter).and_then(|b| {
                    let c = part_count(&b.data)?;
                    if c != n {
                        return corrupt(format!("index partition {p} has {c} entries, not {n}"));
                    }
                    let mut v = vec![];
                    for j in 0..c {
                        let (k, ts, l) = part_entry(&b.data, j)?;
                        v.push((l, k.to_vec(), ts));
                    }
                    if v.last().is_some_and(|(_, k, ts)| *k != t.last_key || *ts != t.last_ts) {
                        return corrupt(format!("index partition {p}: last entry differs from the top-level index"));
                    }
                    Ok(v)
                });
                match part {
                    Ok(v) => locs.extend(v.into_iter().map(Some)),
                    Err(e) => {
                        sc.problems.push(format!("index partition {p}: {e}"));
                        locs.extend((0..n).map(|_| None));
                    }
                }
            }
        }
        let mut prev: Option<(Vec<u8>, u64)> = None;
        for (i, l) in locs.into_iter().enumerate() {
            sc.blocks += 1;
            let Some((l, last_key, last_ts)) = l else {
                sc.problems.push(format!("block {i}: not reachable (its index partition is damaged)"));
                prev = None;
                continue;
            };
            let block = match raw(l.off, l.len).and_then(Block::parse) {
                Ok(b) => Arc::new(b),
                Err(e) => {
                    sc.problems.push(format!("block {i} at offset {}: {e}", l.off));
                    prev = None;
                    continue;
                }
            };
            let mut c = BlockCursor::new(block);
            let mut last: Option<(Vec<u8>, u64)> = None;
            loop {
                match c.decode_next() {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(e) => {
                        sc.problems.push(format!("block {i}: {e}"));
                        break;
                    }
                }
                sc.entries += 1;
                sc.max_ts = sc.max_ts.max(c.ts);
                if let Some((pk, pt)) = &prev
                    && cmp_ikey(pk, *pt, &c.key, c.ts) != Ordering::Less
                {
                    sc.problems.push(format!("block {i}: entry out of order (key {} version {} after key {} version {pt})", hexs(&c.key), c.ts, hexs(pk)));
                }
                if sc.smallest.is_none() {
                    sc.smallest = Some((c.key.clone(), c.ts));
                }
                prev = Some((c.key.clone(), c.ts));
                last = prev.clone();
            }
            match last {
                Some((k, t)) if k != last_key || t != last_ts => sc.problems.push(format!("block {i}: last entry differs from its index entry")),
                None => sc.problems.push(format!("block {i}: empty")),
                _ => {}
            }
            if l.flen > 0
                && let Err(e) = raw(l.foff, l.flen).and_then(Block::filter)
            {
                sc.problems.push(format!("filter partition of block {i}: {e}"));
            }
        }
        sc.largest = prev;
        if sc.entries != self.entries && sc.problems.is_empty() {
            sc.problems.push(format!("{} entries, the footer says {}", sc.entries, self.entries));
        }
        sc
    }

    /// Close the file and drop cached blocks (the table was deleted).
    pub fn forget(&self) {
        self.node.cache.forget_table(self.cache_id);
        self.node.forget_file(&self.path);
    }
}

/// What [`Table::scrub`] found.
#[derive(Debug, Default, Clone)]
pub struct Scrub {
    pub blocks: u64,
    pub entries: u64,
    pub max_ts: u64,
    pub smallest: Option<(Vec<u8>, u64)>,
    pub largest: Option<(Vec<u8>, u64)>,
    pub problems: Vec<String>,
}

/// A key in hexadecimal for reports.
pub fn hexs(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

/// Cursor over one table.
pub struct TableIter<'t> {
    table: &'t Table,
    block_no: usize,
    cur: Option<BlockCursor>,
    /// The index partition the last seek searched (format 3): a later seek into the same
    /// partition takes it from here, not from the shared cache.
    part: Option<(usize, Arc<Block>)>,
}

impl<'t> TableIter<'t> {
    pub fn new(table: &'t Table) -> TableIter<'t> {
        TableIter { table, block_no: 0, cur: None, part: None }
    }

    pub fn valid(&self) -> bool {
        self.cur.as_ref().is_some_and(|c| c.valid)
    }

    pub fn key(&self) -> &[u8] {
        &self.cur.as_ref().unwrap().key
    }

    pub fn ts(&self) -> u64 {
        self.cur.as_ref().unwrap().ts
    }

    pub fn value(&self) -> Option<&[u8]> {
        self.cur.as_ref().unwrap().value()
    }

    pub fn seek(&mut self, key: &[u8], ts: u64) -> Result<()> {
        let mut b = self.table.find_block_with(key, ts, &mut self.part)?;
        // The block the iterator is in: searched again in place (no cache lookup, no new
        // reference to the shared block).
        if b == self.block_no
            && let Some(c) = self.cur.as_mut()
        {
            if c.seek(key, ts)? {
                return Ok(());
            }
            b += 1;
        }
        self.cur = None;
        while b < self.table.nblocks {
            let mut c = BlockCursor::new(self.table.block_with(b, &mut self.part)?);
            if c.seek(key, ts)? {
                self.block_no = b;
                self.cur = Some(c);
                return Ok(());
            }
            b += 1;
        }
        Ok(())
    }

    pub fn seek_first(&mut self) -> Result<()> {
        self.cur = None;
        if self.table.nblocks == 0 {
            return Ok(());
        }
        let mut c = BlockCursor::new(self.table.block(0)?);
        if c.decode_next()? {
            self.block_no = 0;
            self.cur = Some(c);
        }
        Ok(())
    }

    // A fallible cursor step, not an Iterator.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<()> {
        let Some(c) = self.cur.as_mut() else {
            return Ok(());
        };
        if c.decode_next()? {
            return Ok(());
        }
        loop {
            self.block_no += 1;
            if self.block_no >= self.table.nblocks {
                self.cur = None;
                return Ok(());
            }
            let mut c = BlockCursor::new(self.table.block_with(self.block_no, &mut self.part)?);
            if c.decode_next()? {
                self.cur = Some(c);
                return Ok(());
            }
        }
    }
}

/// The node's block cache: [`BlockCache`] shards, each behind its own lock, a block in the
/// shard its (table, block) hashes to. One lock for every block read of every tree made
/// concurrent readers queue on it (seen in the benchmark's profiles: most of a listing's
/// time waiting for that mutex). A hit takes its shard's lock shared (the CLOCK credit and
/// the counters are atomics); an insertion or eviction takes it exclusively. A cache of
/// under 2 MiB stays one shard.
pub struct ShardedCache {
    shards: Vec<std::sync::RwLock<BlockCache>>,
}

impl ShardedCache {
    pub fn new(cap: usize) -> ShardedCache {
        let n = (cap / (1 << 20)).clamp(1, 64);
        ShardedCache { shards: (0..n).map(|_| std::sync::RwLock::new(BlockCache::new(cap / n))).collect() }
    }

    fn shard(&self, table: u64, block: u32) -> &std::sync::RwLock<BlockCache> {
        let h = (table.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(block).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)).rotate_left(29);
        &self.shards[(h % self.shards.len() as u64) as usize]
    }

    pub fn get(&self, table: u64, block: u32) -> Option<Arc<Block>> {
        self.shard(table, block).read().unwrap_or_else(|e| e.into_inner()).get(table, block)
    }

    pub fn put_prio(&self, table: u64, block: u32, b: Arc<Block>, prio: u8) {
        self.shard(table, block).write().unwrap_or_else(|e| e.into_inner()).put_prio(table, block, b, prio)
    }

    pub fn forget_table(&self, table: u64) {
        for s in &self.shards {
            s.write().unwrap_or_else(|e| e.into_inner()).forget_table(table);
        }
    }

    pub fn used(&self) -> usize {
        self.shards.iter().map(|s| s.read().unwrap_or_else(|e| e.into_inner()).used()).sum()
    }

    /// (hits, misses) over every shard.
    pub fn stats(&self) -> (u64, u64) {
        self.shards.iter().fold((0, 0), |(h, m), s| {
            let c = s.read().unwrap_or_else(|e| e.into_inner());
            (h + c.hits.total(), m + c.misses.load(AtomicOrdering::Relaxed))
        })
    }
}

/// A counter in 16 stripes of a cache line each; a thread adds to the stripe of its own
/// (a number given to each thread at its first add).
#[derive(Default)]
struct HitStripes([Stripe; 16]);

#[derive(Default)]
#[repr(align(128))]
struct Stripe(AtomicU64);

impl HitStripes {
    fn add(&self) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        thread_local! {
            static MINE: usize = (NEXT.fetch_add(1, AtomicOrdering::Relaxed) % 16) as usize;
        }
        MINE.with(|&i| self.0[i].0.fetch_add(1, AtomicOrdering::Relaxed));
    }

    fn total(&self) -> u64 {
        self.0.iter().map(|s| s.0.load(AtomicOrdering::Relaxed)).sum()
    }
}

/// Cache of decoded blocks, bounded in bytes, with CLOCK (second-chance) replacement:
/// a hit only sets a reference bit, so hot reads cost a hash lookup.
pub struct BlockCache {
    cap: usize,
    used: usize,
    map: FxHashMap<(u64, u32), usize>,
    slots: Vec<Slot>,
    hand: usize,
    free: Vec<usize>,
    /// Hits, counted in stripes: one counter written by every reader on every hit made
    /// that counter's cache line the readers' meeting point (each hit a cross-core write).
    hits: HitStripes,
    pub misses: AtomicU64,
}

struct Slot {
    key: (u64, u32),
    block: Option<Arc<Block>>,
    /// CLOCK credit: set on use to the entry's priority, decremented by the hand.
    credit: AtomicU8,
    prio: u8,
}

impl BlockCache {
    pub fn new(cap: usize) -> BlockCache {
        BlockCache { cap, used: 0, map: FxHashMap::default(), slots: vec![], hand: 0, free: vec![], hits: HitStripes::default(), misses: AtomicU64::new(0) }
    }

    pub fn get(&self, table: u64, block: u32) -> Option<Arc<Block>> {
        match self.map.get(&(table, block)) {
            Some(&i) => {
                let s = &self.slots[i];
                if s.credit.load(AtomicOrdering::Relaxed) != s.prio {
                    s.credit.store(s.prio, AtomicOrdering::Relaxed);
                }
                self.hits.add();
                s.block.clone()
            }
            None => {
                self.misses.fetch_add(1, AtomicOrdering::Relaxed);
                None
            }
        }
    }

    fn evict_one(&mut self) -> bool {
        let n = self.slots.len();
        for _ in 0..(FILTER_PRIO as usize + 1) * n + 1 {
            if n == 0 {
                return false;
            }
            let i = self.hand % n;
            self.hand = (self.hand + 1) % n;
            let s = &mut self.slots[i];
            if s.block.is_none() {
                continue;
            }
            let c = s.credit.get_mut();
            if *c > 0 {
                *c -= 1;
                continue;
            }
            let b = s.block.take().unwrap();
            self.used -= b.mem_size();
            self.map.remove(&s.key);
            self.free.push(i);
            return true;
        }
        false
    }

    pub fn put(&mut self, table: u64, block: u32, b: Arc<Block>) {
        self.put_prio(table, block, b, 1)
    }

    /// Insert with a priority (CLOCK sweeps survived without use).
    pub fn put_prio(&mut self, table: u64, block: u32, b: Arc<Block>, prio: u8) {
        if let Some(&i) = self.map.get(&(table, block)) {
            if let Some(old) = self.slots[i].block.replace(b.clone()) {
                self.used -= old.mem_size();
            }
            self.used += b.mem_size();
            return;
        }
        let size = b.mem_size();
        while self.used + size > self.cap && self.evict_one() {}
        let slot = Slot { key: (table, block), block: Some(b), credit: AtomicU8::new(prio - 1), prio };
        let i = match self.free.pop() {
            Some(i) => {
                self.slots[i] = slot;
                i
            }
            None => {
                self.slots.push(slot);
                self.slots.len() - 1
            }
        };
        self.map.insert((table, block), i);
        self.used += size;
    }

    /// Drop every block of a table (after it was deleted).
    pub fn forget_table(&mut self, table: u64) {
        for i in 0..self.slots.len() {
            if self.slots[i].key.0 == table
                && let Some(b) = self.slots[i].block.take()
            {
                self.used -= b.mem_size();
                self.map.remove(&self.slots[i].key);
                self.free.push(i);
            }
        }
    }

    pub fn used(&self) -> usize {
        self.used
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SimVfs;
    use crate::vfs::Vfs;

    #[test]
    fn build_read_seek() {
        let vfs = SimVfs::new(1);
        let mut b = TableBuilder::new(256, 10);
        let mut want = vec![];
        for i in 0..2000u32 {
            let k = format!("key{:06}", i).into_bytes();
            for ts in [30u64, 20, 10] {
                let v = if i % 7 == 0 && ts == 30 { None } else { Some(format!("v{i}-{ts}").into_bytes()) };
                b.add(&k, ts, v.as_deref());
                want.push((k.clone(), ts, v));
            }
        }
        let (bytes, meta) = b.finish(9);
        assert_eq!(meta.entries, 6000);
        let mut f = vfs.create("t").unwrap();
        f.append(&bytes).unwrap();
        f.sync().unwrap();
        let v: Arc<dyn Vfs> = vfs.clone();
        let t = Table::open(9, v, "t", Node::new(1 << 16, 8, usize::MAX)).unwrap();
        let mut it = TableIter::new(&t);
        it.seek_first().unwrap();
        for (k, ts, v) in &want {
            assert!(it.valid());
            assert_eq!(it.key(), k.as_slice());
            assert_eq!(it.ts(), *ts);
            assert_eq!(it.value(), v.as_deref());
            it.next().unwrap();
        }
        assert!(!it.valid());
        assert_eq!(t.get(b"key000005", 25).unwrap(), Some(Some(b"v5-20".to_vec())));
        assert_eq!(t.get(b"key000007", 99).unwrap(), Some(None));
        assert_eq!(t.get(b"key000005", 5).unwrap(), None);
        assert_eq!(t.get(b"nokey", 99).unwrap(), None);
        it.seek(b"key0010", u64::MAX).unwrap();
        assert_eq!(it.key(), b"key001000");
        // Several index partitions; every version found through both levels.
        assert!(t.top.len() > 2, "{} partitions", t.top.len());
        assert!(t.mem_size() < 1024, "{}", t.mem_size());
        for (k, ts, v) in &want {
            assert_eq!(t.get(k, *ts).unwrap(), Some(v.clone()));
            it.seek(k, *ts).unwrap();
            assert_eq!((it.key(), it.ts()), (k.as_slice(), *ts));
        }
        // Same input, same bytes.
        let mut b2 = TableBuilder::new(256, 10);
        for (k, ts, v) in &want {
            b2.add(k, *ts, v.as_deref());
        }
        assert_eq!(b2.finish(9).0, bytes);
    }

    #[test]
    fn corruption_is_detected() {
        let vfs = SimVfs::new(2);
        let mut b = TableBuilder::new(128, 10);
        for i in 0..200u32 {
            b.add(format!("k{i:05}").as_bytes(), 1, Some(b"value"));
        }
        let (mut bytes, _) = b.finish(1);
        bytes[40] ^= 0x10;
        let mut f = vfs.create("t").unwrap();
        f.append(&bytes).unwrap();
        let v: Arc<dyn Vfs> = vfs.clone();
        let t = Table::open(1, v, "t", Node::new(1 << 16, 8, usize::MAX)).unwrap();
        let mut it = TableIter::new(&t);
        assert!(matches!(it.seek_first(), Err(crate::Error::Corruption(_))));
    }

    /// A format-2 table (one index block) made from a format-3 one: same data blocks and
    /// filters, the partitions' entries as one index.
    fn as_format2(bytes: &[u8], t: &Table) -> Vec<u8> {
        let first_part = t.top[0].off as usize;
        let mut out = bytes[..first_part].to_vec();
        let mut index = vec![];
        for i in 0..t.nblocks {
            let p = t.top.partition_point(|x| x.first <= i) - 1;
            let b = t.part(p).unwrap();
            let (k, ts, l) = part_entry(&b.data, i - t.top[p].first).unwrap();
            put_varint(&mut index, k.len() as u64);
            index.extend_from_slice(k);
            index.extend_from_slice(&ts.to_le_bytes());
            for v in [l.off, l.len, l.foff, l.flen] {
                put_varint(&mut index, v);
            }
        }
        let c = crc32c(&index);
        index.extend_from_slice(&c.to_le_bytes());
        let ioff = out.len() as u64;
        out.extend_from_slice(&index);
        let mut f = vec![];
        for v in [ioff, index.len() as u64, 0, 0, t.entries, t.max_ts, MAGIC2] {
            f.extend_from_slice(&v.to_le_bytes());
        }
        let c = crc32c(&f);
        f.extend_from_slice(&c.to_le_bytes());
        f.resize(FOOTER, 0);
        out.extend_from_slice(&f);
        out
    }

    #[test]
    fn format2_tables_still_read() {
        let vfs = SimVfs::new(3);
        let mut b = TableBuilder::new(128, 10);
        for i in 0..3000u32 {
            b.add(format!("k{i:06}").as_bytes(), 1, Some(format!("value{i}").as_bytes()));
        }
        let (bytes, _) = b.finish(1);
        let v: Arc<dyn Vfs> = vfs.clone();
        let node = Node::new(1 << 16, 8, usize::MAX);
        let mut f3 = vfs.create("t3").unwrap();
        f3.append(&bytes).unwrap();
        let t3 = Table::open(1, v.clone(), "t3", node.clone()).unwrap();
        let old = as_format2(&bytes, &t3);
        let mut f = vfs.create("t2").unwrap();
        f.append(&old).unwrap();
        let t2 = Table::open(2, v, "t2", node).unwrap();
        assert!(t2.top.is_empty() && t2.nblocks == t3.nblocks);
        for i in (0..3000u32).step_by(7) {
            let k = format!("k{i:06}");
            assert_eq!(t2.get(k.as_bytes(), 5).unwrap(), Some(Some(format!("value{i}").into_bytes())));
        }
        let mut it = TableIter::new(&t2);
        it.seek_first().unwrap();
        let mut n = 0;
        while it.valid() {
            n += 1;
            it.next().unwrap();
        }
        assert_eq!(n, 3000);
    }

    /// One table iterator used for a random mix of seeks (forward and backward, inside its
    /// block, its index partition or elsewhere) and steps lands where a fresh iterator's
    /// seek lands: it keeps its index partition and reseeks its own block in place, and must
    /// never answer from a partition or block it should have left. Model: the sorted
    /// entries. Tables of several index partitions (format 3) and the same in format 2.
    #[test]
    fn a_reused_table_iterator_lands_where_a_fresh_one_does() {
        for seed in 1..=6u64 {
            let vfs = SimVfs::new(seed);
            let mut r = crate::rng::Rng::new(seed);
            let mut b = TableBuilder::new(128, 10);
            // Keys with several versions each (newest first within a key, as stored).
            let mut model: Vec<(Vec<u8>, u64, Vec<u8>)> = vec![];
            for i in 0..6000u32 {
                let k = format!("k{:06}", i * 3).into_bytes();
                for ts in (1..=1 + r.below(3)).rev() {
                    let v = format!("v{i}.{ts}").into_bytes();
                    b.add(&k, ts * 10, Some(&v));
                    model.push((k.clone(), ts * 10, v));
                }
            }
            let (bytes, _) = b.finish(1);
            let v: Arc<dyn Vfs> = vfs.clone();
            let node = Node::new(1 << 20, 8, usize::MAX);
            let mut f3 = vfs.create("t3").unwrap();
            f3.append(&bytes).unwrap();
            let t3 = Table::open(1, v.clone(), "t3", node.clone()).unwrap();
            assert!(t3.top.len() >= 4, "several index partitions: {}", t3.top.len());
            let old = as_format2(&bytes, &t3);
            let mut f2 = vfs.create("t2").unwrap();
            f2.append(&old).unwrap();
            let t2 = Table::open(2, v, "t2", node).unwrap();
            for t in [&t3, &t2] {
                let at = |it: &TableIter| it.valid().then(|| (it.key().to_vec(), it.ts(), it.value().map(<[u8]>::to_vec)));
                let mut it = TableIter::new(t);
                for _ in 0..3000 {
                    if r.below(4) == 0 {
                        let before = at(&it);
                        it.next().unwrap();
                        // The model's entry after the one the iterator was at.
                        if let Some((k, ts, _)) = before {
                            let i = model.partition_point(|(mk, mt, _)| cmp_ikey(mk, *mt, &k, ts) != Ordering::Greater);
                            let want = model.get(i).map(|(k, t, v)| (k.clone(), *t, Some(v.clone())));
                            assert_eq!(at(&it), want, "seed {seed}: step after {k:?}@{ts}");
                        }
                        continue;
                    }
                    // Near the current position (same block or partition) or anywhere.
                    let base = match at(&it) {
                        Some((k, _, _)) if r.below(2) == 0 => String::from_utf8(k[1..].to_vec()).unwrap().parse::<i64>().unwrap(),
                        _ => r.below(18_100) as i64,
                    };
                    let target = (base + r.below(400) as i64 - 150).max(0);
                    let key = format!("k{target:06}").into_bytes();
                    let ts = [u64::MAX, 25, 15, 5][r.below(4) as usize];
                    it.seek(&key, ts).unwrap();
                    let mut fresh = TableIter::new(t);
                    fresh.seek(&key, ts).unwrap();
                    let i = model.partition_point(|(mk, mt, _)| cmp_ikey(mk, *mt, &key, ts) == Ordering::Less);
                    let want = model.get(i).map(|(k, t, v)| (k.clone(), *t, Some(v.clone())));
                    assert_eq!(at(&fresh), want, "seed {seed}: fresh seek {key:?}@{ts}");
                    assert_eq!(at(&it), want, "seed {seed}: reused seek {key:?}@{ts}");
                }
            }
        }
    }

    #[test]
    fn damaged_index_partition_is_detected() {
        let vfs = SimVfs::new(4);
        let mut b = TableBuilder::new(128, 10);
        for i in 0..3000u32 {
            b.add(format!("k{i:06}").as_bytes(), 1, Some(b"value"));
        }
        let (mut bytes, _) = b.finish(1);
        let v: Arc<dyn Vfs> = vfs.clone();
        let node = Node::new(1 << 16, 8, usize::MAX);
        let off = Table::open_written(1, v.clone(), "x", node.clone(), &bytes).unwrap().top[1].off as usize;
        bytes[off + 3] ^= 0x40;
        let mut f = vfs.create("t").unwrap();
        f.append(&bytes).unwrap();
        let t = Table::open(1, v, "t", node).unwrap();
        let r = t.get(format!("k{:06}", 2999).as_bytes(), 5);
        let r2 = (0..3000u32).find_map(|i| t.get(format!("k{i:06}").as_bytes(), 5).err());
        assert!(matches!(r, Err(crate::Error::Corruption(_))) || matches!(r2, Some(crate::Error::Corruption(_))));
    }

    /// Resident index memory of one large table, format 3 against the format-2 layout of
    /// the same table (docs/memory-model.md). `cargo test --release -p oliviadb-core
    /// index_memory -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn index_memory_of_a_large_table() {
        let vfs = SimVfs::new(5);
        let mut b = TableBuilder::new(16 << 10, 10);
        let n = 1_700_000u64; // ~256 MiB of 40-byte keys and 110-byte values
        let val = vec![b'v'; 110];
        for i in 0..n {
            b.add(format!("range-0001/customer/{i:020}").as_bytes(), 1, Some(&val));
        }
        let (bytes, _) = b.finish(1);
        let v: Arc<dyn Vfs> = vfs.clone();
        let mut f = vfs.create("t").unwrap();
        f.append(&bytes).unwrap();
        let node = Node::new(64 << 20, 8, usize::MAX);
        let t3 = Table::open(1, v.clone(), "t", node.clone()).unwrap();
        let old = as_format2(&bytes, &t3);
        let mut f = vfs.create("t2").unwrap();
        f.append(&old).unwrap();
        let t2 = Table::open(2, v, "t2", node).unwrap();
        println!(
            "table {} MiB, {} blocks, {} index partitions; resident index: format 3 {} KiB, format 2 {} KiB",
            bytes.len() >> 20,
            t3.nblocks,
            t3.top.len(),
            t3.mem_size() >> 10,
            t2.mem_size() >> 10
        );
    }

    /// The sharded cache answers as one cache: what was put is found, a forgotten table's
    /// blocks are gone, the bytes used add up, and hits and misses are counted.
    #[test]
    fn sharded_cache() {
        let c = ShardedCache::new(64 << 20);
        assert!(c.shards.len() > 1);
        // A block of no entries, its one restart point at the end (n padding bytes in front).
        let blk = |n: u8| {
            let mut d = vec![0u8; n as usize];
            d.extend_from_slice(&u32::from(n).to_le_bytes());
            d.extend_from_slice(&1u32.to_le_bytes());
            let crc = crc32c(&d);
            d.extend_from_slice(&crc.to_le_bytes());
            Arc::new(Block::parse(d).unwrap())
        };
        for t in 1..=3u64 {
            for b in 0..40u32 {
                c.put_prio(t, b, blk(b as u8), 1);
            }
        }
        assert!(c.get(2, 7).is_some());
        assert!(c.get(9, 7).is_none());
        let used = c.used();
        c.forget_table(2);
        assert!((0..40).all(|b| c.get(2, b).is_none()));
        assert!((0..40).all(|b| c.get(3, b).is_some()));
        assert!(c.used() < used);
        assert_eq!(c.stats(), (41, 41));
    }
}
