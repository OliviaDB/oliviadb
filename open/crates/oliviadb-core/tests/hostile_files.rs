// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Hostile store files: a log or manifest whose size (a sparse file) or record header
//! claims gigabytes, a table whose checksummed footer or index holds offsets that overflow
//! or point outside the file. Each must be read with bounded memory and end as the
//! format's own rules say (spec/storage-format.md: a damaged final record is a torn tail and
//! is cut off; numbers that do not fit the file are corruption), never as an allocation of
//! the size the file claims.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::crc32c::crc32c;
use oliviadb_core::node::Node;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::table::{MAGIC, MAGIC2, Table};
use oliviadb_core::vfs::{OsVfs, StoreLock, VFile, Vfs};
use oliviadb_core::{Db, Error, Options, Result, manifest, wal};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

const GIB: u64 = 1 << 30;
/// The largest single read the readers may make here: their window and a header, with room.
const MAX_READ: u64 = 4 << 20;

/// The operating system's files, refusing (and recording) any read longer than
/// [`MAX_READ`]: reading a whole multi-gigabyte file at once fails here instead of
/// allocating its size.
struct Bounded {
    peak: Arc<AtomicU64>,
}

struct BoundedFile {
    inner: Box<dyn VFile>,
    peak: Arc<AtomicU64>,
}

