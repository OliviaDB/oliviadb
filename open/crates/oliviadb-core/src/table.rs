// SPDX-License-Identifier: Apache-2.0
//! Immutable sorted tables (`t-<id>.sst`).
//!
//! ```text
//! [data block, its filter partition]... [index partition]... [top-level index] [footer: 64 bytes]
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
use crate::fxhash::{FxHashMap, FxHashSet};
use crate::node::Node;
use crate::vfs::Vfs;
use std::cmp::Ordering;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering as AtomicOrdering};

/// Format 2: one index block, held in memory while the table is open.
pub const MAGIC2: u64 = 0x3230_4C42_5442_4448; // "HDBTBL02" little-endian
/// Format 3 (written): a two-level index, partitions paged through the node cache.
pub const MAGIC: u64 = 0x3330_4C42_5442_4448; // "HDBTBL03" little-endian
/// Format 4: format 3 whose data blocks end in a codec trailer (`HDBTBL04`).
pub const MAGIC4: u64 = 0x3430_4C42_5442_4448;

/// How data blocks are stored (`spec/storage-format.md`, "Data block"). The codec of a block
/// is recorded in the block, so a table may mix them and a reader needs no option.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Codec {
    /// Stored as they are (format 3 tables, byte for byte).
    #[default]
    None,
    /// LZ4 block format (lz4_flex 0.14.2, pinned: the same entries give the same bytes).
    Lz4,
}

impl Codec {
    const ID_NONE: u8 = 0;
    const ID_LZ4: u8 = 1;
    /// The codec trailer of a format 4 block: `ulen:u32 codec:u8 crc:u32`.
    const TRAILER: usize = 9;

    pub fn name(self) -> &'static str {
        match self {
            Codec::None => "none",
            Codec::Lz4 => "lz4",
        }
    }

    pub fn parse(s: &str) -> Option<Codec> {
        match s.to_ascii_lowercase().as_str() {
            "none" | "off" => Some(Codec::None),
            "lz4" => Some(Codec::Lz4),
            _ => None,
        }
    }

    /// Like [`Codec::parse`], with an error that says what is accepted (`zstd` is reserved, not
    /// offered: spec/storage-format.md, codec id 2).
    pub fn parse_named(s: &str) -> std::result::Result<Codec, String> {
        Codec::parse(s).ok_or_else(|| {
            if s.eq_ignore_ascii_case("zstd") {
                format!("table compression {s:?}: zstd is reserved and not offered in this release (none or lz4)")
            } else {
                format!("table compression {s:?}: not a codec (none or lz4)")
            }
        })
    }

    /// The process default for tables written from now on: set by the server configuration
    /// (`compression`) before any tree is opened; unset, `OLIVIADB_TABLE_COMPRESSION`, else `none`.
    pub fn set_process_default(c: Codec) {
        PROCESS_CODEC.store(c as u8 + 1, AtomicOrdering::Relaxed);
    }

    /// The codec a tree opened now gets by default.
    pub fn process_default() -> Codec {
        match PROCESS_CODEC.load(AtomicOrdering::Relaxed) {
            1 => Codec::None,
            2 => Codec::Lz4,
            _ => std::env::var("OLIVIADB_TABLE_COMPRESSION").ok().and_then(|v| Codec::parse(&v)).unwrap_or_default(),
        }
    }

    /// The environment variable, refused when it names no codec (the server checks it at start,
    /// so a typo does not silently mean `none`).
    pub fn from_env() -> std::result::Result<Option<Codec>, String> {
        match std::env::var("OLIVIADB_TABLE_COMPRESSION") {
            Ok(v) if !v.is_empty() => Codec::parse_named(&v).map(Some).map_err(|e| format!("OLIVIADB_TABLE_COMPRESSION: {e}")),
            _ => Ok(None),
        }
    }
}
static PROCESS_CODEC: AtomicU8 = AtomicU8::new(0);
/// Target size of an index partition (a partition is closed before it would exceed it).
const PART_TARGET: usize = 4096;
/// Data blocks (with their filter partition) and index partitions of a table whose block size is
/// at least this start at a multiple of it, the padding between them zeros no reader looks at: a
/// lookup's reads then touch the pages of the disk a block's size needs, not one more at each
/// end (a block of 4 KiB at a random offset lies on two or three 4 KiB pages), and a block with
/// its filter is one page.
const ALIGN: usize = 4096;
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

