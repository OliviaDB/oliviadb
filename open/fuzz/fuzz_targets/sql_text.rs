// SPDX-License-Identifier: Apache-2.0
//! cargo-fuzz target: see oliviadb_fuzzing::sql_text.
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    oliviadb_fuzzing::sql_text(data);
});
