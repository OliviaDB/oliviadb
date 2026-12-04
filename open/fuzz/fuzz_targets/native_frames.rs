// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! cargo-fuzz target: see oliviadb_fuzzing::native_frames.
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    oliviadb_fuzzing::native_frames(data);
});
