// SPDX-License-Identifier: Apache-2.0

use oliviadb_core::clock::{LOGICAL_BITS, ManualClock};
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Options};
use oliviadb_ops::pitr::{self, Inventory};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        // The clock alone can repeat between tests started together; the counter cannot.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nonce = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("oliviadb-pitr-{}-{nonce}-{n}", std::process::id()));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn path(&self, n: &str) -> PathBuf {
        self.0.join(n)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn open(p: &Path, opts: Options) -> Db {
    Db::open(OsVfs::arc(), p.to_str().unwrap(), opts, Arc::new(ManualClock::new(12))).unwrap()
}
fn put(key: &[u8], value: &[u8]) -> (Vec<u8>, Option<Vec<u8>>) {
    (key.to_vec(), Some(value.to_vec()))
}
fn inventory(p: PathBuf) -> Inventory {
    Inventory { store: Some(p), ..Inventory::default() }
}

#[test]
fn replay_matches_reference_after_rollover_reopen_and_gc() {
    let scratch = Scratch::new();
    let source = scratch.path("source");
    let base = scratch.path("base");
    let archive = scratch.path("log");
    let inv = inventory(source.clone());
    let reference = scratch.path("reference");
    let opts = Options { memtable_bytes: 4096, sync: false, background: true, ..Options::default() };
    for p in [&source, &reference] {
        let mut db = open(p, opts.clone());
        db.commit(&[put(b"remove", b"obsolete"), put(b"keep", b"base")]).unwrap();
        db.sync_log().unwrap();
    }
    let baseline = pitr::begin(&inv, &base).unwrap();
    let at = pitr::timestamp_version((baseline >> LOGICAL_BITS) + 2).unwrap();
    {
        let mut db = open(&source, opts.clone());
        let mut test_oracle = open(&reference, opts.clone());
        for n in 0..45 {
            let key = format!("fixture-{n:03}");
            let batch = [put(key.as_bytes(), &[n; 1024]), put(b"keep", &[n])];
            let version = db.commit(&batch).unwrap();
            assert!(version > baseline && version < at);
            test_oracle.commit(&batch).unwrap();
        }
        db.apply_replicated(at, &[(b"remove".to_vec(), None), put(b"last-included", b"yes")]).unwrap();
        test_oracle.commit(&[(b"remove".to_vec(), None), put(b"last-included", b"yes")]).unwrap();
        db.sync_log().unwrap();
        test_oracle.sync_log().unwrap();
        db.flush().unwrap();
        assert!(db.wal_sequence() > 2);
    }
    {
        let mut db = open(&source, opts);
        let newer = db.commit(&[put(b"keep", b"too new"), put(b"remove", b"resurrected")]).unwrap();
        assert!(newer > at);
        db.set_gc_watermark(newer).unwrap();
        db.compact_full().unwrap();
        assert_eq!(db.get(b"keep", u64::MAX).unwrap().as_deref(), Some(b"too new".as_slice()));
        assert!(pitr::archive(&inv, &base, &archive).unwrap_err().contains("open"));
        assert!(!archive.exists());
    }
    let (sealed, bytes) = pitr::archive(&inv, &base, &archive).unwrap();
    assert!(at < sealed && bytes > 45 * 1024);
    pitr::end(&inv, &base).unwrap();
    // After `end` the retention is off: archiving says so and what to do, not the operating system's error.
    let e = pitr::archive(&inv, &base, &scratch.path("after-end")).unwrap_err();
    assert!(e.contains("WAL retention is not on") && e.contains("pitr begin") && !e.contains("No such file"), "{e}");
    // No original source is consulted during recovery, after normal reopen has retired WALs.
    let db = open(&source, Options::default());
    assert!(fs::read_dir(&source).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().starts_with("wal-")).count() < 3);
    drop(db);
    let restored = scratch.path("restored");
    assert_eq!(pitr::restore(&base, &archive, &restored, at, None).unwrap(), 46);
    let expected = inventory(reference.clone());
    assert_eq!(pitr::verify(&restored, &expected).unwrap(), (at, 47));
    // The reference goes on after the cut (a version past it, as a server that kept running writes).
    open(&reference, Options::default()).apply_replicated(at + 1, &[put(b"unexpected", b"not at the cut")]).unwrap();
    let e = pitr::verify(&restored, &expected).unwrap_err();
    assert!(e.contains("differs"), "{e}");
    // The reference was committed to after the cut: the message says it is the newer side.
    assert!(e.contains("newer than the cut") && e.contains(&at.to_string()), "{e}");
    assert!(pitr::restore(&base, &archive, &restored, at, None).unwrap_err().contains("exists"));
    for v in [baseline - 1, sealed + 1] {
        assert!(pitr::restore(&base, &archive, &scratch.path("outside"), v, None).unwrap_err().contains("outside sealed coverage"));
    }
}

