// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! OliviaDB's operations utilities (docs/operations.md): the `oliviadb` command.
//!
//! * [`backup`]: online backup and restore of stores, consistent at a version.
//! * [`cli`]: `oliviadb check`, `oliviadb backup`, `oliviadb restore`, `oliviadb extract`, `oliviadb load`, and the
//!   DL/I server commands (`oliviadb serve`, `oliviadb stats`, `oliviadb status`, `oliviadb unfreeze`).
//! * [`demo`]: the synthetic demo bank (`oliviadb demo`).
//! * [`schema_cmd`]: `oliviadb schema` and `oliviadb profile` (schemas, plans, profile checks).
//! * [`server`] and [`client`]: the DL/I server process and its client, with what a
//!   client gets when the server dies.

pub mod backup;
pub mod cli;
pub mod client;
pub mod demo;
mod layouts_cmd;
mod local;
pub use oliviadb_dli_serve::rmlib;
pub mod schema_cmd;
pub mod server;
pub mod wire;
