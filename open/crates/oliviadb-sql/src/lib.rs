// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The SQL projection: the replica's hierarchical databases as read-only SQL tables over
//! the PostgreSQL wire protocol (`docs/sql.md`).
//!
//! * [`model`]: tables, views of REDEFINES variants, columns and keys, under the
//!   session's agent PSB (SENSEG, SENFLD, ROWS, MASK, PDATA).
//! * [`scan`]: rows of a segment type at a version, by key or by scan.
//! * [`sql`], [`exec`]: the SQL subset and its execution (EXPLAIN, AS OF, limits).
//! * [`pgcat`]: the catalogs clients read (`information_schema`, `pg_catalog`).
//! * [`wire`], [`server`]: the protocol, authentication and the listener.

pub mod exec;
pub mod model;
pub mod pgcat;
pub mod regex;
pub mod scan;
pub mod server;
pub mod sql;
pub mod value;
pub mod wire;