#[test]
fn archive_rejects_mixed_baselines_missing_logs_and_changed_bytes() {
    let scratch = Scratch::new();
    let src = scratch.path("src");
    let inv = inventory(src.clone());
    let other = scratch.path("other");
    let wrong = inventory(other.clone());
    let base = scratch.path("base");
    let other_base = scratch.path("other-base");
    let log = scratch.path("log");
    let dst = scratch.path("new");
    for s in [&src, &other] {
        open(s, Options::default()).commit(&[put(b"a", b"base")]).unwrap();
    }
    pitr::begin(&inv, &base).unwrap();
    pitr::begin(&wrong, &other_base).unwrap();
    assert!(pitr::archive(&wrong, &base, &log).unwrap_err().contains("not retaining WAL for this baseline"));
    let (at, seq) = {
        let mut db = open(&src, Options::default());
        let seq = db.wal_sequence();
        let at = db.commit(&[put(b"a", b"new")]).unwrap();
        db.flush().unwrap();
        (at, seq)
    };
    pitr::archive(&inv, &base, &log).unwrap();
    assert!(pitr::restore(&other_base, &log, &dst, at, None).unwrap_err().contains("does not match"));
    let entry = format!("wal-{seq:08}.log");
    let path = log.join("0").join(&entry);
    let mut bytes = fs::read(&path).unwrap();
    bytes[0] ^= 1;
    fs::write(&path, bytes).unwrap();
    assert!(pitr::restore(&base, &log, &dst, at, None).unwrap_err().contains("checksum"));
    assert!(!dst.exists());
    fs::remove_file(src.join(&entry)).unwrap();
    assert!(pitr::archive(&inv, &base, &scratch.path("gap")).unwrap_err().contains(&entry));
    assert!(!scratch.path("gap").exists());
    let seq = open(&src, Options::default()).wal_sequence();
    fs::remove_file(src.join(format!("wal-{seq:08}.log"))).unwrap();
    // A broken retained log is its own fault: the log is named and so is the way out (a new
    // baseline), not only that a file of the store is missing (#881).
    let refused = pitr::archive(&inv, &base, &scratch.path("missing-active")).unwrap_err();
    for part in ["gap in active WAL", &format!("wal-{seq:08}.log"), "pitr begin"] {
        assert!(refused.contains(part), "{part}: {refused}");
    }
}

/// A format mark of this format, with a writer no release has.
const MARK: &[u8] = br#"{"oliviadb_format": 2, "written_by": "mark-fixture", "features": []}"#;

#[test]
fn a_cut_replays_every_tree_and_recovers_cross_store_units() {
    let scratch = Scratch::new();
    let sys = scratch.path("sys");
    let mapped = scratch.path("mapped");
    let server = scratch.path("server");
    let mut paths: Vec<_> = oliviadb_ops::backup::SERVER_TREES.iter().map(|n| server.join(n)).collect();
    paths.extend([sys.clone(), mapped.clone()]);
    for p in &paths {
        open(p, Options::default()).commit(&[put(b"k", b"base")]).unwrap();
    }
    // The memory directory's format mark: baseline and restore carry its bytes, so a start on the
    // restored directory does not take it for data of 0.4.0 or earlier.
    fs::write(server.join("memory").join(oliviadb_ops::backup::FORMAT_FILE), MARK).unwrap();
    let keys = scratch.path("key-state-fixture");
    fs::create_dir_all(keys.join("memory/keys")).unwrap();
    // Format-only test material; no running server ever uses it.
    fs::write(keys.join("master.key"), [0; 32]).unwrap();
    fs::write(keys.join("memory/keys/6162"), b"not a key").unwrap();
    fs::write(keys.join("memory/keys/6162.destroyed"), b"").unwrap();
    let inv = Inventory { server: Some(server), store: Some(sys.clone()), maps: vec![("MAP".to_string(), mapped.clone())] };
    let base = scratch.path("base");
    let log = scratch.path("log");
    let base_v = pitr::begin(&inv, &base).unwrap();
    let prep = b"\x00\x00xtx:pitr-fixture";
    let decide = b"\x00\x00xdc:pitr-fixture";
    // From spec/storage-format.md, Units of work across trees: one before-image of k.
    let undo = b"\x00\x00\x00\x01\x00\x00\x00\x01k\x01\x00\x00\x00\x04base";
    let und = base_v + 9;
    let dec = und + 1;
    for (i, p) in paths.iter().enumerate() {
        let mut db = open(p, Options::default());
        db.apply_replicated(base_v + 1, &[put(b"all-trees", &[i as u8])]).unwrap();
    }
    let mut a = open(&sys, Options::default());
    let mut b = open(&mapped, Options::default());
    a.apply_replicated(und - 1, &[put(b"k", b"updated"), put(prep, undo)]).unwrap();
    b.apply_replicated(und, &[put(b"k", b"updated"), put(prep, undo)]).unwrap();
    a.apply_replicated(dec, &[put(decide, b"c")]).unwrap();
    a.apply_replicated(dec + 1, &[(prep.to_vec(), None)]).unwrap();
    b.apply_replicated(dec + 2, &[(prep.to_vec(), None)]).unwrap();
    a.apply_replicated(dec + 3, &[(decide.to_vec(), None)]).unwrap();
    drop((a, b));
    pitr::archive(&inv, &base, &log).unwrap();
    assert!(pitr::restore(&base, &log, &scratch.path("no-keys"), und, None).unwrap_err().contains("--keys-from is required"));
    for (at, expected) in [(und, b"base".as_slice()), (dec, b"updated".as_slice())] {
        let restored = scratch.path(&at.to_string());
        pitr::restore(&base, &log, &restored, at, Some(&keys)).unwrap();
        let mut dirs: Vec<_> = oliviadb_ops::backup::SERVER_TREES.iter().map(|n| restored.join(n)).collect();
        dirs.extend([restored.join("dli/0"), restored.join("dli/1")]);
        for (i, p) in dirs.iter().enumerate() {
            let db = open(p, Options::default());
            assert_eq!(db.get(b"all-trees", u64::MAX).unwrap(), Some(vec![i as u8]));
            assert_eq!(db.get(b"k", u64::MAX).unwrap().as_deref(), Some(if i < 3 { b"base" } else { expected }));
            assert_eq!(db.get(prep, u64::MAX).unwrap(), None);
        }
        assert_eq!(fs::read(restored.join("memory").join(oliviadb_ops::backup::FORMAT_FILE)).unwrap(), MARK);
        assert!(!restored.join("memory/keys/6162").exists());
        assert!(restored.join("memory/keys/6162.destroyed").is_file());
    }
}

