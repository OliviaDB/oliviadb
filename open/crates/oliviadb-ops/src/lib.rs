// SPDX-License-Identifier: Apache-2.0
//! Internal crate of OliviaDB; no stability guarantee. Use `oliviadb-embedded` (Rust) or a client library.
//!
//! OliviaDB's operations utilities (docs/operations.md): the `oliviadb` command.
//!
//! * [`backup`]: online backup and restore of stores, consistent at a version.
//! * [`cli`]: `oliviadb check`, `oliviadb backup`, `oliviadb restore`, `oliviadb extract`, `oliviadb load`, and the
//!   DL/I server commands (`oliviadb serve`, `oliviadb stats`, `oliviadb status`, `oliviadb unfreeze`).
//! * [`demo`]: the synthetic demo bank (`oliviadb demo`).
//! * [`schema_cmd`]: `oliviadb schema` and `oliviadb profile` (schemas, plans, profile checks).
//! * [`server`] and [`client`]: the DL/I server process and its client, with what a
//!   client gets when the server dies.

#[cfg(unix)]
mod admin;
pub mod backup;
#[cfg(unix)]
mod bulk_cmd;
pub mod bulk_format;
pub mod cli;
pub mod client;
pub mod codegen_dli;
pub mod demo;
pub mod dev;
mod generated;
mod layouts_cmd;
#[cfg(unix)]
mod local;
pub mod migrate_cmd;
pub mod ndjson_cmd;
pub mod pitr;
pub mod s3;
#[cfg(unix)]
mod stats_cmd;
pub mod unique;
pub mod upgrade;
/// Without Unix sockets and shared mappings there is no local call path: a configuration
/// that asks for one is refused when the server starts.
#[cfg(not(unix))]
mod local {
    pub(crate) struct Access {
        pub allow: Vec<u32>,
        pub group: Option<u32>,
    }
    pub(crate) fn start(_: std::sync::Arc<crate::server::Shared>, path: &std::path::Path, a: Access) -> Result<(), String> {
        let _ = (a.allow, a.group);
        Err(format!("{}: the local call path (`local`) needs Unix sockets and shared memory; this platform has neither, use the TCP listener", path.display()))
    }
}
pub use oliviadb_dli_serve::rmlib;
pub mod schema_cmd;
pub mod server;
pub mod wire;
