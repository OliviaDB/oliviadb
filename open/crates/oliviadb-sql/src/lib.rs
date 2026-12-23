// SPDX-License-Identifier: Apache-2.0
//! Internal crate of OliviaDB; no stability guarantee. Use `oliviadb-embedded` (Rust) or a client library.
//!
//! The SQL projection: the replica's hierarchical databases as read-only SQL tables over
//! the PostgreSQL wire protocol (`docs/sql.md`).
//!
//! * [`model`]: tables, views of REDEFINES variants, columns and keys, under the
//!   session's agent PSB (SENSEG, SENFLD, ROWS, MASK, PDATA).
//! * [`scan`]: rows of a segment type at a version, by key or by scan.
//! * [`sql`], [`exec`]: the SQL subset and its execution (EXPLAIN, AS OF, limits).
//! * [`pgcat`]: the catalogs clients read (`information_schema`, `pg_catalog`).
//! * [`wire`], [`server`]: the protocol, authentication and the listener.
//! * [`data`]: what sessions read, the DL/I replica or another source (the network
//!   server's native aggregates), behind one engine.

pub mod data;
pub mod datetime;
pub mod encodings;
pub mod exec;
pub mod interval;
pub mod keywords;
pub mod memsql;
pub mod meter;
pub mod model;
pub mod pgcat;
pub mod regex;
pub mod scan;
pub mod server;
mod settings;
pub mod sql;
pub mod value;
pub mod wire;
pub mod write;