#[test]
fn timestamp_end_is_inclusive_and_checked() {
    let scale = 1u64 << LOGICAL_BITS;
    assert_eq!(pitr::timestamp_version(12).unwrap(), 13 * scale - 1);
    assert_eq!(pitr::timestamp_version(u64::MAX >> LOGICAL_BITS).unwrap(), u64::MAX);
    assert!(pitr::timestamp_version((u64::MAX >> LOGICAL_BITS) + 1).is_err());
}

/// Opt-in local throughput test. Measures represented WAL bytes, not output size.
#[test]
#[ignore = "PITR throughput measurement"]
fn recover_wal_throughput() {
    let scratch = Scratch::new();
    let path = scratch.path("src");
    let base = scratch.path("base");
    let log = scratch.path("log");
    let inv = inventory(path.clone());
    drop(open(&path, Options::default()));
    pitr::begin(&inv, &base).unwrap();
    let mut db = open(&path, Options { sync: false, ..Options::default() });
    for i in 0u32..256 {
        let mut batch = Vec::new();
        for j in 0u32..128 {
            let k = (i * 128 + j).to_be_bytes().to_vec();
            batch.push((k, Some(vec![j as u8; 4096])));
        }
        db.commit(&batch).unwrap();
    }
    let at = db.sync_log().unwrap();
    drop(db);
    let start = Instant::now();
    let (_, bytes) = pitr::archive(&inv, &base, &log).unwrap();
    let capture = start.elapsed().as_secs_f64();
    let dest = scratch.path("dst");
    let start = Instant::now();
    assert_eq!(pitr::restore(&base, &log, &dest, at, None).unwrap(), 256);
    let replay = start.elapsed().as_secs_f64();
    assert_eq!(pitr::verify(&dest, &inv).unwrap().1, 32768);
    for (phase, seconds) in [("archive", capture), ("restore", replay)] {
        let gb = bytes as f64 / 1e9;
        println!("{phase}: {bytes} WAL bytes in {seconds:.3} s; {:.1} MB/s, {:.2} s/GB", 1000. * gb / seconds, seconds / gb);
    }
}

#[test]
fn sorted_bulk_load_under_wal_retention_recovers_exactly() {
    use oliviadb_dli::System;
    use oliviadb_dli::pcb::Runtime;
    use oliviadb_dli::unload::LoadOptions;

    const DBD: &str = "         DBD   NAME=PARTS,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=8
         FIELD NAME=(ID,SEQ,U),BYTES=4,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";
    let extract = |ids: &[u32]| -> String {
        let mut s = String::from("{\"oliviadb_extract\":1,\"dbd\":\"PARTS\"}\n");
        for id in ids {
            let payload = format!("{id:04}DATA");
            let hex: String = payload.bytes().map(|b| format!("{b:02X}")).collect();
            s.push_str(&format!("{{\"dbd\":\"PARTS\",\"segment\":\"PART\",\"data\":\"x:{hex}\"}}\n"));
        }
        s
    };

    let scratch = Scratch::new();
    let live = scratch.path("live");
    let base = scratch.path("baseline");
    let ref_backup = scratch.path("ref-backup");
    let reference = scratch.path("reference");
    let log_at_ref = scratch.path("log-at-ref");
    let log = scratch.path("log");
    let inv = inventory(live.clone());

    // Initial seed before PITR begins.
    {
        let mut sys = System::open(OsVfs::arc(), live.to_str().unwrap(), Options::default()).unwrap();
        sys.define_dbd(DBD).unwrap();
        let (_, n, _) = sys.load_text_with(extract(&[1]).as_bytes(), Runtime::ASCII_BE, &LoadOptions { chunk: 10, sorted: Some(true) }).unwrap();
        assert_eq!(n, 1);
    }

    let base_v = pitr::begin(&inv, &base).unwrap();

    // Sorted bulk load while WAL retention is active.
    let loaded_ids: Vec<u32> = (100..250).collect();
    {
        let mut sys = System::open(OsVfs::arc(), live.to_str().unwrap(), Options::default()).unwrap();
        sys.define_dbd(DBD).unwrap();
        let (_, n, stats) = sys.load_text_with(extract(&loaded_ids).as_bytes(), Runtime::ASCII_BE, &LoadOptions { chunk: 25, sorted: Some(true) }).unwrap();
        assert_eq!(n, loaded_ids.len() as u64);
        assert!(stats.peak_bytes > 0, "expected sorted mode to build SSTables directly");
    }

    let (after_load, _) = pitr::archive(&inv, &base, &log_at_ref).unwrap();
    assert!(after_load > base_v);
    oliviadb_ops::backup::backup(std::slice::from_ref(&live), &ref_backup).unwrap();
    oliviadb_ops::backup::restore(&ref_backup, std::slice::from_ref(&reference), None).unwrap();

    // Write more after the load: both normal commits (including modifying/adding keys) and another sorted load, then compact.
    {
        let mut sys = System::open(OsVfs::arc(), live.to_str().unwrap(), Options::default()).unwrap();
        sys.define_dbd(DBD).unwrap();
        let (_, n, _) = sys.load_text_with(extract(&[500, 501, 502]).as_bytes(), Runtime::ASCII_BE, &LoadOptions { chunk: 10, sorted: Some(false) }).unwrap();
        assert_eq!(n, 3);
        let (_, n, _) = sys.load_text_with(extract(&[900, 901]).as_bytes(), Runtime::ASCII_BE, &LoadOptions { chunk: 10, sorted: Some(true) }).unwrap();
        assert_eq!(n, 2);
        sys.db_mut(0).compact_full().unwrap();
    }

    let (sealed, _) = pitr::archive(&inv, &base, &log).unwrap();
    assert!(sealed > after_load);

    // Restore to the version after the sorted load and before the later writes, and compare exactly.
    let restored = scratch.path("restored-after-load");
    pitr::restore(&base, &log, &restored, after_load, None).unwrap();
    let (v, records) = pitr::verify(&restored, &inventory(reference.clone())).unwrap();
    assert_eq!(v, after_load);
    assert!(records >= 151, "expected seed + 150 loaded segments + catalog, got {records}");

    // Also verify restoring to the latest sealed version matches live exactly.
    let restored_latest = scratch.path("restored-latest");
    pitr::restore(&base, &log, &restored_latest, sealed, None).unwrap();
    pitr::verify(&restored_latest, &inv).unwrap();

    // And restoring to the baseline excludes the sorted load.
    let restored_base = scratch.path("restored-base");
    pitr::restore(&base, &log, &restored_base, base_v, None).unwrap();
    let base_store = scratch.path("base-ref");
    oliviadb_ops::backup::copy_tree(&base.join("0"), &base_store, false).unwrap();
    pitr::verify(&restored_base, &inventory(base_store)).unwrap();

    pitr::end(&inv, &base).unwrap();
}

