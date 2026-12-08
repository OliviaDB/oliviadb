// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The call slot: two mappings of one file exchange requests and responses; lengths that
//! do not fit are refused before anything is decoded; malformed messages are refused.

#[cfg(unix)]
use oliviadb_shm::{CLIENT_LEFT, Response, SERVER_LEFT};
use oliviadb_shm::{Request, Slot, decode_request, decode_response, encode_call, encode_control, encode_reply};
#[cfg(unix)]
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "oliviadb-shm-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d.join("slot")
}

// This exercises Unix-only shared mappings, not the portable message codec.
#[cfg(unix)]
#[test]
fn two_mappings_exchange_calls() {
    let p = tmp("pingpong");
    let server = Slot::create(&p, 4096, 77).unwrap();
    let client = Slot::open(&p).unwrap();
    assert_eq!((client.capacity(), client.epoch()), (4096, 77));
    let t = std::thread::spawn(move || {
        let mut served = 0;
        let mut buf = vec![];
        let mut out = vec![];
        while served < 1000 {
            let Some(seq) = server.pending(served) else {
                std::hint::spin_loop();
                continue;
            };
            server.take_request(&mut buf).unwrap();
            let Request::Call { func, pcb, io, ssas } = decode_request(&buf).unwrap() else { panic!() };
            assert_eq!((&func, pcb, ssas.len()), (b"GU  ", 1, 2));
            let mut back = io.to_vec();
            back.reverse();
            encode_reply(&mut out, *b"GE", false, &back, ssas[1], None, Some("why"));
            server.put_response(seq, &out).unwrap();
            served = seq;
        }
        server.leave(SERVER_LEFT);
    });
    let mut req = vec![];
    let mut resp = vec![];
    for i in 0..1000u32 {
        let io = i.to_be_bytes();
        encode_call(&mut req, b"GU  ", 1, &io, &[b"ROOT     ", &i.to_le_bytes()]).unwrap();
        let seq = client.put_request(&req).unwrap();
        while !client.response_ready(seq) {
            std::hint::spin_loop();
        }
        client.take_response(&mut resp).unwrap();
        let r = decode_response(&resp).unwrap();
        let mut want = io;
        want.reverse();
        assert_eq!(r, Response::Call { status: *b"GE", frozen: false, io: &want, mask: &i.to_le_bytes(), error: None, observed: Some("why") });
    }
    t.join().unwrap();
    assert_eq!(client.left(), SERVER_LEFT);
    client.leave(CLIENT_LEFT);
    assert_eq!(client.left(), SERVER_LEFT | CLIENT_LEFT);
}

// This exercises Unix-only shared mappings, not the portable message codec.
#[cfg(unix)]
#[test]
fn a_length_beyond_the_area_is_refused_before_decoding() {
    let p = tmp("length");
    let s = Slot::create(&p, 128, 1).unwrap();
    assert!(s.put_request(&[0u8; 129]).is_err(), "a request larger than the area");
    // A program that writes a length larger than the area into the shared memory.
    let mut f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
    f.seek(SeekFrom::Start(256)).unwrap();
    f.write_all(&1_000_000u32.to_le_bytes()).unwrap();
    f.flush().unwrap();
    let mut buf = vec![];
    let e = s.take_request(&mut buf).unwrap_err();
    assert!(e.contains("1000000"), "{e}");
    assert!(buf.is_empty());
}

#[test]
fn malformed_messages_are_refused() {
    let mut b = vec![];
    encode_call(&mut b, b"GN  ", 1, b"io", &[b"A", b"BB"]).unwrap();
    assert!(decode_request(&b).is_ok());
    assert!(decode_request(&b[..b.len() - 1]).is_err(), "shorter than its lengths");
    let mut longer = b.clone();
    longer.push(0);
    assert!(decode_request(&longer).is_err(), "longer than its lengths");
    let mut many = b.clone();
    many[7] = 16;
    assert!(decode_request(&many).is_err(), "more SSAs than levels");
    assert!(encode_call(&mut b, b"GN  ", 1, b"", &[b"A".as_slice(); 16]).is_err());
    assert!(decode_request(&[9]).is_err() && decode_request(&[]).is_err());
    encode_control(&mut b, br#"{"op":"status"}"#);
    assert_eq!(decode_request(&b).unwrap(), Request::Control(br#"{"op":"status"}"#));
    encode_reply(&mut b, *b"  ", true, b"x", b"m", Some("e"), None);
    b.truncate(b.len() - 1);
    assert!(decode_response(&b).is_err());
}

// This exercises Unix-only shared mappings, not the portable message codec.
#[cfg(unix)]
#[test]
fn only_slot_files_open() {
    let p = tmp("magic");
    std::fs::write(&p, vec![0u8; 4096]).unwrap();
    assert!(Slot::open(&p).is_err());
    std::fs::write(&p, b"short").unwrap();
    assert!(Slot::open(&p).is_err());
    let q = p.with_file_name("ok");
    let s = Slot::create(&q, 100, 5).unwrap();
    assert!(Slot::create(&q, 100, 5).is_err(), "an existing file is not overwritten");
    drop(s);
    let f = std::fs::OpenOptions::new().write(true).open(&q).unwrap();
    f.set_len(8192).unwrap();
    assert!(Slot::open(&q).is_err(), "size does not match the capacity");
}

#[cfg(windows)]
#[test]
fn the_shared_memory_slot_is_explicitly_unsupported() {
    let path = tmp("unsupported");
    for err in [Slot::open(&path).err().unwrap(), Slot::create(&path, 128, 1).err().unwrap()] {
        assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
        assert!(err.to_string().contains("shared-memory call slot"), "{err}");
    }
    assert!(!path.exists());
    std::fs::remove_dir(path.parent().unwrap()).unwrap();
}
