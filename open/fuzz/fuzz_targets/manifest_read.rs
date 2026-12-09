// SPDX-License-Identifier: Apache-2.0
//! cargo-fuzz target: see oliviadb_fuzzing::manifest_read.
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    oliviadb_fuzzing::manifest_read(data);
});