/// A data block written: (last key, last version, offset, length, filter offset, filter length).
type FinishedBlock = (Vec<u8>, u64, u64, u64, u64, u64);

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
    codec: Codec,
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
            codec: Codec::None,
        }
    }

    /// Store data blocks with `codec`. With a codec the table is format 4 and its data blocks
    /// are packed (not padded to pages: a block of 4 KiB that compresses to 2 KiB takes 2 KiB)
    /// and close when they reach the block size uncompressed.
    pub fn with_codec(mut self, codec: Codec) -> TableBuilder {
        self.codec = codec;
        self
    }

    fn packed(&self) -> bool {
        self.codec != Codec::None
    }

    /// Add an entry; entries must arrive in internal-key order.
    pub fn add(&mut self, key: &[u8], ts: u64, val: Option<&[u8]>) {
        if self.entries > 0 {
            debug_assert_eq!(cmp_ikey(&self.last_key, self.last_ts, key, ts), Ordering::Less);
        }
        if self.aligned() && !self.packed() && self.in_block > 0 {
            // Close the block when this entry would not leave it, with its trailer and its
            // filter, within the block size: the unit starts at a page and ends within it.
            let vl = |n: usize| {
                if n < 128 {
                    1
                } else if n < 16384 {
                    2
                } else {
                    5
                }
            };
            let entry = 2 * vl(key.len()) + vl(val.map_or(0, |v| v.len() + 1)) + 8 + key.len() + val.map_or(0, |v| v.len());
            let restart_slots = self.restarts.len() + usize::from(self.in_block.is_multiple_of(RESTART_EVERY));
            let filter = (self.hashes.len() + 1) * self.bits_per_key / 8 + 9 + 4;
            if self.block.len() + entry + 4 * restart_slots + 8 + filter > self.block_size {
                self.finish_block();
            }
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
        if (!self.aligned() || self.packed()) && self.block.len() >= self.block_size {
            self.finish_block();
        }
    }

    /// Whether blocks and partitions start at multiples of [`ALIGN`].
    fn aligned(&self) -> bool {
        self.block_size >= ALIGN
    }

    /// Zero bytes up to the next multiple of [`ALIGN`] (aligned tables).
    fn pad(&mut self) {
        if self.aligned() {
            let to = self.out.len().next_multiple_of(ALIGN);
            self.out.resize(to, 0);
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
        if self.packed() {
            // Codec trailer; the checksum covers the bytes as stored (compressed), so damage
            // is found before anything is decompressed.
            let ulen = self.block.len();
            let mut stored = match self.codec {
                Codec::Lz4 => lz4_flex::compress(&self.block),
                Codec::None => unreachable!(),
            };
            let id = if stored.len() < ulen {
                Codec::ID_LZ4
            } else {
                stored = std::mem::take(&mut self.block);
                Codec::ID_NONE
            };
            stored.extend_from_slice(&(ulen as u32).to_le_bytes());
            stored.push(id);
            let crc = crc32c(&stored);
            stored.extend_from_slice(&crc.to_le_bytes());
            self.block = stored;
        } else {
            let crc = crc32c(&self.block);
            self.block.extend_from_slice(&crc.to_le_bytes());
        }
        if !self.packed() {
            self.pad();
        }
        let off = self.out.len() as u64;
        self.out.extend_from_slice(&self.block);
        // The block's filter partition follows it (one page with the block when they fit).
        let mut f = bloom_build(&self.hashes, self.bits_per_key);
        let fcrc = crc32c(&f);
        f.extend_from_slice(&fcrc.to_le_bytes());
        let foff = self.out.len() as u64;
        self.out.extend_from_slice(&f);
        self.blocks.push((self.last_key.clone(), self.last_ts, off, self.block.len() as u64, foff, f.len() as u64));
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
        // Index partitions: entries, then each entry's offset, the count and a CRC.
        let mut index = vec![];
        let mut part = vec![];
        let mut offs: Vec<u32> = vec![];
        let mut first = 0usize;
        let nblocks = blocks.len();
        for (b, (last_key, last_ts, off, len, foff, flen)) in blocks.iter().enumerate() {
            let mut e = vec![];
            put_varint(&mut e, last_key.len() as u64);
            e.extend_from_slice(last_key);
            e.extend_from_slice(&last_ts.to_le_bytes());
            put_varint(&mut e, *off);
            put_varint(&mut e, *len);
            put_varint(&mut e, *foff);
            put_varint(&mut e, *flen);
            // An aligned table closes a partition before it would pass the target, so that it
            // is one page; the first entry always goes in.
            let aligned = self.block_size >= ALIGN;
            if aligned && !offs.is_empty() && part.len() + e.len() + 4 * (offs.len() + 1) + 8 > PART_TARGET {
                flush_partition(&mut self.out, aligned, &mut part, &mut offs, &mut index, &blocks[b - 1], &mut first, b - 1);
            }
            offs.push(part.len() as u32);
            part.extend_from_slice(&e);
            if (!aligned && part.len() >= PART_TARGET) || b + 1 == nblocks {
                flush_partition(&mut self.out, aligned, &mut part, &mut offs, &mut index, &blocks[b], &mut first, b);
            }
        }
        let icrc = crc32c(&index);
        index.extend_from_slice(&icrc.to_le_bytes());
        let index_off = self.out.len() as u64;
        self.out.extend_from_slice(&index);
        let mut f = Vec::with_capacity(FOOTER);
        for v in [index_off, index.len() as u64, nblocks as u64, 0, self.entries, self.max_ts, if self.packed() { MAGIC4 } else { MAGIC }] {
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

/// Write the index partition `part` (its entries; the offsets of `offs`, the count and the checksum
/// are added) and its entry in the top-level `index`; `last` is the partition's last block, number
/// `last_no`.
#[allow(clippy::too_many_arguments)]
fn flush_partition(
    out: &mut Vec<u8>,
    aligned: bool,
    part: &mut Vec<u8>,
    offs: &mut Vec<u32>,
    index: &mut Vec<u8>,
    last: &FinishedBlock,
    first: &mut usize,
    last_no: usize,
) {
    for o in offs.iter() {
        part.extend_from_slice(&o.to_le_bytes());
    }
    part.extend_from_slice(&(offs.len() as u32).to_le_bytes());
    let c = crc32c(part);
    part.extend_from_slice(&c.to_le_bytes());
    if aligned {
        let to = out.len().next_multiple_of(ALIGN);
        out.resize(to, 0);
    }
    let poff = out.len() as u64;
    out.extend_from_slice(part);
    // Top level: the partition's last key and version, place, first block.
    put_varint(index, last.0.len() as u64);
    index.extend_from_slice(&last.0);
    index.extend_from_slice(&last.1.to_le_bytes());
    put_varint(index, poff);
    put_varint(index, part.len() as u64);
    put_varint(index, *first as u64);
    *first = last_no + 1;
    part.clear();
    offs.clear();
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
    /// An index partition's search keys (last key, version), decoded once when the partition
    /// is read: a block search compares these. The block's location stays in the raw bytes
    /// ([`part_entry`]) and is decoded for the one entry found (16 bytes an entry here, where
    /// the whole entry decoded took 48 and made the partition 2.5 times its size in the cache).
    parts: Vec<PartKey>,
}

/// The search key of an index partition's entry: its last key in the partition's data, and
/// the last version.
#[derive(Clone, Copy)]
struct PartKey {
    key: u32,
    key_len: u32,
    ts: u64,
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
    /// A data block as stored. `trailer`: format 4 (codec trailer), else format 2 or 3.
    fn parse(data: Vec<u8>, trailer: bool) -> Result<Block> {
        let mut data = if trailer { Block::unpack(data)? } else { data };
        if data.len() < 8 {
            return corrupt("table: block too short");
        }
        let n = data.len();
        if n > u32::MAX as usize {
            return corrupt("table: block too large");
        }
        if !trailer {
            let crc = u32::from_le_bytes(data[n - 4..].try_into().unwrap());
            if crc32c(&data[..n - 4]) != crc {
                return corrupt("table: block checksum mismatch");
            }
        } else {
            // `unpack` verified the stored bytes and left the block body (entries, restarts,
            // count), followed by 4 bytes so the layout below is the same for both formats.
            data.extend_from_slice(&[0; 4]);
        }
        let n = data.len();
        let count = u32::from_le_bytes(data[n - 8..n - 4].try_into().unwrap()) as usize;
        let Some(rs) = count.checked_mul(4).and_then(|b| b.checked_add(8)).and_then(|t| n.checked_sub(t)) else {
            return corrupt("table: bad restart count");
        };
        if count == 0 {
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
            let unshared = usize::try_from(get_varint(d, &mut p)?).map_err(|_| Error::Corruption("table: bad restart key length".into()))?;
            let vl = usize::try_from(get_varint(d, &mut p)?).map_err(|_| Error::Corruption("table: bad restart value length".into()))?;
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

    /// A format 4 block: the checksum over the stored bytes first, then the codec, the
    /// declared size (bounded before it is allocated) and the decompression.
    fn unpack(mut data: Vec<u8>) -> Result<Vec<u8>> {
        let n = data.len();
        if n < Codec::TRAILER {
            return corrupt("table: block too short");
        }
        let crc = u32::from_le_bytes(data[n - 4..].try_into().unwrap());
        if crc32c(&data[..n - 4]) != crc {
            return corrupt("table: block checksum mismatch");
        }
        let id = data[n - 5];
        let ulen = u32::from_le_bytes(data[n - 9..n - 5].try_into().unwrap()) as usize;
        data.truncate(n - Codec::TRAILER);
        match id {
            Codec::ID_NONE if data.len() == ulen => Ok(data),
            Codec::ID_NONE => corrupt("table: stored block size differs from its declared size"),
            Codec::ID_LZ4 => {
                // An LZ4 block expands at most 255 times (and a block is far below 1 GiB).
                if ulen > 1 << 30 || ulen > data.len().saturating_mul(255) {
                    return corrupt(format!("table: block declares {ulen} bytes uncompressed from {} stored", data.len()));
                }
                match lz4_flex::decompress(&data, ulen) {
                    Ok(d) if d.len() == ulen => Ok(d),
                    _ => corrupt("table: block does not decompress"),
                }
            }
            other => corrupt(format!("table: unknown block codec {other}")),
        }
    }

    /// An index partition held in the cache (checksum verified), its entries decoded.
    fn index_part(data: Vec<u8>) -> Result<Block> {
        let mut b = Block::filter(data)?;
        if b.data.len() > u32::MAX as usize {
            return corrupt("table: index partition too large");
        }
        let n = part_count(&b.data)?;
        let mut parts = Vec::with_capacity(n);
        for j in 0..n {
            let (k, ts, _) = part_entry(&b.data, j)?;
            let key = k.as_ptr() as usize - b.data.as_ptr() as usize;
            parts.push(PartKey { key: key as u32, key_len: k.len() as u32, ts });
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
            + self.parts.len() * std::mem::size_of::<PartKey>()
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
        let shared = usize::try_from(get_varint(d, &mut p)?).map_err(|_| Error::Corruption("table: bad prefix length".into()))?;
        let unshared = usize::try_from(get_varint(d, &mut p)?).map_err(|_| Error::Corruption("table: bad key length".into()))?;
        let vl = usize::try_from(get_varint(d, &mut p)?).map_err(|_| Error::Corruption("table: bad value length".into()))?;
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
    /// Format 4: data blocks end in a codec trailer.
    trailer: bool,
}

/// Does `len` bytes at `off` end at or before `end` (without overflow)?
fn within(off: u64, len: u64, end: u64) -> bool {
    off.checked_add(len).is_some_and(|e| e <= end)
}

/// One entry of an index partition: (last key, last version, location).
fn part_entry(data: &[u8], j: usize) -> Result<(&[u8], u64, Loc)> {
    let n = data.len();
    let count = part_count(data)?;
    if j >= count {
        return corrupt("table: index partition entry out of range");
    }
    let ob = n - 4 - 4 * count;
    let mut p = u32::from_le_bytes(data[ob + 4 * j..ob + 4 * j + 4].try_into().unwrap()) as usize;
    if p >= ob {
        return corrupt("table: index partition offset out of range");
    }
    let body = &data[..ob];
    let kl = usize::try_from(get_varint(body, &mut p)?).map_err(|_| Error::Corruption("table: bad index partition key length".into()))?;
    let key = get_bytes(body, &mut p, kl)?;
    let ts = get_u64(body, &mut p)?;
    let off = get_varint(body, &mut p)?;
    let len = get_varint(body, &mut p)?;
    let foff = get_varint(body, &mut p)?;
    let flen = get_varint(body, &mut p)?;
    Ok((key, ts, Loc { off, len, foff, flen }))
}

fn part_count(data: &[u8]) -> Result<usize> {
    let n = data.len();
    if n < 4 {
        return corrupt("table: index partition too short");
    }
    let c = u32::from_le_bytes(data[n - 4..].try_into().unwrap()) as usize;
    if c.checked_mul(4).and_then(|b| b.checked_add(4)).is_none_or(|t| t > n) {
        return corrupt("table: index partition count out of range");
    }
    Ok(c)
}

const FILTER_TAG: u32 = 1 << 31;
const PART_TAG: u32 = 1 << 30;
/// CLOCK sweeps a filter partition survives without being used (data blocks: 1).
const FILTER_PRIO: u8 = 4;
/// The same for an index partition. Round 15 raised it to 8 and a warm batch-update then read 7.8 KB per
/// update from disk instead of 5.1 (about 90 MB of partitions held in a 128 MB cache), so it stays at the
/// filters' level.
const PART_PRIO: u8 = 4;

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
        let nblocks3 = usize::try_from(get_u64(&f, &mut p)?).map_err(|_| Error::Corruption(format!("table {id}: block count out of range")))?;
        let _ = get_u64(&f, &mut p)?;
        let entries = get_u64(&f, &mut p)?;
        let max_ts = get_u64(&f, &mut p)?;
        let magic = get_u64(&f, &mut p)?;
        if magic != MAGIC && magic != MAGIC2 && magic != MAGIC4 {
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
        let ibody = &idx[..n - 4];
        let mut p = 0;
        while p < ibody.len() {
            let kl = usize::try_from(get_varint(ibody, &mut p)?).map_err(|_| Error::Corruption(format!("table {id}: bad index key length")))?;
            let last_key = get_bytes(ibody, &mut p, kl)?.to_vec();
            let last_ts = get_u64(ibody, &mut p)?;
            if magic == MAGIC2 {
                let off = get_varint(ibody, &mut p)?;
                let len = get_varint(ibody, &mut p)?;
                let foff = get_varint(ibody, &mut p)?;
                let flen = get_varint(ibody, &mut p)?;
                if !within(off, len, index_off) || !within(foff, flen, index_off) {
                    return corrupt(format!("table {id}: bad index entry"));
                }
                flat.push(IndexEntry { last_key, last_ts, off, len, foff, flen });
            } else {
                let off = get_varint(ibody, &mut p)?;
                let len = get_varint(ibody, &mut p)?;
                let first = usize::try_from(get_varint(ibody, &mut p)?).map_err(|_| Error::Corruption(format!("table {id}: bad top-level index entry")))?;
                if !within(off, len, index_off) || first >= nblocks3 || top.last().is_some_and(|t: &TopEntry| t.first >= first) {
                    return corrupt(format!("table {id}: bad top-level index entry"));
                }
                top.push(TopEntry { last_key, last_ts, off, len, first });
            }
        }
        if magic != MAGIC2 {
            // Spec storage-format.md ("Index partition"): each partition entry is at least 17 bytes
            // (1-byte key len + 8-byte ts + four 1-byte varints + 4-byte offset) and each partition
            // ends with 8 bytes (4-byte count + 4-byte crc). Check both the whole table's block
            // count and each partition's block span against their byte sizes before anything
            // reserves memory for them.
            const MIN_PART_ENTRY: u64 = 17;
            const PART_OVERHEAD: u64 = 8;
            if nblocks3 == 0 {
                if !top.is_empty() {
                    return corrupt(format!("table {id}: top-level index entries in empty table"));
                }
            } else if top.first().is_none_or(|t| t.first != 0) {
                return corrupt(format!("table {id}: top-level index does not start at block 0"));
            } else if (nblocks3 as u64) > index_off / MIN_PART_ENTRY {
                return corrupt(format!("table {id}: block count {nblocks3} exceeds file size ({index_off} data bytes)"));
            } else {
                for (pi, t) in top.iter().enumerate() {
                    let part_blocks = top.get(pi + 1).map_or(nblocks3, |x| x.first) - t.first;
                    let max_in_part = t.len.saturating_sub(PART_OVERHEAD) / MIN_PART_ENTRY;
                    if (part_blocks as u64) > max_in_part {
                        return corrupt(format!("table {id}: index partition {pi} claims {part_blocks} blocks in {} bytes", t.len));
                    }
                }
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
            trailer: magic == MAGIC4,
        })
    }

    /// Bytes of memory held by the open table (its index), not counting cached blocks.
    pub fn mem_size(&self) -> usize {
        self.flat.iter().map(|e| e.last_key.len() + 56).sum::<usize>() + self.top.iter().map(|e| e.last_key.len() + 64).sum::<usize>() + 160
    }

    fn cached(&self, slot: u32, off: u64, len: u64, filter: bool) -> Result<Arc<Block>> {
        let pool = &self.node.cache;
        let kind = if slot & PART_TAG != 0 && slot & FILTER_TAG == 0 {
            oliviadb_observe::BlockKind::IndexPartition
        } else if filter {
            oliviadb_observe::BlockKind::Filter
        } else {
            oliviadb_observe::BlockKind::Data
        };
        // The block number of a data block, without the tags of the other kinds.
        let number = slot & !(PART_TAG | FILTER_TAG);
        if let Some(b) = pool.get(self.cache_id, slot) {
            oliviadb_observe::block_access(kind, self.cache_id, number, true, false);
            return Ok(b);
        }
        oliviadb_observe::block_access(kind, self.cache_id, number, false, true);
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
                Block::parse(data, self.trailer)
            }
        };
        let b = Arc::new(parsed.map_err(|err| match err {
            crate::Error::Corruption(s) => {
                // A block that fails its checksum: the disk is not to be trusted, the node
                // stops writing (docs/operations.md, "Write freeze").
                // The tree and the file, not the server's directory: the message reaches callers.
                let at: Vec<&str> = self.path.rsplit(['/', '\\']).take(2).collect();
                let s = format!(
                    "table {} slot {slot:#x}: {s} (file {}); stop the server, run `oliviadb check` and restore from a backup, see docs/operations.md \"A damaged file\"",
                    self.id,
                    at.into_iter().rev().collect::<Vec<_>>().join("/")
                );
                self.node.freeze(crate::node::FreezeKind::Checksum, format!("{}: {s}", self.path));
                crate::Error::Corruption(s)
            }
            other => other,
        })?);
        let prio = if slot & PART_TAG != 0 && slot & FILTER_TAG == 0 {
            PART_PRIO
        } else if filter {
            FILTER_PRIO
        } else {
            1
        };
        pool.put_prio(self.cache_id, slot, b.clone(), prio);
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
        let l = part_entry(&held.as_ref().unwrap().1.data, i - self.top[p].first)?.2;
        self.cached(i as u32, l.off, l.len, false)
    }

    fn block(&self, i: usize) -> Result<Arc<Block>> {
        let l = self.loc(i)?;
        self.cached(i as u32, l.off, l.len, false)
    }

    /// First block whose last entry is >= `(key, ts)` and its location, reading its index
    /// partition once (without a second partition lookup for the filter or data block).
    fn find_block_loc(&self, key: &[u8], ts: u64) -> Result<Option<(usize, Loc)>> {
        if self.top.is_empty() {
            let b = self.flat.partition_point(|e| cmp_ikey(&e.last_key, e.last_ts, key, ts) == Ordering::Less);
            return Ok(self.flat.get(b).map(|e| (b, Loc { off: e.off, len: e.len, foff: e.foff, flen: e.flen })));
        }
        let p = self.top.partition_point(|e| cmp_ikey(&e.last_key, e.last_ts, key, ts) == Ordering::Less);
        if p == self.top.len() {
            return Ok(None);
        }
        let part = self.part(p)?;
        let (mut lo, mut hi) = (0usize, part.parts.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            let e = &part.parts[mid];
            let (k, t) = (&part.data[e.key as usize..(e.key + e.key_len) as usize], e.ts);
            if cmp_ikey(k, t, key, ts) == Ordering::Less {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo >= part.parts.len() {
            return corrupt(format!("table {}: index partition {p} ends before top-level index key", self.id));
        }
        let loc = part_entry(&part.data, lo)?.2;
        Ok(Some((self.top[p].first + lo, loc)))
    }

    /// Index of the first block whose last entry is >= (key, ts), with the index partition of
    /// the caller's last search kept in `held` (taken from there when it is the one again, else read and kept).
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
        let Some((b, loc)) = self.find_block_loc(key, ts)? else {
            return Ok(None);
        };
        let slot = b as u32;
        let block = if loc.flen == 0 {
            self.cached(slot, loc.off, loc.len, false)?
        } else {
            let filter_slot = slot | FILTER_TAG;
            let pool = &self.node.cache;
            if let Some(f) = pool.get_if_present(self.cache_id, filter_slot) {
                oliviadb_observe::block_access(oliviadb_observe::BlockKind::Filter, self.cache_id, slot, true, false);
                if !bloom_may_contain(&f.data, key) {
                    return Ok(None);
                }
                self.cached(slot, loc.off, loc.len, false)?
            } else if let Some(blk) = pool.get_if_present(self.cache_id, slot) {
                // Data block is already resident (e.g. warmed by a scan): search it
                // directly without reading a cold filter partition from storage.
                oliviadb_observe::block_access(oliviadb_observe::BlockKind::Data, self.cache_id, slot, true, false);
                blk
            } else {
                // Both cold: read and consult the Bloom filter partition before reading
                // the data block, so a negative lookup reads no data block (#473).
                let f = self.cached(filter_slot, loc.foff, loc.flen, true)?;
                if !bloom_may_contain(&f.data, key) {
                    return Ok(None);
                }
                self.cached(slot, loc.off, loc.len, false)?
            }
        };
        let mut cur = BlockCursor::new(block);
        if cur.seek(key, ts)? && cur.key == key {
            return Ok(Some(cur.value().map(<[u8]>::to_vec)));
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
            let block = match raw(l.off, l.len).and_then(|d| Block::parse(d, self.trailer)) {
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
                    let keys = crate::db::key_text(|| format!("key {} after key {}", hexs(&c.key), hexs(pk)));
                    sc.problems.push(format!("block {i} at offset {}: entry {} out of order: version {} after version {pt}, {keys}", l.off, sc.entries, c.ts));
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
        let b = match self.forward_in_block(key, ts) {
            Some(b) => b,
            None => self.table.find_block_with(key, ts, &mut self.part)?,
        };
        self.seek_from(b, key, ts)
    }

    /// [`TableIter::seek`] when the block the search starts in is known: the first block
    /// whose last entry is at or after `(key, ts)`.
    fn seek_from(&mut self, mut b: usize, key: &[u8], ts: u64) -> Result<()> {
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

    /// The block a seek lands in when the iterator is at an entry at or before `(key, ts)`
    /// and the block's last entry is at or after it: the block it is in, known from the
    /// kept index partition without a search of the table's index (a walk that seeks past
    /// each entry's dependents does so thousands of times). `None` when that cannot be said.
    fn forward_in_block(&self, key: &[u8], ts: u64) -> Option<usize> {
        let c = self.cur.as_ref().filter(|c| c.valid)?;
        if cmp_ikey(&c.key, c.ts, key, ts) == Ordering::Greater {
            return None;
        }
        let b = self.block_no;
        let last_ge = if self.table.top.is_empty() {
            let e = self.table.flat.get(b)?;
            cmp_ikey(&e.last_key, e.last_ts, key, ts) != Ordering::Less
        } else {
            let p = self.table.top.partition_point(|t| t.first <= b).checked_sub(1)?;
            let (hp, blk) = self.part.as_ref()?;
            if *hp != p {
                return None;
            }
            let e = blk.parts.get(b - self.table.top[p].first)?;
            let k = blk.data.get(e.key as usize..(e.key + e.key_len) as usize)?;
            cmp_ikey(k, e.ts, key, ts) != Ordering::Less
        };
        last_ge.then_some(b)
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

/// One entry of a block, owned (for a walk backwards).
struct RevEntry {
    key: Vec<u8>,
    ts: u64,
    val: Option<Vec<u8>>,
}

/// Cursor over one table that walks backwards: entries come in descending internal-key
/// order (key descending, and one key's versions oldest first). A block is decoded into
/// a vector and walked from its end, then the block before it is read.
pub struct TableRevIter<'t> {
    table: &'t Table,
    block_no: usize,
    entries: Vec<RevEntry>,
    pos: usize,
    valid: bool,
    part: Option<(usize, Arc<Block>)>,
}

impl<'t> TableRevIter<'t> {
    pub fn new(table: &'t Table) -> TableRevIter<'t> {
        TableRevIter { table, block_no: 0, entries: vec![], pos: 0, valid: false, part: None }
    }

    pub fn valid(&self) -> bool {
        self.valid
    }

    pub fn key(&self) -> &[u8] {
        &self.entries[self.pos].key
    }

    pub fn ts(&self) -> u64 {
        self.entries[self.pos].ts
    }

    pub fn value(&self) -> Option<&[u8]> {
        self.entries[self.pos].val.as_deref()
    }

    fn load(&mut self, b: usize) -> Result<()> {
        let mut c = BlockCursor::new(self.table.block_with(b, &mut self.part)?);
        self.entries.clear();
        while c.decode_next()? {
            self.entries.push(RevEntry { key: c.key.clone(), ts: c.ts, val: c.value().map(<[u8]>::to_vec) });
        }
        self.block_no = b;
        Ok(())
    }

    /// Position at the last entry of the table.
    pub fn seek_last(&mut self) -> Result<()> {
        self.valid = false;
        let mut b = self.table.nblocks;
        while b > 0 {
            b -= 1;
            self.load(b)?;
            if let Some(n) = self.entries.len().checked_sub(1) {
                self.pos = n;
                self.valid = true;
                return Ok(());
            }
        }
        Ok(())
    }

    /// Position at the last entry whose user key is below `key` (any version).
    pub fn seek_before(&mut self, key: &[u8]) -> Result<()> {
        self.valid = false;
        if self.table.nblocks == 0 {
            return Ok(());
        }
        // The first block whose last entry is at or after the key's newest version; the
        // entries below the key are in it or end the block before.
        let mut b = self.table.find_block_with(key, u64::MAX, &mut self.part)?.min(self.table.nblocks - 1);
        loop {
            self.load(b)?;
            let n = self.entries.partition_point(|e| cmp_ikey(&e.key, e.ts, key, u64::MAX) == Ordering::Less);
            if n > 0 {
                self.pos = n - 1;
                self.valid = true;
                return Ok(());
            }
            if b == 0 {
                return Ok(());
            }
            b -= 1;
        }
    }

    /// Step to the entry before the current one.
    pub fn prev(&mut self) -> Result<()> {
        if !self.valid {
            return Ok(());
        }
        if self.pos > 0 {
            self.pos -= 1;
            return Ok(());
        }
        self.valid = false;
        let mut b = self.block_no;
        while b > 0 {
            b -= 1;
            self.load(b)?;
            if let Some(n) = self.entries.len().checked_sub(1) {
                self.pos = n;
                self.valid = true;
                return Ok(());
            }
        }
        Ok(())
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
    /// Per-table bitmask of shards currently holding at least one block of that table
    /// (`shards.len() <= 64`, bit `i` corresponds to `shards[i]`). Updated only while
    /// holding `shards[i].write()` on absent/present transitions (never on hits), so bit
    /// `i` is set iff `shards[i].by_table` contains the table and [`ShardedCache::forget_table`]
    /// locks only shards that hold blocks of the retired table (#470).
    table_shards: std::sync::Mutex<FxHashMap<u64, u64>>,
    #[cfg(test)]
    forget_shard_visits: AtomicU64,
}

impl ShardedCache {
    pub fn new(cap: usize) -> ShardedCache {
        let n = (cap / (1 << 20)).clamp(1, 64);
        ShardedCache {
            shards: (0..n).map(|_| std::sync::RwLock::new(BlockCache::new(cap / n))).collect(),
            table_shards: std::sync::Mutex::new(FxHashMap::default()),
            #[cfg(test)]
            forget_shard_visits: AtomicU64::new(0),
        }
    }

    fn shard_idx(&self, table: u64, block: u32) -> usize {
        let h = (table.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(block).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)).rotate_left(29);
        (h % self.shards.len() as u64) as usize
    }

    fn shard(&self, table: u64, block: u32) -> &std::sync::RwLock<BlockCache> {
        &self.shards[self.shard_idx(table, block)]
    }

    pub fn get(&self, table: u64, block: u32) -> Option<Arc<Block>> {
        self.shard(table, block).read().unwrap_or_else(|e| e.into_inner()).get(table, block)
    }

    /// Return a cached block without counting a miss when absent.
    pub fn get_if_present(&self, table: u64, block: u32) -> Option<Arc<Block>> {
        self.shard(table, block).read().unwrap_or_else(|e| e.into_inner()).get_if_present(table, block)
    }

    /// Whether the block is cached (no hit or miss is counted).
    pub fn contains(&self, table: u64, block: u32) -> bool {
        self.shard(table, block).read().unwrap_or_else(|e| e.into_inner()).map.contains_key(&(table, block))
    }

    pub fn put_prio(&self, table: u64, block: u32, b: Arc<Block>, prio: u8) {
        let idx = self.shard_idx(table, block);
        let mut shard = self.shards[idx].write().unwrap_or_else(|e| e.into_inner());
        let (added, emptied) = shard.put_prio_tracked(table, block, b, prio);
        if added || !emptied.is_empty() {
            let bit = 1u64 << idx;
            let mut ts = self.table_shards.lock().unwrap_or_else(|e| e.into_inner());
            for evicted in emptied {
                if evicted == table {
                    continue;
                }
                if let Some(m) = ts.get_mut(&evicted) {
                    *m &= !bit;
                    if *m == 0 {
                        ts.remove(&evicted);
                    }
                }
            }
            if added {
                *ts.entry(table).or_insert(0) |= bit;
            }
        }
    }

    pub fn forget_table(&self, table: u64) {
        let mut mask = self.table_shards.lock().unwrap_or_else(|e| e.into_inner()).get(&table).copied().unwrap_or(0);
        while mask != 0 {
            let idx = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            #[cfg(test)]
            self.forget_shard_visits.fetch_add(1, AtomicOrdering::Relaxed);
            let mut shard = self.shards[idx].write().unwrap_or_else(|e| e.into_inner());
            if shard.forget_table_removed(table) {
                let mut ts = self.table_shards.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(m) = ts.get_mut(&table) {
                    *m &= !(1u64 << idx);
                    if *m == 0 {
                        ts.remove(&table);
                    }
                }
            }
        }
    }

    #[cfg(test)]
    fn forget_visits(&self) -> (u64, usize) {
        let shards = self.forget_shard_visits.load(AtomicOrdering::Relaxed);
        let slots = self.shards.iter().map(|s| s.read().unwrap_or_else(|e| e.into_inner()).forget_slot_visits).sum();
        (shards, slots)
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
    /// The cached block numbers of each table, so that dropping a table visits its blocks
    /// and not every slot of the cache (#470).
    by_table: FxHashMap<u64, FxHashSet<u32>>,
    slots: Vec<Slot>,
    hand: usize,
    free: Vec<usize>,
    /// Hits, counted in stripes: one counter written by every reader on every hit made
    /// that counter's cache line the readers' meeting point (each hit a cross-core write).
    hits: HitStripes,
    pub misses: AtomicU64,
    #[cfg(test)]
    forget_slot_visits: usize,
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
        BlockCache {
            cap,
            used: 0,
            map: FxHashMap::default(),
            by_table: FxHashMap::default(),
            slots: vec![],
            hand: 0,
            free: vec![],
            hits: HitStripes::default(),
            misses: AtomicU64::new(0),
            #[cfg(test)]
            forget_slot_visits: 0,
        }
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

    /// Return a cached block without counting a miss when absent (updates CLOCK credit and
    /// hits when present).
    pub fn get_if_present(&self, table: u64, block: u32) -> Option<Arc<Block>> {
        let &i = self.map.get(&(table, block))?;
        let s = &self.slots[i];
        if s.credit.load(AtomicOrdering::Relaxed) != s.prio {
            s.credit.store(s.prio, AtomicOrdering::Relaxed);
        }
        self.hits.add();
        s.block.clone()
    }

    /// Evict one block via CLOCK. Returns `Some(Some(table))` when the evicted block was the
    /// last cached block of `table` in this shard, `Some(None)` when `table` still has blocks
    /// here, or `None` when nothing can be evicted.
    fn evict_one(&mut self) -> Option<Option<u64>> {
        let n = self.slots.len();
        for _ in 0..(PART_PRIO as usize + 1) * n + 1 {
            if n == 0 {
                return None;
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
            let key = s.key;
            self.map.remove(&key);
            let mut emptied = None;
            if let Some(set) = self.by_table.get_mut(&key.0) {
                set.remove(&key.1);
                if set.is_empty() {
                    self.by_table.remove(&key.0);
                    emptied = Some(key.0);
                }
            }
            self.free.push(i);
            return Some(emptied);
        }
        None
    }

    pub fn put(&mut self, table: u64, block: u32, b: Arc<Block>) {
        self.put_prio(table, block, b, 1)
    }

    fn put_prio_tracked(&mut self, table: u64, block: u32, b: Arc<Block>, prio: u8) -> (bool, Vec<u64>) {
        if let Some(&i) = self.map.get(&(table, block)) {
            if let Some(old) = self.slots[i].block.replace(b.clone()) {
                self.used -= old.mem_size();
            }
            self.used += b.mem_size();
            return (false, Vec::new());
        }
        let size = b.mem_size();
        let mut emptied = Vec::new();
        while self.used + size > self.cap {
            match self.evict_one() {
                Some(Some(t)) => emptied.push(t),
                Some(None) => {}
                None => break,
            }
        }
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
        let added = match self.by_table.entry(table) {
            std::collections::hash_map::Entry::Occupied(mut e) => {
                e.get_mut().insert(block);
                false
            }
            std::collections::hash_map::Entry::Vacant(e) => {
                let mut set = FxHashSet::default();
                set.insert(block);
                e.insert(set);
                true
            }
        };
        self.used += size;
        (added, emptied)
    }

    /// Insert with a priority (CLOCK sweeps survived without use).
    pub fn put_prio(&mut self, table: u64, block: u32, b: Arc<Block>, prio: u8) {
        self.put_prio_tracked(table, block, b, prio);
    }

    fn forget_table_removed(&mut self, table: u64) -> bool {
        let Some(blocks) = self.by_table.remove(&table) else { return false };
        for block in blocks {
            #[cfg(test)]
            {
                self.forget_slot_visits += 1;
            }
            if let Some(i) = self.map.remove(&(table, block))
                && let Some(b) = self.slots[i].block.take()
            {
                self.used -= b.mem_size();
                self.free.push(i);
            }
        }
        true
    }

    /// Drop every block of a table (after it was deleted): the cost is the table's cached
    /// blocks, not the cache's slots.
    pub fn forget_table(&mut self, table: u64) {
        self.forget_table_removed(table);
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

    /// A table of 4 KiB blocks or more starts every data block and every index partition at a
    /// multiple of 4096, puts a block's filter right after it, and keeps a block with its filter
    /// (and a partition) within one 4096-byte unit unless a single entry is larger: a lookup then
    /// reads the pages the block needs and no more. Every entry is read back through both index
    /// levels; an entry larger than a block (10,000 bytes) is in a block of its own.
    #[test]
    fn aligned_tables_place_blocks_filters_and_partitions_on_pages() {
        for block_size in [4096usize, 16384] {
            let vfs = SimVfs::new(3);
            let mut b = TableBuilder::new(block_size, 10);
            let mut want = vec![];
            for i in 0..20_000u32 {
                let k = format!("key{:07}", i).into_bytes();
                let n = if i == 1500 { 10_000 } else { 20 + (i as usize * 37) % 180 };
                let v = vec![(i % 251) as u8; n];
                b.add(&k, 10 + u64::from(i % 3), Some(&v));
                want.push((k, 10 + u64::from(i % 3), v));
            }
            let (bytes, _) = b.finish(5);
            let mut f = vfs.create("t").unwrap();
            f.append(&bytes).unwrap();
            let v: Arc<dyn Vfs> = vfs.clone();
            let t = Table::open(5, v, "t", Node::new(1 << 20, 8, usize::MAX)).unwrap();
            let mut it = TableIter::new(&t);
            it.seek_first().unwrap();
            for (k, ts, v) in &want {
                assert!(it.valid());
                assert_eq!((it.key(), it.ts(), it.value()), (k.as_slice(), *ts, Some(v.as_slice())));
                it.next().unwrap();
            }
            assert!(!it.valid());
            for (k, ts, v) in want.iter().step_by(7) {
                assert_eq!(t.get(k, *ts).unwrap(), Some(Some(v.clone())));
            }
            assert_eq!(t.get(b"key0000001x", 99).unwrap(), None);
            let big = block_size.max(10_100);
            let mut oversize = 0;
            for i in 0..t.nblocks {
                let l = t.loc(i).unwrap();
                assert_eq!(l.off % 4096, 0, "block {i}");
                assert_eq!(l.foff, l.off + l.len, "block {i}: its filter follows it");
                let unit = (l.len + l.flen) as usize;
                if unit > block_size {
                    oversize += 1;
                    assert!(unit <= big + 4096, "block {i}: {unit} bytes");
                }
            }
            assert_eq!(oversize, usize::from(block_size < 10_100), "only the 10,000-byte entry's block is larger than the block size");
            assert!(t.top.len() > 1);
            for p in &t.top {
                assert_eq!(p.off % 4096, 0);
                assert!(p.len <= 4096, "partition of {} bytes", p.len);
            }
        }
    }

    /// Bytes read through the file system by cold lookups (#473).
    struct CountVfs {
        inner: Arc<SimVfs>,
        bytes: Arc<std::sync::atomic::AtomicU64>,
    }
    struct CountFile {
        inner: Box<dyn crate::vfs::VFile>,
        bytes: Arc<std::sync::atomic::AtomicU64>,
    }
    impl crate::vfs::VFile for CountFile {
        fn len(&self) -> Result<u64> {
            self.inner.len()
        }
        fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<()> {
            self.bytes.fetch_add(buf.len() as u64, std::sync::atomic::Ordering::Relaxed);
            self.inner.read_at(off, buf)
        }
        fn append(&mut self, data: &[u8]) -> Result<()> {
            self.inner.append(data)
        }
        fn sync(&mut self) -> Result<()> {
            self.inner.sync()
        }
        fn truncate(&mut self, len: u64) -> Result<()> {
            self.inner.truncate(len)
        }
    }
    impl Vfs for CountVfs {
        fn create(&self, p: &str) -> Result<Box<dyn crate::vfs::VFile>> {
            self.inner.create(p)
        }
        fn open(&self, p: &str) -> Result<Box<dyn crate::vfs::VFile>> {
            Ok(Box::new(CountFile { inner: self.inner.open(p)?, bytes: self.bytes.clone() }))
        }
        fn exists(&self, p: &str) -> bool {
            self.inner.exists(p)
        }
        fn remove(&self, p: &str) -> Result<()> {
            self.inner.remove(p)
        }
        fn rename(&self, a: &str, b: &str) -> Result<()> {
            self.inner.rename(a, b)
        }
        fn list(&self, d: &str) -> Result<Vec<String>> {
            self.inner.list(d)
        }
        fn mkdir_all(&self, d: &str) -> Result<()> {
            self.inner.mkdir_all(d)
        }
        fn sync_dir(&self, d: &str) -> Result<()> {
            self.inner.sync_dir(d)
        }
    }

    /// A cold point miss reads fewer bytes than a cold hit: the Bloom filter is read first and
    /// the data block only when it does not rule the key out. 20,000 keys of 512-byte values,
    /// 4 KiB blocks, a cache too small to keep anything (so every lookup is cold). Measured on
    /// this test before the change: 4096+ bytes per miss and per hit alike (block and filter in
    /// one read); after: a hit reads the same bytes, a miss only the filter page.
    #[test]
    fn a_cold_miss_reads_less_than_a_cold_hit() {
        let sim = SimVfs::new(4);
        let bytes = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let mut b = TableBuilder::new(4096, 10);
        let val = vec![7u8; 512];
        for i in 0..20000u32 {
            b.add(format!("key{:07}", i * 2).as_bytes(), 10, Some(&val));
        }
        let (data, _) = b.finish(7);
        let mut f = sim.create("t").unwrap();
        f.append(&data).unwrap();
        let v: Arc<dyn Vfs> = Arc::new(CountVfs { inner: sim.clone(), bytes: bytes.clone() });
        let t = Table::open(7, v, "t", Node::new(1 << 16, 8, usize::MAX)).unwrap();
        let n = 400u32;
        let run = |odd: u32| {
            let before = bytes.load(std::sync::atomic::Ordering::Relaxed);
            for j in 0..n {
                let i = j * 49 % 20000;
                let got = t.get(format!("key{:07}", i * 2 + odd).as_bytes(), 99).unwrap();
                assert_eq!(got.is_some(), odd == 0);
            }
            (bytes.load(std::sync::atomic::Ordering::Relaxed) - before) / n as u64
        };
        let hit = run(0);
        let miss = run(1);
        eprintln!("bytes per cold lookup: hit {hit}, miss {miss}");
        assert!(miss * 2 < hit, "a miss ({miss} bytes) reads far less than a hit ({hit} bytes)");
    }

    /// Cold point lookups at 4 KiB and 16 KiB (and LZ4 / format 2):
    /// 1. A Bloom-ruled-out cold miss reads zero data-block bytes (`data_blocks == 0`, no
    ///    VFS read overlaps the data block's byte range) and looks up its index partition
    ///    once (`index_partitions == 1`), not twice.
    /// 2. Under a tight cache that cannot retain the index partition, a single cold miss
    ///    reads the index partition once plus the filter (never re-reading the index
    ///    partition a second time).
    /// 3. When a data block is already resident (e.g. warmed by a range scan) and its
    ///    filter is cold, `Table::get` searches the cached block without reading the cold
    ///    filter from storage.
    #[test]
    fn cold_point_miss_skips_data_block_and_reads_index_partition_once() {
        // Record every VFS (offset, len) read to prove a Bloom-rejected cold miss never
        // touches the data block's byte range.
        struct TraceVfs {
            inner: Arc<SimVfs>,
            reads: Arc<std::sync::Mutex<Vec<(u64, usize)>>>,
        }
        struct TraceFile {
            inner: Box<dyn crate::vfs::VFile>,
            reads: Arc<std::sync::Mutex<Vec<(u64, usize)>>>,
        }
        impl crate::vfs::VFile for TraceFile {
            fn len(&self) -> Result<u64> {
                self.inner.len()
            }
            fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<()> {
                self.reads.lock().unwrap().push((off, buf.len()));
                self.inner.read_at(off, buf)
            }
            fn append(&mut self, data: &[u8]) -> Result<()> {
                self.inner.append(data)
            }
            fn sync(&mut self) -> Result<()> {
                self.inner.sync()
            }
            fn truncate(&mut self, len: u64) -> Result<()> {
                self.inner.truncate(len)
            }
        }
        impl Vfs for TraceVfs {
            fn create(&self, p: &str) -> Result<Box<dyn crate::vfs::VFile>> {
                self.inner.create(p)
            }
            fn open(&self, p: &str) -> Result<Box<dyn crate::vfs::VFile>> {
                Ok(Box::new(TraceFile { inner: self.inner.open(p)?, reads: self.reads.clone() }))
            }
            fn exists(&self, p: &str) -> bool {
                self.inner.exists(p)
            }
            fn remove(&self, p: &str) -> Result<()> {
                self.inner.remove(p)
            }
            fn rename(&self, a: &str, b: &str) -> Result<()> {
                self.inner.rename(a, b)
            }
            fn list(&self, d: &str) -> Result<Vec<String>> {
                self.inner.list(d)
            }
            fn mkdir_all(&self, d: &str) -> Result<()> {
                self.inner.mkdir_all(d)
            }
            fn sync_dir(&self, d: &str) -> Result<()> {
                self.inner.sync_dir(d)
            }
        }

        // Deterministic semi-compressible 512 B payload varied per key so LZ4 blocks stay realistic.
        let mut r = crate::rng::Rng::new(473);
        let base_val: Vec<u8> = (0..512).map(|i| if i % 2 == 0 { (r.next_u64() & 0xFF) as u8 } else { (i & 0xFF) as u8 }).collect();
        let val_for = |i: u32| -> Vec<u8> {
            let mut v = base_val.clone();
            let s = i.wrapping_mul(0x9E37_79B9);
            for (idx, b) in v.iter_mut().enumerate().step_by(4) {
                *b ^= ((s.wrapping_add(idx as u32)) >> 16) as u8;
            }
            v
        };

        for (block_size, codec) in [(4096usize, Codec::None), (16384, Codec::None), (4096, Codec::Lz4)] {
            let sim = SimVfs::new(473);
            let reads = Arc::new(std::sync::Mutex::new(Vec::new()));
            let mut tb = TableBuilder::new(block_size, 10).with_codec(codec);
            for i in 0..8_000u32 {
                let k = format!("key{:07}", i * 2);
                let v = val_for(i);
                tb.add(k.as_bytes(), 20, Some(&v));
                if i % 11 == 0 {
                    tb.add(k.as_bytes(), 10, None);
                }
            }
            let (data, _) = tb.finish(473);
            let mut f = sim.create("t").unwrap();
            f.append(&data).unwrap();
            let v: Arc<dyn Vfs> = Arc::new(TraceVfs { inner: sim.clone(), reads: reads.clone() });
            // Separate inspection handle to read block locations without warming test caches.
            let inspect = Table::open(470, sim.clone(), "t", Node::new(1 << 20, 8, usize::MAX)).unwrap();

            // 1. Cold lookups on a 1 MiB cache: index partitions are looked up once per get,
            //    and Bloom-ruled-out misses read zero data-block bytes.
            let t = Table::open(473, v.clone(), "t", Node::new(1 << 20, 8, usize::MAX)).unwrap();
            reads.lock().unwrap().clear();
            let mut miss_bytes = 0u64;
            let mut ruled_out = 0u32;
            for j in 0..256u32 {
                let i = j * 31 % 8_000;
                let miss_key = format!("key{:07}", i * 2 + 1);
                let (_, loc) = inspect.find_block_loc(miss_key.as_bytes(), u64::MAX).unwrap().unwrap();
                reads.lock().unwrap().clear();
                let (got, stats) = oliviadb_observe::profile(|| t.get(miss_key.as_bytes(), u64::MAX).unwrap());
                assert!(got.is_none());
                assert_eq!(
                    stats.blocks.index_partitions, 1,
                    "block_size={block_size} codec={codec:?}: Table::get must look up its index partition once, got {}",
                    stats.blocks.index_partitions
                );
                let op_reads = reads.lock().unwrap().clone();
                miss_bytes += op_reads.iter().map(|&(_, n)| n as u64).sum::<u64>();
                if stats.blocks.data_blocks == 0 {
                    ruled_out += 1;
                    for (off, len) in op_reads {
                        let end = off + len as u64;
                        let overlaps_data = off < loc.off + loc.len && end > loc.off;
                        assert!(
                            !overlaps_data,
                            "block_size={block_size} codec={codec:?}: cold miss read [{off}, {end}) overlapping data block [{}, {})",
                            loc.off,
                            loc.off + loc.len
                        );
                    }
                }
            }
            assert!(ruled_out >= 240, "expected >= 240/256 Bloom rejections, got {ruled_out}");

            // Cold hits on a fresh cache read data blocks and return exact values (and tombstones).
            let t_hit = Table::open(474, v.clone(), "t", Node::new(1 << 20, 8, usize::MAX)).unwrap();
            reads.lock().unwrap().clear();
            for j in 0..256u32 {
                let i = j * 31 % 8_000;
                let hit_key = format!("key{:07}", i * 2);
                let (got, stats) = oliviadb_observe::profile(|| t_hit.get(hit_key.as_bytes(), u64::MAX).unwrap());
                assert_eq!(got, Some(Some(val_for(i))));
                assert_eq!(stats.blocks.index_partitions, 1);
                assert_eq!(stats.blocks.data_blocks, 1);
            }
            let hit_bytes: u64 = reads.lock().unwrap().iter().map(|&(_, n)| n as u64).sum();
            assert!(miss_bytes * 4 < hit_bytes, "block_size={block_size} codec={codec:?}: miss_bytes={miss_bytes} vs hit_bytes={hit_bytes}");
            assert_eq!(t_hit.get(b"key0000000", 10).unwrap(), Some(None), "tombstone at older ts");
            assert_eq!(t_hit.get(b"key0000000", 5).unwrap(), None, "not visible below oldest ts");

            // 2. Tight cache (smaller than one 4 KiB index partition): a Bloom-rejected cold
            //    miss must read its index partition ONCE plus the filter, never twice.
            let t_tight = Table::open(475, v.clone(), "t", Node::new(1024, 8, usize::MAX)).unwrap();
            let mut checked_tight = false;
            for i in 100..200u32 {
                let miss_key = format!("key{:07}", i * 2 + 1);
                let p = t_tight.top.partition_point(|e| cmp_ikey(&e.last_key, e.last_ts, miss_key.as_bytes(), u64::MAX) == Ordering::Less);
                let part_len = t_tight.top[p].len;
                reads.lock().unwrap().clear();
                let (got, stats) = oliviadb_observe::profile(|| t_tight.get(miss_key.as_bytes(), u64::MAX).unwrap());
                assert!(got.is_none());
                if stats.blocks.data_blocks == 0 {
                    let read: u64 = reads.lock().unwrap().iter().map(|&(_, n)| n as u64).sum();
                    assert!(
                        read < part_len + 512,
                        "block_size={block_size} codec={codec:?}: tight-cache miss read {read} B (index partition is {part_len} B; must not re-read index partition)"
                    );
                    checked_tight = true;
                    break;
                }
            }
            assert!(checked_tight);

            // 3. Scan-warmed data block with cold filter: point lookups into cached data
            //    blocks must read 0 bytes from the VFS (no cold filter read).
            let t_scan = Table::open(476, v.clone(), "t", Node::new(64 << 20, 8, usize::MAX)).unwrap();
            let mut it = TableIter::new(&t_scan);
            it.seek(b"key0000200", u64::MAX).unwrap();
            assert!(it.valid());
            reads.lock().unwrap().clear();
            assert_eq!(t_scan.get(b"key0000200", u64::MAX).unwrap(), Some(Some(val_for(100))));
            assert_eq!(t_scan.get(b"key0000201", u64::MAX).unwrap(), None);
            assert!(
                reads.lock().unwrap().is_empty(),
                "block_size={block_size} codec={codec:?}: point lookup on a cached data block must not read a cold filter from VFS"
            );

            // 4. Format-2 table (flat index): cold miss still skips data block via Bloom filter.
            if block_size == 4096 && codec == Codec::None {
                let f2 = as_format2(&data, &inspect);
                let mut ff = sim.create("t2").unwrap();
                ff.append(&f2).unwrap();
                let t2 = Table::open(477, v.clone(), "t2", Node::new(1 << 20, 8, usize::MAX)).unwrap();
                let mut f2_rejected = 0u32;
                for i in 10..60u32 {
                    let miss_key = format!("key{:07}", i * 2 + 1);
                    reads.lock().unwrap().clear();
                    let (got, stats) = oliviadb_observe::profile(|| t2.get(miss_key.as_bytes(), u64::MAX).unwrap());
                    assert!(got.is_none());
                    if stats.blocks.data_blocks == 0 {
                        let read: u64 = reads.lock().unwrap().iter().map(|&(_, n)| n as u64).sum();
                        assert!(read < 128, "format-2 cold miss read {read} B (expected filter only)");
                        f2_rejected += 1;
                    }
                }
                assert!(f2_rejected >= 45, "format-2 expected >= 45/50 Bloom rejections, got {f2_rejected}");
                assert_eq!(t2.get(b"key0000020", u64::MAX).unwrap(), Some(Some(val_for(10))));
            }
        }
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

    /// Entries of a table that compresses: repeated names and statuses, a counter in each.
    fn sample(n: u32) -> Vec<(String, Vec<u8>)> {
        (0..n)
            .map(|i| {
                (
                    format!("acct/{i:07}"),
                    format!("{{\"name\":\"Customer {}\",\"status\":\"ACTIVE\",\"branch\":\"NORTH-{}\",\"n\":{i}}}", i % 50, i % 7).into_bytes(),
                )
            })
            .collect()
    }

    fn open_bytes(vfs: &Arc<SimVfs>, name: &str, bytes: &[u8]) -> Table {
        let mut f = vfs.create(name).unwrap();
        f.append(bytes).unwrap();
        let v: Arc<dyn Vfs> = vfs.clone();
        Table::open(1, v, name, Node::new(1 << 16, 8, usize::MAX)).unwrap()
    }

    #[test]
    fn lz4_blocks_read_and_scan_as_stored_ones_do() {
        for block in [512usize, 4096, 16384] {
            let vfs = SimVfs::new(3);
            let rows = sample(4000);
            let mut plain = TableBuilder::new(block, 10);
            let mut lz = TableBuilder::new(block, 10).with_codec(Codec::Lz4);
            for (k, v) in &rows {
                plain.add(k.as_bytes(), 1, Some(v));
                lz.add(k.as_bytes(), 1, Some(v));
            }
            let (pb, _) = plain.finish(1);
            let (lb, _) = lz.finish(1);
            assert!(lb.len() < pb.len() * 3 / 4, "block {block}: {} stored bytes, {} plain", lb.len(), pb.len());
            let t = open_bytes(&vfs, "t", &lb);
            assert!(t.trailer);
            for (k, v) in rows.iter().step_by(13) {
                assert_eq!(t.get(k.as_bytes(), 5).unwrap(), Some(Some(v.clone())));
            }
            assert_eq!(t.get(b"zzz", 5).unwrap(), None);
            let mut it = TableIter::new(&t);
            it.seek_first().unwrap();
            let mut n = 0;
            while it.valid() {
                assert_eq!(it.key(), rows[n].0.as_bytes());
                assert_eq!(it.value(), Some(rows[n].1.as_slice()));
                n += 1;
                it.next().unwrap();
            }
            assert_eq!(n, rows.len());
            assert!(t.scrub().problems.is_empty());
        }
    }

    /// An incompressible block is stored as it is inside a format 4 table.
    #[test]
    fn an_incompressible_block_is_stored_with_codec_none() {
        let vfs = SimVfs::new(3);
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut b = TableBuilder::new(4096, 10).with_codec(Codec::Lz4);
        let mut vals = vec![];
        for i in 0..40u32 {
            let v: Vec<u8> = (0..200)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    x as u8
                })
                .collect();
            b.add(format!("k{i:03}").as_bytes(), 1, Some(&v));
            vals.push(v);
        }
        let (bytes, _) = b.finish(1);
        let t = open_bytes(&vfs, "t", &bytes);
        for (i, v) in vals.iter().enumerate() {
            assert_eq!(t.get(format!("k{i:03}").as_bytes(), 5).unwrap(), Some(Some(v.clone())));
        }
    }

    #[test]
    fn damaged_compressed_blocks_are_corruption() {
        let rows = sample(500);
        let build = || {
            let mut b = TableBuilder::new(1024, 10).with_codec(Codec::Lz4);
            for (k, v) in &rows {
                b.add(k.as_bytes(), 1, Some(v));
            }
            b.finish(1).0
        };
        // A flipped byte inside the stored block: the checksum, before any decompression.
        let mut bytes = build();
        bytes[30] ^= 0x10;
        let vfs = SimVfs::new(2);
        let t = open_bytes(&vfs, "t", &bytes);
        let mut it = TableIter::new(&t);
        assert!(matches!(it.seek_first(), Err(crate::Error::Corruption(m)) if m.contains("checksum")));
        // A declared size out of proportion, with a checksum that matches the stored bytes.
        let mut blk: Vec<u8> = lz4_flex::compress(&[7u8; 100]);
        blk.extend_from_slice(&u32::MAX.to_le_bytes());
        blk.push(Codec::ID_LZ4);
        let crc = crc32c(&blk);
        blk.extend_from_slice(&crc.to_le_bytes());
        assert!(matches!(Block::parse(blk, true), Err(Error::Corruption(m)) if m.contains("declares")));
        // An unknown codec and a size that does not match what the codec gives.
        for (id, ulen) in [(9u8, 100u32), (Codec::ID_LZ4, 99), (Codec::ID_NONE, 5)] {
            let mut blk: Vec<u8> = lz4_flex::compress(&[7u8; 100]);
            blk.extend_from_slice(&ulen.to_le_bytes());
            blk.push(id);
            let crc = crc32c(&blk);
            blk.extend_from_slice(&crc.to_le_bytes());
            assert!(matches!(Block::parse(blk, true), Err(Error::Corruption(_))), "codec {id} size {ulen}");
        }
    }

    /// Codec none writes the bytes the previous version wrote: format 3, no trailer.
    /// The digests (FNV-1a 64 of the whole file) were taken from a build before the codecs.
    #[test]
    fn codec_none_writes_the_previous_format_byte_for_byte() {
        for (block, want) in [(512usize, 0xe956_e48c_95c8_7bf4u64), (4096, 0x86ef_9fee_3ea7_ece4)] {
            let mut b = TableBuilder::new(block, 10);
            for (k, v) in sample(3000) {
                b.add(k.as_bytes(), 1, Some(&v));
            }
            let (bytes, _) = b.finish(1);
            assert_eq!(u64::from_le_bytes(bytes[bytes.len() - FOOTER + 48..bytes.len() - FOOTER + 56].try_into().unwrap()), MAGIC);
            let digest = bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &c| (h ^ c as u64).wrapping_mul(0x0100_0000_01b3));
            assert_eq!(digest, want, "block size {block}");
        }
    }

    /// Cost of walking every entry of a table held in the cache (the best of 300 walks),
    /// run with `--ignored --nocapture`; used for OliviaDB/oliviadb#426.
    #[test]
    #[ignore = "timing measurement"]
    fn walk_cost() {
        let vfs = SimVfs::new(5);
        let mut b = TableBuilder::new(4096, 10);
        for i in 0..20000u32 {
            b.add(format!("Part/P1/L2/c{:06}/L3/c{:06}", i / 50, i).as_bytes(), 1, Some(format!("{{\"name\":\"node {i}\",\"qty\":{}}}", i % 100).as_bytes()));
        }
        let (bytes, _) = b.finish(1);
        let mut f = vfs.create("t").unwrap();
        f.append(&bytes).unwrap();
        let v: Arc<dyn Vfs> = vfs.clone();
        let t = Table::open(1, v, "t", Node::new(64 << 20, 8, usize::MAX)).unwrap();
        let mut best = u128::MAX;
        for _ in 0..300 {
            let s = std::time::Instant::now();
            let mut it = TableIter::new(&t);
            it.seek_first().unwrap();
            let mut n = 0u64;
            while it.valid() {
                n += it.key().len() as u64 + it.value().map_or(0, |v| v.len()) as u64;
                it.next().unwrap();
            }
            std::hint::black_box(n);
            best = best.min(s.elapsed().as_nanos());
        }
        eprintln!("WALK best {} ns per entry", best as f64 / 20000.0);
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
            Arc::new(Block::parse(d, false).unwrap())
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

    fn small_block(n: u8) -> Arc<Block> {
        let mut d = vec![0u8; n as usize];
        d.extend_from_slice(&u32::from(n).to_le_bytes());
        d.extend_from_slice(&1u32.to_le_bytes());
        let crc = crc32c(&d);
        d.extend_from_slice(&crc.to_le_bytes());
        Arc::new(Block::parse(d, false).unwrap())
    }

    /// Dropping a table finds its blocks through the per-table index, also after some of them
    /// were evicted or replaced, and leaves the accounting and other tables intact.
    #[test]
    fn forgetting_a_table_after_evictions_and_reinsertions() {
        let mut c = BlockCache::new(3000);
        for round in 0..3 {
            for t in 1..=4u64 {
                for b in 0..30u32 {
                    c.put_prio(t, b, small_block(10 + (b % 5) as u8), 1 + (round % 2) as u8);
                }
            }
        }
        c.forget_table(2);
        c.forget_table(2);
        c.forget_table(99);
        assert!((0..30).all(|b| c.get(2, b).is_none()));
        assert!(!c.by_table.contains_key(&2));
        let live: usize = c.slots.iter().filter_map(|s| s.block.as_ref()).map(|b| b.mem_size()).sum();
        assert_eq!(c.used(), live);
        assert_eq!(c.map.len(), c.slots.iter().filter(|s| s.block.is_some()).count());
        assert_eq!(c.by_table.values().map(|s| s.len()).sum::<usize>(), c.map.len());
        // Slots freed by the drop are reused.
        c.put_prio(2, 0, small_block(10), 1);
        assert!(c.get(2, 0).is_some());
    }

    /// Dropping a table visits only the shards and slots holding that table's blocks,
    /// independent of the cache's total shard count and total cached blocks (#470).
    #[test]
    fn forget_table_cost_is_independent_of_cache_size() {
        for (cap, bg_blocks) in [(1 << 20, 500u32), (16 << 20, 4_000), (64 << 20, 16_000)] {
            let c = ShardedCache::new(cap);
            let blk = small_block(8);
            for i in 0..bg_blocks {
                c.put_prio(100 + u64::from(i / 64), i % 64, blk.clone(), 1);
            }
            // Table 1: cold (0 cached blocks). Table 2: 1 block. Table 3: 4 blocks.
            c.put_prio(2, 0, small_block(12), 1);
            for b in 0..4u32 {
                c.put_prio(3, b, small_block(16), 1);
            }

            let before_used = c.used();
            let (sh0, sl0) = c.forget_visits();
            c.forget_table(1);
            let (sh1, sl1) = c.forget_visits();
            assert_eq!(sh1 - sh0, 0, "cap {cap}: cold table should lock 0 shards");
            assert_eq!(sl1 - sl0, 0, "cap {cap}: cold table should visit 0 slots");
            assert_eq!(c.used(), before_used);

            c.forget_table(2);
            let (sh2, sl2) = c.forget_visits();
            assert_eq!(sh2 - sh1, 1, "cap {cap}: 1-block table should lock 1 shard");
            assert_eq!(sl2 - sl1, 1, "cap {cap}: 1-block table should visit 1 slot");
            assert!(c.get(2, 0).is_none());

            c.forget_table(3);
            let (sh3, sl3) = c.forget_visits();
            assert!(sh3 - sh2 <= 4, "cap {cap}: 4-block table locked {} shards", sh3 - sh2);
            assert_eq!(sl3 - sl2, 4, "cap {cap}: 4-block table should visit 4 slots");
            assert!((0..4).all(|b| c.get(3, b).is_none()));

            let live: usize =
                c.shards.iter().map(|s| s.read().unwrap().slots.iter().filter_map(|sl| sl.block.as_ref()).map(|b| b.mem_size()).sum::<usize>()).sum();
            assert_eq!(c.used(), live);
            assert_sharded_invariants(&c);
        }
    }

    /// Verify every shard's byte/slot accounting and exact agreement with `table_shards`.
    fn assert_sharded_invariants(c: &ShardedCache) {
        let mut expected_masks: FxHashMap<u64, u64> = FxHashMap::default();
        let mut total_live = 0usize;
        for (idx, shard) in c.shards.iter().enumerate() {
            let s = shard.read().unwrap();
            let live: usize = s.slots.iter().filter_map(|sl| sl.block.as_ref()).map(|b| b.mem_size()).sum();
            assert_eq!(s.used(), live, "shard {idx}: used mismatch");
            assert_eq!(s.map.len(), s.slots.iter().filter(|sl| sl.block.is_some()).count(), "shard {idx}: map len mismatch");
            assert_eq!(s.by_table.values().map(|set| set.len()).sum::<usize>(), s.map.len(), "shard {idx}: by_table len mismatch");
            for (&t, set) in &s.by_table {
                assert!(!set.is_empty(), "shard {idx}: empty by_table set for table {t}");
                *expected_masks.entry(t).or_insert(0) |= 1u64 << idx;
            }
            total_live += live;
        }
        assert_eq!(c.used(), total_live);
        let ts = c.table_shards.lock().unwrap();
        assert_eq!(*ts, expected_masks, "table_shards bitmask must match shard by_table maps");
    }

    /// Evictions, self-evictions, reinsertions, repeated drops and concurrent puts/gets/forgets
    /// keep shard masks and capacity accounting exact.
    #[test]
    fn sharded_cache_forget_accounting_after_evictions_and_concurrency() {
        // Tight multi-shard cache (4 MiB -> 4 shards, then shrink cap via small test):
        // fill each shard well past its 1 MiB capacity with 4 KiB-ish blocks? Use 8 MiB
        // and blocks of ~256 B? Simpler: construct a 4-shard cache with tight 400 B/shard cap
        // directly so every insert triggers CLOCK eviction.
        let c = ShardedCache {
            shards: (0..8).map(|_| std::sync::RwLock::new(BlockCache::new(300))).collect(),
            table_shards: std::sync::Mutex::new(FxHashMap::default()),
            forget_shard_visits: AtomicU64::new(0),
        };
        for round in 0..5u8 {
            for t in 1..=12u64 {
                for b in 0..8u32 {
                    c.put_prio(t, b, small_block(10 + (b % 7) as u8), 1 + (round % 2));
                }
            }
            if round % 2 == 0 {
                c.forget_table(2);
                c.forget_table(5);
                c.forget_table(999);
                assert_sharded_invariants(&c);
            }
        }
        // Evict everything of table 1 by flooding with other tables, then forget table 1:
        // its bitmask should already be empty so forgetting it locks 0 shards.
        for t in 100..150u64 {
            for b in 0..16u32 {
                c.put_prio(t, b, small_block(20), 1);
            }
        }
        assert_sharded_invariants(&c);
        let (sh0, sl0) = c.forget_visits();
        c.forget_table(1);
        let (sh1, sl1) = c.forget_visits();
        assert_eq!((sh1 - sh0, sl1 - sl0), (0, 0), "fully evicted table should visit 0 shards and 0 slots");
        assert_sharded_invariants(&c);

        // Concurrent readers, writers and table drops across 6 threads.
        let shared = Arc::new(ShardedCache {
            shards: (0..16).map(|_| std::sync::RwLock::new(BlockCache::new(600))).collect(),
            table_shards: std::sync::Mutex::new(FxHashMap::default()),
            forget_shard_visits: AtomicU64::new(0),
        });
        let blk = small_block(24);
        let mut threads = vec![];
        for tid in 0..4u64 {
            let sc = shared.clone();
            let b = blk.clone();
            threads.push(std::thread::spawn(move || {
                for step in 0..1500u32 {
                    let t = 1 + ((u64::from(step) + tid * 7) % 24);
                    let bn = step % 16;
                    sc.put_prio(t, bn, b.clone(), 1);
                    let _ = sc.get(t, bn);
                }
            }));
        }
        for tid in 0..2u64 {
            let sc = shared.clone();
            threads.push(std::thread::spawn(move || {
                for step in 0..600u64 {
                    sc.forget_table(1 + ((step + tid * 5) % 24));
                }
            }));
        }
        for th in threads {
            th.join().unwrap();
        }
        assert_sharded_invariants(&shared);
    }

    /// Cost of dropping small tables from a cache of 10,000 / 100,000 / 1,000,000 blocks
    /// (`cargo test --release -p oliviadb-core --lib forget_cost -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn forget_cost() {
        for n in [10_000u32, 100_000, 1_000_000] {
            let mut c = BlockCache::new(usize::MAX);
            for b in 0..n {
                c.put_prio(u64::from(b / 100), b % 100, small_block(8), 1);
            }
            let t0 = std::time::Instant::now();
            for t in 0..10u64 {
                c.forget_table(t);
            }
            eprintln!("cache of {n} blocks: 10 table drops in {:?}", t0.elapsed());
        }
    }

    #[test]
    fn malformed_block_restart_count_is_corruption() {
        for bad_count in [0u32, 100, u32::MAX] {
            let mut blk = vec![0u8; 16];
            blk.extend_from_slice(&bad_count.to_le_bytes());
            let crc = crc32c(&blk);
            blk.extend_from_slice(&crc.to_le_bytes());
            assert!(matches!(Block::parse(blk, false), Err(Error::Corruption(_))), "count {bad_count} must be corruption");
        }

        // A table whose data block has a valid checksum but a restart count past the block start.
        let mut b = TableBuilder::new(128, 10);
        b.add(b"k1", 1, Some(b"v1"));
        let (mut bytes, _) = b.finish(1);
        let vfs = SimVfs::new(6);
        let mut f0 = vfs.create("orig").unwrap();
        f0.append(&bytes).unwrap();
        let v: Arc<dyn Vfs> = vfs.clone();
        let node = Node::new(1 << 16, 8, usize::MAX);
        let t0 = Table::open(1, v.clone(), "orig", node.clone()).unwrap();
        let loc = t0.loc(0).unwrap();
        let start = loc.off as usize;
        let end = start + loc.len as usize;
        // Overwrite the block's restart count (4 bytes before its CRC) and recompute its CRC.
        bytes[end - 8..end - 4].copy_from_slice(&1000u32.to_le_bytes());
        let new_crc = crc32c(&bytes[start..end - 4]);
        bytes[end - 4..end].copy_from_slice(&new_crc.to_le_bytes());

        let mut f = vfs.create("bad").unwrap();
        f.append(&bytes).unwrap();
        let t = Table::open(2, v, "bad", node).unwrap();
        let mut it = TableIter::new(&t);
        assert!(matches!(it.seek_first(), Err(Error::Corruption(_))));
        assert!(matches!(t.get(b"k1", 1), Err(Error::Corruption(_))));
        let sc = t.scrub();
        assert!(!sc.problems.is_empty());
    }

    #[test]
    fn malformed_top_level_index_is_corruption() {
        let vfs = SimVfs::new(7);
        let v: Arc<dyn Vfs> = vfs.clone();
        let node = Node::new(1 << 16, 8, usize::MAX);

        // Format 3 table claiming nblocks = 1 but with an empty top-level index.
        let mut empty_top = vec![];
        let icrc = crc32c(&[]);
        empty_top.extend_from_slice(&icrc.to_le_bytes());
        let mut f = Vec::with_capacity(FOOTER);
        for val in [0u64, 4, 1, 0, 1, 1, MAGIC] {
            f.extend_from_slice(&val.to_le_bytes());
        }
        let fcrc = crc32c(&f);
        f.extend_from_slice(&fcrc.to_le_bytes());
        f.resize(FOOTER, 0);
        empty_top.extend_from_slice(&f);
        assert!(matches!(Table::open_written(1, v.clone(), "empty-top", node.clone(), &empty_top), Err(Error::Corruption(_))));

        // Format 3 table whose first top-level partition starts at block 1 instead of 0.
        let mut index = vec![];
        put_varint(&mut index, 1);
        index.push(b'a');
        index.extend_from_slice(&1u64.to_le_bytes());
        put_varint(&mut index, 0); // poff
        put_varint(&mut index, 0); // plen
        put_varint(&mut index, 1); // first = 1 (!= 0)
        let icrc = crc32c(&index);
        index.extend_from_slice(&icrc.to_le_bytes());
        let mut bad_first = index.clone();
        let mut f = Vec::with_capacity(FOOTER);
        for val in [0u64, index.len() as u64, 2, 0, 1, 1, MAGIC] {
            f.extend_from_slice(&val.to_le_bytes());
        }
        let fcrc = crc32c(&f);
        f.extend_from_slice(&fcrc.to_le_bytes());
        f.resize(FOOTER, 0);
        bad_first.extend_from_slice(&f);
        assert!(matches!(Table::open_written(2, v, "bad-first", node, &bad_first), Err(Error::Corruption(_))));
    }

    #[test]
    fn footer_block_count_exceeds_file_size_is_corruption() {
        let vfs = SimVfs::new(9);
        let v: Arc<dyn Vfs> = vfs.clone();
        let node = Node::new(1 << 16, 8, usize::MAX);

        // Format 3 table with 64 bytes of data, one top-level partition covering those 64 bytes,
        // and a footer claiming 0x00d7_0000_0002 blocks (far more than can fit in the file or
        // in the partition). Opening must refuse it before any allocation.
        let mut raw = vec![0u8; 64];
        let index_off = raw.len() as u64;
        let mut index = vec![];
        put_varint(&mut index, 1);
        index.push(b'a');
        index.extend_from_slice(&1u64.to_le_bytes());
        put_varint(&mut index, 0); // poff
        put_varint(&mut index, 64); // plen
        put_varint(&mut index, 0); // first = 0
        let icrc = crc32c(&index);
        index.extend_from_slice(&icrc.to_le_bytes());
        raw.extend_from_slice(&index);
        let mut f = Vec::with_capacity(FOOTER);
        for val in [index_off, index.len() as u64, 0x00d7_0000_0002, 0, 1, 1, MAGIC] {
            f.extend_from_slice(&val.to_le_bytes());
        }
        let fcrc = crc32c(&f);
        f.extend_from_slice(&fcrc.to_le_bytes());
        f.resize(FOOTER, 0);
        raw.extend_from_slice(&f);
        let err = Table::open_written(3, v, "huge-nblocks", node, &raw).err().expect("must fail");
        assert!(matches!(err, Error::Corruption(_)), "{err}");
    }
}