#[test]
fn sorted_bulk_load_multi_chunk_wal_with_prealloc_and_interleaved_layouts_recovers_exactly() {
    use oliviadb_core::layout::Layout;
    use oliviadb_dli::System;
    use oliviadb_dli::pcb::Runtime;
    use oliviadb_dli::unload::LoadOptions;

    const DBD: &str = "         DBD   NAME=BIGP,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=REC,PARENT=0,BYTES=8192
         FIELD NAME=(ID,SEQ,U),BYTES=6,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";
    // Build two distinct layouts so the second layout definition appears mid-load after
    // the first chunk has already started the sorted Loader, exercising register_layout
    // advancing last_ts mid-load AND multi-chunk (>4 MiB) WAL splitting with log_prealloc.
    let (lay1, _) =
        Layout::parse(r#"{"fields":[{"encoding":"char(1208)","length":6,"name":"ID","number":1,"offset":0}],"length":8192,"node_type":"REC"}"#).unwrap();
    let (lay2, _) = Layout::parse(
        r#"{"fields":[{"encoding":"char(1208)","length":6,"name":"ID","number":1,"offset":0},{"encoding":"char(1208)","length":4,"name":"TAG","number":2,"offset":6}],"length":8192,"node_type":"REC"}"#,
    )
    .unwrap();
    let mut text = String::from("{\"oliviadb_extract\":1,\"dbd\":\"BIGP\"}\n");
    text.push_str(&format!("{{\"layout\":\"{}\",\"definition\":{}}}\n", lay1.id(), lay1.content.canonical()));
    let pad = "A".repeat(8182);
    // 600 records * 8192 bytes ~= 4.9 MiB > 4 MiB BULK_WAL_RECORD_BYTES -> multiple WAL records.
    for i in 0u32..600 {
        if i == 100 {
            text.push_str(&format!("{{\"layout\":\"{}\",\"definition\":{}}}\n", lay2.id(), lay2.content.canonical()));
        }
        let lay_id = if i < 100 { lay1.id() } else { lay2.id() };
        let payload = format!("{i:06}TAG1{pad}");
        let hex: String = payload.bytes().map(|b| format!("{b:02X}")).collect();
        text.push_str(&format!("{{\"dbd\":\"BIGP\",\"segment\":\"REC\",\"layout\":\"{lay_id}\",\"data\":\"x:{hex}\"}}\n"));
    }

    let scratch = Scratch::new();
    let live = scratch.path("live");
    let base = scratch.path("baseline");
    let ref_backup = scratch.path("ref-backup");
    let reference = scratch.path("reference");
    let log_at_ref = scratch.path("log-at-ref");
    let log = scratch.path("log");
    let inv = inventory(live.clone());

    // Open with DL/I store_options (which enables log_prealloc > 0).
    let dli_opts = || oliviadb_dli::store_options(None);
    {
        let mut sys = System::open(OsVfs::arc(), live.to_str().unwrap(), dli_opts()).unwrap();
        sys.define_dbd(DBD).unwrap();
    }
    let base_v = pitr::begin(&inv, &base).unwrap();

    {
        let mut sys = System::open(OsVfs::arc(), live.to_str().unwrap(), dli_opts()).unwrap();
        sys.define_dbd(DBD).unwrap();
        let (_, n, stats) = sys.load_text_with(text.as_bytes(), Runtime::ASCII_BE, &LoadOptions { chunk: 50, sorted: Some(true) }).unwrap();
        assert_eq!(n, 600);
        assert!(stats.peak_bytes > 0);
    }
    // Reopening the live store must not replay the bulk-load WAL into memory.
    {
        let db = open(&live, dli_opts());
        assert_eq!(db.recovery().commits, 0);
    }

    let (after_load, _) = pitr::archive(&inv, &base, &log_at_ref).unwrap();
    assert!(after_load > base_v);
    oliviadb_ops::backup::backup(std::slice::from_ref(&live), &ref_backup).unwrap();
    oliviadb_ops::backup::restore(&ref_backup, std::slice::from_ref(&reference), None).unwrap();

    // Write another record after the load.
    {
        let mut sys = System::open(OsVfs::arc(), live.to_str().unwrap(), dli_opts()).unwrap();
        sys.define_dbd(DBD).unwrap();
        let tail_payload = format!("000999TAIL{pad}");
        let hex: String = tail_payload.bytes().map(|b| format!("{b:02X}")).collect();
        let extra = format!("{{\"oliviadb_extract\":1,\"dbd\":\"BIGP\"}}\n{{\"dbd\":\"BIGP\",\"segment\":\"REC\",\"data\":\"x:{hex}\"}}\n");
        let (_, n, _) = sys.load_text_with(extra.as_bytes(), Runtime::ASCII_BE, &LoadOptions { chunk: 10, sorted: Some(false) }).unwrap();
        assert_eq!(n, 1);
    }

    let (sealed, _) = pitr::archive(&inv, &base, &log).unwrap();
    assert!(sealed > after_load);

    let restored = scratch.path("restored");
    let applied = pitr::restore(&base, &log, &restored, after_load, None).unwrap();
    assert!(applied >= 4, "expected layout commits + >=2 bulk-load WAL chunks, got {applied}");
    pitr::verify(&restored, &inventory(reference)).unwrap();
    pitr::end(&inv, &base).unwrap();
}

/// A sorted bulk load logged in several WAL chunks is one version: a point-in-time target
/// just before it restores none of it, any target from its version on restores all of it
/// (also one between the chunks' versions and the load's sealed `last_ts`), never a prefix.
/// The expected contents follow from what the test writes.
#[test]
fn a_target_inside_a_chunked_bulk_load_restores_all_or_none_of_it() {
    let scratch = Scratch::new();
    let live = scratch.path("live");
    let base = scratch.path("base");
    let log = scratch.path("log");
    let inv = inventory(live.clone());
    let opts = Options { sync: false, ..Options::default() };
    {
        let mut db = open(&live, opts.clone());
        db.commit(&[put(b"seed", b"base")]).unwrap();
        db.flush().unwrap();
        db.sync_log().unwrap();
    }
    let baseline = pitr::begin(&inv, &base).unwrap();
    // Five entries of 2.2 MB: one WAL chunk (4 MiB target) each.
    let keys: Vec<Vec<u8>> = (0..5).map(|i| format!("k{i}").into_bytes()).collect();
    let (load_ts, sealed_ts);
    {
        let mut db = open(&live, opts.clone());
        assert!(db.retains_wal());
        load_ts = db.next_version() + 10;
        sealed_ts = load_ts + 100;
        let mut bl = db.bulk_load_disjoint().unwrap();
        for k in &keys {
            bl.add(k, load_ts, Some(&vec![7u8; 2_200_000])).unwrap();
        }
        db.finish_bulk_load(bl, sealed_ts, 0).unwrap();
    }
    pitr::archive(&inv, &base, &log).unwrap();
    let held = |target: u64, name: &str| -> usize {
        let out = scratch.path(name);
        pitr::restore(&base, &log, &out, target, None).unwrap();
        // A store-only restore puts the tree at dli/0.
        let db = open(&out.join("dli").join("0"), opts.clone());
        assert_eq!(db.get(b"seed", u64::MAX).unwrap().as_deref(), Some(b"base".as_slice()), "{name}: seed");
        keys.iter().filter(|k| db.get(k, u64::MAX).unwrap().is_some()).count()
    };
    assert!(baseline < load_ts);
    assert_eq!(held(load_ts - 1, "before"), 0, "a target before the load restores none of it");
    assert_eq!(held(load_ts, "at"), 5, "the load's version restores all of it");
    assert_eq!(held(load_ts + 1, "after-one"), 5, "a version between the load and its seal restores all of it");
    assert_eq!(held(sealed_ts, "sealed"), 5);
}

fn read(p: &Path, key: &[u8]) -> Option<Vec<u8>> {
    open(p, Options::default()).get(key, u64::MAX).unwrap()
}

/// The WAL of a tree that stays open (the server runs) is shipped in pieces, with no stop, and
/// every cut restores exactly. Expected values are the ones the test committed itself.
#[test]
fn ship_from_a_running_tree_in_pieces_restores_each_cut() {
    let scratch = Scratch::new();
    let src = scratch.path("src");
    let inv = inventory(src.clone());
    let (base, log) = (scratch.path("base"), scratch.path("log"));
    let opts = Options { memtable_bytes: 4096, ..Options::default() };
    open(&src, opts.clone()).commit(&[put(b"k", b"base")]).unwrap();
    let baseline = pitr::begin(&inv, &base).unwrap();
    // The server keeps the tree open for the rest of the test: nothing below stops it.
    let mut live = open(&src, opts);
    let v1 = live.commit(&[put(b"k", b"one"), put(b"gone", b"x")]).unwrap();
    live.sync_log().unwrap();
    assert!(v1 > baseline);
    let (n, first) = pitr::ship(&inv, &base, &log, v1).unwrap();
    assert_eq!(n, 1);
    assert!(first > 0);
    assert_eq!(pitr::ship(&inv, &base, &log, v1).unwrap(), (0, 0), "nothing new, nothing shipped");
    // More commits, with rollovers to new log files; the second ship adds only what is new.
    for i in 0..30u8 {
        live.commit(&[put(format!("f{i:02}").as_bytes(), &[i; 512])]).unwrap();
    }
    let v2 = live.commit(&[put(b"k", b"two"), (b"gone".to_vec(), None)]).unwrap();
    live.sync_log().unwrap();
    assert!(live.wal_sequence() > 1);
    let (n, second) = pitr::ship(&inv, &base, &log, v2).unwrap();
    assert_eq!(n, 2);
    assert!(second > 30 * 512);
    // A commit after the cut is not needed by the cut; a torn record after the valid prefix is not shipped.
    let tail = src.join(format!("wal-{:08}.log", live.wal_sequence()));
    let mut f = fs::OpenOptions::new().append(true).open(&tail).unwrap();
    std::io::Write::write_all(&mut f, &[0x17; 13]).unwrap();
    assert_eq!(pitr::ship(&inv, &base, &log, v2).unwrap(), (0, 0));
    for (at, k, gone) in [(v1, &b"one"[..], true), (v2, &b"two"[..], false)] {
        let out = scratch.path(&format!("r{at}"));
        pitr::restore(&base, &log, &out, at, None).unwrap();
        let store = out.join("dli").join("0");
        assert_eq!(read(&store, b"k").as_deref(), Some(k));
        assert_eq!(read(&store, b"gone").is_some(), gone);
        assert_eq!(read(&store, b"f29").is_some(), at == v2);
    }
    // A version the tree does not yet hold is refused, not guessed.
    let e = pitr::ship(&inv, &base, &log, v2 + (1 << 40)).unwrap_err();
    assert!(e.contains("seal the cut first"), "{e}");
    // Integrity and no gaps: a changed piece, a removed manifest, an edited manifest.
    let parts: Vec<_> = fs::read_dir(log.join("0")).unwrap().map(|e| e.unwrap().path()).collect();
    let part = parts.iter().min().unwrap();
    let saved = fs::read(part).unwrap();
    let mut bad = saved.clone();
    bad[0] ^= 1;
    fs::write(part, &bad).unwrap();
    assert!(pitr::restore(&base, &log, &scratch.path("x1"), v2, None).unwrap_err().contains("checksum"));
    assert!(!scratch.path("x1").exists());
    fs::write(part, &saved).unwrap();
    let first = log.join("SHIP-00000001.json");
    let keep = fs::read(&first).unwrap();
    fs::remove_file(&first).unwrap();
    assert!(pitr::restore(&base, &log, &scratch.path("x2"), v2, None).unwrap_err().contains("gap in the archive"));
    let edited = String::from_utf8(keep.clone()).unwrap().replace("\"bytes\": \"", "\"bytes\": \"1");
    fs::write(&first, edited).unwrap();
    assert!(pitr::restore(&base, &log, &scratch.path("x3"), v2, None).unwrap_err().contains("hash chain"));
    fs::write(&first, keep).unwrap();
    pitr::restore(&base, &log, &scratch.path("x4"), v2, None).unwrap();
    // A retained log that is gone from the source leaves a gap: the ship says so.
    let seq = live.wal_sequence();
    live.commit(&[put(b"late", b"1")]).unwrap();
    fs::remove_file(src.join(format!("wal-{:08}.log", seq - 1))).ok();
    let missing = pitr::ship(&inv, &base, &scratch.path("fresh"), v2);
    assert!(missing.is_err(), "a fresh archive cannot be built over a missing log");
}

/// A ship that died after copying pieces and before its manifest appeared (or in the middle of
/// writing it) leaves files no manifest names; the next ship replaces them and the archive stays
/// exact. The crash is made by hand: the pieces of a ship are copied, its manifest never renamed.
#[test]
fn a_crashed_ship_leaves_nothing_the_next_ship_trusts() {
    let scratch = Scratch::new();
    let src = scratch.path("src");
    let inv = inventory(src.clone());
    let (base, log) = (scratch.path("base"), scratch.path("log"));
    open(&src, Options::default()).commit(&[put(b"k", b"base")]).unwrap();
    pitr::begin(&inv, &base).unwrap();
    let mut live = open(&src, Options::default());
    let v1 = live.commit(&[put(b"k", b"one")]).unwrap();
    pitr::ship(&inv, &base, &log, v1).unwrap();
    let v2 = live.commit(&[put(b"k", b"two")]).unwrap();
    live.sync_log().unwrap();
    // Crash residue: a stray piece with garbage and a half-written manifest.
    fs::write(log.join("0").join("wal-00000001.0000000000009999.part"), b"garbage").unwrap();
    fs::write(log.join("SHIP-00000002.json.tmp"), b"{\"format\": 1, \"num").unwrap();
    assert_eq!(pitr::ship(&inv, &base, &log, v2).unwrap().0, 2);
    let out = scratch.path("out");
    pitr::restore(&base, &log, &out, v2, None).unwrap();
    assert_eq!(read(&out.join("dli").join("0"), b"k").as_deref(), Some(&b"two"[..]));
    // A manifest that is not the next one in the chain is refused.
    fs::copy(log.join("SHIP-00000001.json"), log.join("SHIP-00000004.json")).unwrap();
    assert!(pitr::restore(&base, &log, &scratch.path("out2"), v2, None).unwrap_err().contains("gap in the archive"));
}

/// #593: a piece of the archive that was changed, cut short or removed after it was shipped is found by the
/// next ship, with the piece's path, and nothing is added to the archive; the runbook says the pieces are
/// checked on every ship. The expected refusal is the one the restore gives for the same piece.
#[test]
fn a_ship_finds_a_damaged_piece_of_the_archive() {
    let scratch = Scratch::new();
    let src = scratch.path("src");
    let inv = inventory(src.clone());
    let (base, log) = (scratch.path("base"), scratch.path("log"));
    open(&src, Options::default()).commit(&[put(b"k", b"base")]).unwrap();
    pitr::begin(&inv, &base).unwrap();
    let mut live = open(&src, Options::default());
    let v1 = live.commit(&[put(b"k", b"one")]).unwrap();
    live.sync_log().unwrap();
    pitr::ship(&inv, &base, &log, v1).unwrap();
    let v2 = live.commit(&[put(b"k", b"two")]).unwrap();
    live.sync_log().unwrap();
    let part = fs::read_dir(log.join("0")).unwrap().map(|e| e.unwrap().path()).min().unwrap();
    let saved = fs::read(&part).unwrap();
    let ships = || fs::read_dir(&log).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("SHIP-")).count();
    for damage in ["flip", "truncate", "remove"] {
        match damage {
            "flip" => {
                let mut b = saved.clone();
                let m = b.len() / 2;
                b[m] ^= 1;
                fs::write(&part, b).unwrap();
            }
            "truncate" => fs::write(&part, &saved[..saved.len() - 1]).unwrap(),
            _ => fs::remove_file(&part).unwrap(),
        }
        let e = pitr::ship(&inv, &base, &log, v2).unwrap_err();
        assert!(e.contains(part.file_name().unwrap().to_str().unwrap()), "{damage}: {e}");
        assert_eq!(ships(), 1, "{damage}: nothing was added to a damaged archive");
        // The same words as the restore's.
        let r = pitr::restore(&base, &log, &scratch.path(&format!("r-{damage}")), v1, None).unwrap_err();
        assert!(r.contains(part.file_name().unwrap().to_str().unwrap()), "{damage}: {r}");
    }
    fs::write(&part, &saved).unwrap();
    assert_eq!(pitr::ship(&inv, &base, &log, v2).unwrap().0, 2, "the repaired archive ships again");
    // A ship reads a piece only when it is new or its length or time changed since it was verified (its cost does
    // not grow with the archive); damage that keeps both is found by the full check, which ignores that record.
    let (ships, pieces, bytes) = pitr::check_archive(&base, &log).unwrap();
    assert_eq!((ships, pieces > 0, bytes > 0), (2, true, true));
    let when = fs::metadata(&part).unwrap().modified().unwrap();
    let mut b = saved.clone();
    let m = b.len() / 2;
    b[m] ^= 1;
    fs::write(&part, b).unwrap();
    fs::OpenOptions::new().write(true).open(&part).unwrap().set_modified(when).unwrap();
    let e = pitr::check_archive(&base, &log).unwrap_err();
    assert!(e.contains(part.file_name().unwrap().to_str().unwrap()), "{e}");
}

