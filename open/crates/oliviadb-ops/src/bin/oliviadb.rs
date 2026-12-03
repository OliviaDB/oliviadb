// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! `oliviadb`: OliviaDB's operations command (docs/operations.md).

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = oliviadb_ops::cli::run(&args, &mut std::io::stdout());
    std::process::exit(code);
}
