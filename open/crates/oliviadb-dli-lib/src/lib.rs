// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! `liboliviadb_dli`: the C ABI of `oliviadb-dli-ffi` (header
//! `oliviadb-dli-ffi/include/oliviadb_dli.h`) as a shared and a static library. The Rust
//! crate of the engine is also called `oliviadb_dli`; this package only links the C
//! library under that file name and has no Rust API of its own.

pub use oliviadb_dli_ffi::*;