/// A baseline lists its files: one that was lost or changed since refuses the restore before
/// anything is written.
#[test]
fn a_damaged_baseline_is_not_restored() {
    let scratch = Scratch::new();
    let src = scratch.path("src");
    let inv = inventory(src.clone());
    let (base, log, dst) = (scratch.path("base"), scratch.path("log"), scratch.path("new"));
    open(&src, Options::default()).commit(&[put(b"a", b"base")]).unwrap();
    pitr::begin(&inv, &base).unwrap();
    let at = open(&src, Options::default()).commit(&[put(b"a", b"new")]).unwrap();
    pitr::archive(&inv, &base, &log).unwrap();
    let files: Vec<PathBuf> = fs::read_dir(base.join("0")).unwrap().map(|e| e.unwrap().path()).filter(|p| !p.ends_with("LOCK")).collect();
    assert!(!files.is_empty());
    for f in &files {
        let was = fs::read(f).unwrap();
        for now in [None, Some(&was[..was.len().saturating_sub(1)])] {
            match now {
                Some(b) if b != was => fs::write(f, b).unwrap(),
                _ => fs::remove_file(f).unwrap(),
            }
            let e = pitr::restore(&base, &log, &dst, at, None).unwrap_err();
            assert!(e.contains(f.file_name().unwrap().to_str().unwrap()), "{f:?}: {e}");
            assert!(!dst.exists());
            fs::write(f, &was).unwrap();
        }
    }
    pitr::restore(&base, &log, &dst, at, None).unwrap();
}

