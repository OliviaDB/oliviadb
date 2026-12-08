// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
use oliviadb_core::vfs::{OsVfs, Vfs, join};

#[test]
fn append_after_read_through_an_os_path() {
    let dir = std::env::temp_dir().join(format!("oliviadb-os-vfs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Windows canonicalize returns a verbatim path; internal VFS names still use '/'.
    let path = join(dir.canonicalize().unwrap().to_str().unwrap(), "data");
    let mut file = OsVfs.create(&path).unwrap();
    file.append(b"abcd").unwrap();
    let mut first = [0; 1];
    file.read_at(0, &mut first).unwrap();
    assert_eq!(&first, b"a");
    file.append(b"ef").unwrap();
    drop(file);
    assert_eq!(std::fs::read(dir.join("data")).unwrap(), b"abcdef");
    std::fs::remove_dir_all(dir).unwrap();
}
