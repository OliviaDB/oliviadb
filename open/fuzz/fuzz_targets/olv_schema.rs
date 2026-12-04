// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! cargo-fuzz target: see oliviadb_fuzzing::olv_schema.
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    oliviadb_fuzzing::olv_schema(data);
});