/// Every file under `p` with its bytes, links as their targets.
fn contents(p: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = vec![];
    let mut dirs = vec![p.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in fs::read_dir(&d).unwrap() {
            let e = e.unwrap().path();
            match fs::read_link(&e) {
                Ok(to) => out.push((e, to.into_os_string().into_encoded_bytes())),
                Err(_) if e.is_dir() => dirs.push(e),
                Err(_) => out.push((e.clone(), fs::read(&e).unwrap())),
            }
        }
    }
    out.sort();
    out
}

/// `pitr ship` removes what an interrupted ship left below `--out`, so it takes only an
/// archive of its own or an empty directory: every other directory stays byte for byte.
#[test]
fn ship_takes_no_directory_that_is_not_its_own_archive() {
    let scratch = Scratch::new();
    let source = scratch.path("source");
    let base = scratch.path("base");
    let inv = inventory(source.clone());
    let mut db = open(&source, Options::default());
    db.commit(&[put(b"a", b"1")]).unwrap();
    db.sync_log().unwrap();
    drop(db);
    pitr::begin(&inv, &base).unwrap();
    let mut db = open(&source, Options::default());
    let v = db.commit(&[put(b"b", b"2")]).unwrap();
    db.sync_log().unwrap();

    let dir = |n: &str, files: &[&str]| {
        let d = scratch.path(n);
        for f in files {
            let p = d.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, format!("kept {f}")).unwrap();
        }
        d
    };
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut cases = vec![
        base.clone(),
        dir("backup", &["BACKUP.json", "0/CURRENT", "0/wal-00000001.log"]),
        dir("store", &["CURRENT", "0/notes.txt"]),
        dir("texts", &["letter.txt", "0/one.txt"]),
        dir("in-a-tree", &["0/one.txt"]),
        dir("piece-and-more", &["0/wal-00000001.0000000000000000.part", "other"]),
    ];
    #[cfg(unix)]
    {
        let target = dir("target", &["one.txt", "two.txt"]);
        let linked = dir("linked", &[]);
        fs::create_dir(&linked).unwrap();
        std::os::unix::fs::symlink(&target, linked.join("0")).unwrap();
        cases.push(linked);
        cases.push(dir("linked-empty", &[]));
        fs::create_dir(cases.last().unwrap()).unwrap();
        std::os::unix::fs::symlink(dir("empty-target", &[".keep"]), cases.last().unwrap().join("0")).unwrap();
    }
    for out in &cases {
        let before = contents(out);
        let e = pitr::ship(&inv, &base, out, v).unwrap_err();
        assert!(e.contains("nothing was changed"), "{}: {e}", out.display());
        assert_eq!(contents(out), before, "{}", out.display());
    }
    // Pieces with no manifest and no lock of a ship are not taken for an interrupted one.
    let partial = dir("partial", &["0/wal-00000001.0000000000000000.part"]);
    let before = contents(&partial);
    assert!(pitr::ship(&inv, &base, &partial, v).unwrap_err().contains("nothing was changed"));
    assert_eq!(contents(&partial), before);
    // With the lock it is one, but nothing is removed while the source's log is not there.
    fs::write(partial.join(".ship.lock"), "").unwrap();
    let gone = scratch.path("gone");
    fs::rename(source.join("wal-00000001.log"), &gone).ok();
    if gone.exists() {
        assert!(pitr::ship(&inv, &base, &partial, v).unwrap_err().contains("missing"));
        assert!(partial.join("0/wal-00000001.0000000000000000.part").exists());
        fs::rename(&gone, source.join("wal-00000001.log")).unwrap();
    }
    // An empty directory is taken; what an interrupted ship left is removed and counted.
    let log = scratch.path("log");
    fs::create_dir(&log).unwrap();
    assert_eq!(pitr::ship_counting(&inv, &base, &log, v).unwrap().2, 0);
    let left = log.join("0").join("wal-00000099.0000000000000000.part");
    fs::write(&left, "left").unwrap();
    let v2 = db.commit(&[put(b"c", b"3")]).unwrap();
    db.sync_log().unwrap();
    let (n, _, removed) = pitr::ship_counting(&inv, &base, &log, v2).unwrap();
    assert_eq!((n, removed), (2, 1));
    assert!(!left.exists());
}