impl VFile for BoundedFile {
    fn len(&self) -> Result<u64> {
        self.inner.len()
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<()> {
        let n = buf.len() as u64;
        self.peak.fetch_max(n, Ordering::Relaxed);
        if n > MAX_READ {
            return Err(Error::Io(std::io::Error::other(format!("one read of {n} bytes"))));
        }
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

impl Bounded {
    fn wrap(&self, f: Box<dyn VFile>) -> Box<dyn VFile> {
        Box::new(BoundedFile { inner: f, peak: self.peak.clone() })
    }
}

impl Vfs for Bounded {
    fn create(&self, path: &str) -> Result<Box<dyn VFile>> {
        Ok(self.wrap(OsVfs.create(path)?))
    }
    fn open(&self, path: &str) -> Result<Box<dyn VFile>> {
        Ok(self.wrap(OsVfs.open(path)?))
    }
    fn exists(&self, path: &str) -> bool {
        OsVfs.exists(path)
    }
    fn remove(&self, path: &str) -> Result<()> {
        OsVfs.remove(path)
    }
    fn rename(&self, from: &str, to: &str) -> Result<()> {
        OsVfs.rename(from, to)
    }
    fn list(&self, dir: &str) -> Result<Vec<String>> {
        OsVfs.list(dir)
    }
    fn mkdir_all(&self, dir: &str) -> Result<()> {
        OsVfs.mkdir_all(dir)
    }
    fn sync_dir(&self, dir: &str) -> Result<()> {
        OsVfs.sync_dir(dir)
    }
    fn lock_store(&self, dir: &str) -> Result<StoreLock> {
        OsVfs.lock_store(dir)
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let d = std::env::temp_dir().join(format!("oliviadb-hostile-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        TempDir(d)
    }
    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn put(k: &str, v: &str) -> (Vec<u8>, Option<Vec<u8>>) {
    (k.as_bytes().to_vec(), Some(v.as_bytes().to_vec()))
}

fn open(vfs: Arc<dyn Vfs>, dir: &str) -> Result<Db> {
    Db::open(vfs, dir, Options::tiny(), Arc::new(ManualClock::new(1000)))
}

/// A store with two committed keys, closed; returns the newest file of its directory whose
/// name starts with `prefix`.
fn store_with_two_keys(dir: &TempDir, prefix: &str) -> PathBuf {
    let mut db = open(OsVfs::arc(), dir.path()).unwrap();
    db.commit(&[put("a", "1")]).unwrap();
    db.commit(&[put("b", "2")]).unwrap();
    drop(db);
    let mut names: Vec<String> =
        std::fs::read_dir(&dir.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|n| n.starts_with(prefix)).collect();
    names.sort();
    dir.0.join(names.last().expect("a file of the store"))
}

// NTFS does not make holes in an ordinary file when it is extended.
fn extend_sparse(file: &std::fs::File, size: u64) {
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        use std::os::windows::io::AsRawHandle;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn DeviceIoControl(
                file: *mut c_void,
                code: u32,
                input: *mut c_void,
                input_len: u32,
                output: *mut c_void,
                output_len: u32,
                returned: *mut u32,
                overlapped: *mut c_void,
            ) -> i32;
        }
        const FSCTL_SET_SPARSE: u32 = 0x0009_00c4;
        let mut returned = 0;
        let null = std::ptr::null_mut();
        // SAFETY: this is a synchronous writable handle, and FSCTL_SET_SPARSE accepts
        // no input/output buffers to set (rather than clear) the sparse attribute.
        let ok = unsafe { DeviceIoControl(file.as_raw_handle(), FSCTL_SET_SPARSE, null, 0, null, 0, &mut returned, null) };
        assert_ne!(ok, 0, "FSCTL_SET_SPARSE: {}", std::io::Error::last_os_error());
    }
    file.set_len(size).unwrap();
}

/// Append a record header (checksum, payload length) that is not a record, then make the
/// file `size` bytes long without writing them (a sparse file). Returns the length before.
fn append_bogus_header(path: &Path, plen: u32, size: u64) -> u64 {
    use std::io::{Seek, SeekFrom, Write};
    // SetEndOfFile on Windows requires GENERIC_WRITE, not an append-only handle.
    let mut f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    let before = f.seek(SeekFrom::End(0)).unwrap();
    f.write_all(&0xDEAD_BEEFu32.to_le_bytes()).unwrap();
    f.write_all(&plen.to_le_bytes()).unwrap();
    extend_sparse(&f, size);
    before
}

fn reopen_bounded(dir: &TempDir) -> (Result<Db>, u64) {
    let peak = Arc::new(AtomicU64::new(0));
    let db = open(Arc::new(Bounded { peak: peak.clone() }), dir.path());
    (db, peak.load(Ordering::Relaxed))
}

fn latest(db: &Db, k: &str) -> Option<Vec<u8>> {
    db.get(k.as_bytes(), u64::MAX).unwrap()
}

#[test]
fn a_sparse_multi_gigabyte_log_with_a_bogus_header_opens_in_bounded_memory() {
    // After two committed records: a header claiming 2 GiB of payload (inside the 3 GiB
    // file) whose checksum is wrong, and nothing but zeros after it. That is a torn tail:
    // the store opens with both commits and the log is cut back to them. Before the fix the
    // whole 3 GiB file was read into one buffer.
    let dir = TempDir::new("wal");
    let log = store_with_two_keys(&dir, "wal-");
    let good = append_bogus_header(&log, 2 << 30, 3 * GIB);
    let (db, peak) = reopen_bounded(&dir);
    let db = db.expect("the store opens");
    assert_eq!(latest(&db, "a").as_deref(), Some(&b"1"[..]));
    assert_eq!(latest(&db, "b").as_deref(), Some(&b"2"[..]));
    assert!(peak <= MAX_READ, "largest read {peak} bytes");
    drop(db);
    assert_eq!(std::fs::metadata(&log).unwrap().len(), good, "the torn tail is cut off");
}

#[test]
fn a_sparse_multi_gigabyte_manifest_with_an_oversized_record_opens_in_bounded_memory() {
    // The same for the manifest: an appended record header claims 2 GiB, the checksum is
    // wrong, the rest of the 3 GiB file is zeros. The damaged final record is dropped.
    let dir = TempDir::new("manifest");
    let mf = store_with_two_keys(&dir, "MANIFEST-");
    let good = append_bogus_header(&mf, 2 << 30, 3 * GIB);
    let (db, peak) = reopen_bounded(&dir);
    let db = db.expect("the store opens");
    assert_eq!(latest(&db, "b").as_deref(), Some(&b"2"[..]));
    assert!(peak <= MAX_READ, "largest read {peak} bytes");
    drop(db);
    assert_eq!(std::fs::metadata(&mf).unwrap().len(), good, "the damaged record is cut off");
}

#[test]
fn a_sparse_multi_gigabyte_current_file_is_corruption() {
    // CURRENT names the live manifest (some 20 bytes). One of 3 GiB is damage, refused
    // before it is read; before the fix it was read whole.
    let dir = TempDir::new("current");
    store_with_two_keys(&dir, "MANIFEST-");
    let current = std::fs::OpenOptions::new().write(true).open(dir.0.join("CURRENT")).unwrap();
    extend_sparse(&current, 3 * GIB);
    drop(current);
    let (db, peak) = reopen_bounded(&dir);
    let e = db.err().expect("refused");
    assert!(matches!(e, Error::Corruption(ref m) if m.starts_with("CURRENT holds")), "{e}");
    assert!(peak <= MAX_READ, "largest read {peak} bytes");
}

/// A log or manifest file held in memory.
struct Mem(Vec<u8>);

impl VFile for Mem {
    fn len(&self) -> Result<u64> {
        Ok(self.0.len() as u64)
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<()> {
        let off = off as usize;
        buf.copy_from_slice(&self.0[off..off + buf.len()]);
        Ok(())
    }
    fn append(&mut self, data: &[u8]) -> Result<()> {
        self.0.extend_from_slice(data);
        Ok(())
    }
    fn sync(&mut self) -> Result<()> {
        Ok(())
    }
    fn truncate(&mut self, len: u64) -> Result<()> {
        self.0.truncate(len as usize);
        Ok(())
    }
}

#[test]
fn a_record_longer_than_the_rest_of_the_file_is_a_torn_tail() {
    // A header whose length is more than the file has left is not a record: with nothing
    // valid after it, it is the torn tail, for the log and the manifest alike.
    let mut log = vec![];
    wal::encode(7, &[put("k", "v")], &mut log).unwrap();
    let good = log.len() as u64;
    log.extend_from_slice(&1u32.to_le_bytes());
    log.extend_from_slice(&(u32::MAX - 3).to_le_bytes());
    log.extend_from_slice(&[0x55; 100]);
    let (recs, valid) = wal::read_all(&Mem(log)).unwrap();
    assert_eq!((recs.len(), valid), (1, good));

    let mut mf = vec![];
    manifest::encode_batch(&[manifest::Edit::NextId(3)], &mut mf).unwrap();
    let good = mf.len() as u64;
    mf.extend_from_slice(&1u32.to_le_bytes());
    mf.extend_from_slice(&u32::MAX.to_le_bytes());
    mf.extend_from_slice(&[0x55; 100]);
    let (batches, valid) = manifest::read_all(&Mem(mf)).unwrap();
    assert_eq!((batches, valid), (vec![vec![manifest::Edit::NextId(3)]], good));
}

#[test]
fn damage_followed_by_a_valid_record_beyond_the_first_window_is_corruption() {
    // The search for valid records after a damaged one reads the file in windows; a valid
    // record megabytes later (past the first window) still makes the damage corruption, as
    // it did when the whole file was searched at once.
    let mut log = vec![];
    wal::encode(1, &[put("a", "1")], &mut log).unwrap();
    log.extend_from_slice(&[0xAB; 16]);
    log.resize(3 << 20, 0);
    wal::encode(2, &[put("b", "2")], &mut log).unwrap();
    let e = wal::read_all(&Mem(log.clone())).unwrap_err();
    assert!(matches!(e, Error::Corruption(ref m) if m.contains("followed by valid records")), "{e}");
    // Without the later record it is a torn tail.
    log.truncate(3 << 20);
    let (recs, _) = wal::read_all(&Mem(log)).unwrap();
    assert_eq!(recs.len(), 1);

    let mut mf = vec![];
    manifest::encode_batch(&[manifest::Edit::NextId(1)], &mut mf).unwrap();
    mf.extend_from_slice(&[0xAB; 16]);
    mf.resize(3 << 20, 0);
    manifest::encode_batch(&[manifest::Edit::NextId(2)], &mut mf).unwrap();
    let e = manifest::read_all(&Mem(mf)).unwrap_err();
    assert!(matches!(e, Error::Corruption(ref m) if m.contains("followed by valid records")), "{e}");
}

fn varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// Append `body` and a CRC-32C of it.
fn with_crc(mut body: Vec<u8>) -> Vec<u8> {
    let c = crc32c(&body);
    body.extend_from_slice(&c.to_le_bytes());
    body
}

/// A table footer whose checksum is right, whatever its numbers.
fn footer(index_off: u64, index_len: u64, nblocks: u64, magic: u64) -> Vec<u8> {
    let mut f = vec![];
    for v in [index_off, index_len, nblocks, 0, 1, 1, magic] {
        f.extend_from_slice(&v.to_le_bytes());
    }
    let mut f = with_crc(f);
    f.resize(64, 0);
    f
}

/// An index entry (format 2) or index partition entry (format 3): key, version, block and
/// filter locations.
fn entry(key: &[u8], ts: u64, loc: [u64; 4]) -> Vec<u8> {
    let mut e = vec![];
    varint(&mut e, key.len() as u64);
    e.extend_from_slice(key);
    e.extend_from_slice(&ts.to_le_bytes());
    for v in loc {
        varint(&mut e, v);
    }
    e
}

fn open_table(bytes: &[u8]) -> Result<Table> {
    let sim = SimVfs::new(1);
    let vfs: Arc<dyn Vfs> = sim;
    let mut f = vfs.create("t-1.sst").unwrap();
    f.append(bytes).unwrap();
    f.sync().unwrap();
    Table::open(1, vfs, "t-1.sst", Node::new(1 << 20, 16, usize::MAX))
}

#[test]
fn a_checksummed_footer_whose_index_range_overflows_is_corruption() {
    // index_off + index_len wraps around 2^64 (to 8, inside the file): before the fix the
    // sum wrapped in a release build, passed the range check, and the index was read at
    // offset 2^64 - 8.
    let mut t = vec![0u8; 100];
    t.extend(footer(u64::MAX - 7, 16, 0, MAGIC2));
    let e = open_table(&t).err().expect("refused");
    assert!(matches!(e, Error::Corruption(ref m) if m.contains("bad footer offsets")), "{e}");
    // And an index longer than the file, without overflow.
    let mut t = vec![0u8; 100];
    t.extend(footer(0, 1 << 40, 0, MAGIC2));
    let e = open_table(&t).err().expect("refused");
    assert!(matches!(e, Error::Corruption(ref m) if m.contains("bad footer offsets")), "{e}");
}

#[test]
fn a_checksummed_index_entry_outside_the_file_is_corruption_at_open() {
    // Format 2: the whole index is read at open. A block of 2^40 bytes at offset 0 lies
    // past the index; before the fix the table opened and the first read of that block
    // allocated its length.
    let mut t = vec![0u8; 32];
    let index_off = t.len() as u64;
    let index = with_crc(entry(b"k", 1, [0, 1 << 40, 0, 0]));
    t.extend_from_slice(&index);
    t.extend(footer(index_off, index.len() as u64, 1, MAGIC2));
    let e = open_table(&t).err().expect("refused");
    assert!(matches!(e, Error::Corruption(ref m) if m.contains("bad index entry")), "{e}");
}

#[test]
fn a_checksummed_index_partition_entry_outside_the_file_is_corruption_when_read() {
    // Format 3: an index partition (its own checksum right) places the block at offset 0
    // with 2 GiB; the partition is read on the first lookup. Before the fix that lookup
    // allocated 2 GiB and failed reading past the end of the file, an I/O error rather than
    // corruption.
    let mut t = vec![0u8; 32];
    let poff = t.len() as u64;
    let mut part = entry(b"k", 1, [0, 2 << 30, 0, 0]);
    part.extend_from_slice(&0u32.to_le_bytes()); // the entry's offset in the partition
    part.extend_from_slice(&1u32.to_le_bytes()); // one entry
    let part = with_crc(part);
    t.extend_from_slice(&part);
    let index_off = t.len() as u64;
    let mut top = vec![];
    varint(&mut top, 1);
    top.extend_from_slice(b"k");
    top.extend_from_slice(&1u64.to_le_bytes());
    for v in [poff, part.len() as u64, 0] {
        varint(&mut top, v);
    }
    let top = with_crc(top);
    t.extend_from_slice(&top);
    t.extend(footer(index_off, top.len() as u64, 1, MAGIC));
    let table = open_table(&t).expect("the top-level index is sane");
    let e = table.get(b"k", 1).expect_err("refused");
    assert!(matches!(e, Error::Corruption(ref m) if m.contains("outside the table")), "{e}");
}
