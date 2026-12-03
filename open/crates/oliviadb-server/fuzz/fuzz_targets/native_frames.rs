// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The native protocol's frames and handshake (spec/native-protocol.md section 10).
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    oliviadb_server::wire::fuzz_one(data);
});