/// Wording and corners of `pitr ship --out` (OliviaDB/oliviadb#1115).
#[test]
fn ship_says_what_is_wrong_with_out() {
    let scratch = Scratch::new();
    let source = scratch.path("source");
    let base = scratch.path("base");
    let inv = inventory(source.clone());
    let mut db = open(&source, Options::default());
    db.commit(&[put(b"a", b"1")]).unwrap();
    db.sync_log().unwrap();
    drop(db);
    pitr::begin(&inv, &base).unwrap();
    let mut db = open(&source, Options::default());
    let v = db.commit(&[put(b"b", b"2")]).unwrap();
    db.sync_log().unwrap();

    let file = scratch.path("file");
    fs::write(&file, "x").unwrap();
    let e = pitr::ship(&inv, &base, &file, v).unwrap_err();
    assert!(e.contains("not a directory") && e.contains("nothing was changed"), "{e}");

    let within = base.join("arch");
    let e = pitr::ship(&inv, &base, &within, v).unwrap_err();
    assert!(e.contains("outside the baseline"), "{e}");
    assert!(!within.exists());

    // Two ships into a directory that is not there yet: both succeed.
    for n in 0..20 {
        let log = scratch.path(&format!("log{n}"));
        std::thread::scope(|t| {
            let both = [(); 2].map(|()| t.spawn(|| pitr::ship(&inv, &base, &log, v)));
            for one in both {
                one.join().unwrap().unwrap();
            }
        });
    }

    let log = scratch.path("log0");
    fs::write(log.join("notes.txt"), "keep").unwrap();
    let e = pitr::ship(&inv, &base, &log, v).unwrap_err();
    assert!(e.contains("move notes.txt out"), "{e}");
    assert_eq!(fs::read_to_string(log.join("notes.txt")).unwrap(), "keep");
}

/// A `begin` that did not finish left no manifest: the message says so, and no store was
/// left retaining WAL for it (#1163).
#[test]
fn an_incomplete_baseline_is_named_and_a_second_begin_says_the_next_step() {
    let scratch = Scratch::new();
    let source = scratch.path("source");
    open(&source, Options { sync: false, ..Options::default() }).commit(&[put(b"k", b"v")]).unwrap();
    let inv = inventory(source.clone());
    let base = scratch.path("base");
    pitr::begin(&inv, &base).unwrap();
    let again = pitr::begin(&inv, &scratch.path("base2")).unwrap_err();
    assert!(again.contains("already enabled") && again.contains("pitr end --backup"), "{again}");
    fs::remove_file(base.join("BASE.json")).unwrap();
    let args: Vec<String> = ["pitr", "end", "--store", source.to_str().unwrap(), "--backup", base.to_str().unwrap()].map(String::from).to_vec();
    let (mut out, mut err) = (vec![], vec![]);
    assert_eq!(oliviadb_ops::cli::run_capturing(&args, &mut out, &mut err), 3);
    let err = String::from_utf8(err).unwrap();
    assert!(err.contains("incomplete point-in-time baseline") && err.contains("did not finish"), "{err}");
}

/// The mark in `memory/FORMAT` of a newer version is heeded by the offline `pitr` commands as
/// by the server's start: nothing of the directory is written.
#[test]
fn pitr_writes_nothing_into_a_directory_of_a_newer_version() {
    let scratch = Scratch::new();
    let server = scratch.path("server");
    for tree in ["durable", "session", "state"] {
        let p = server.join("memory").join(tree);
        fs::create_dir_all(&p).unwrap();
        let mut db = open(&p, Options::default());
        db.commit(&[put(b"a", b"1")]).unwrap();
        db.sync_log().unwrap();
    }
    let inv = Inventory { server: Some(server.clone()), ..Inventory::default() };
    let mark = server.join("memory").join("FORMAT");
    let newer = r#"{"oliviadb_format": 2, "written_by": "9.0.0", "features": ["a later feature"]}"#;
    let own = r#"{"oliviadb_format": 2, "written_by": "0.7.0", "features": []}"#;
    let refused = |r: Result<(), String>| {
        let e = r.unwrap_err();
        assert!(e.contains("a later feature") && e.contains("9.0.0"), "{e}");
    };

    fs::write(&mark, newer).unwrap();
    let before = contents(&server);
    let base = scratch.path("base");
    refused(pitr::begin(&inv, &base).map(drop));
    assert_eq!(contents(&server), before);
    assert!(!base.exists());

    fs::write(&mark, own).unwrap();
    pitr::begin(&inv, &base).unwrap();
    fs::write(&mark, newer).unwrap();
    let before = contents(&server);
    let log = scratch.path("log");
    refused(pitr::archive(&inv, &base, &log).map(drop));
    refused(pitr::end(&inv, &base));
    assert_eq!(contents(&server), before);
    assert!(!log.exists());
}
