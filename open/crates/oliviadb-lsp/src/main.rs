// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! `oliviadb-lsp`: the language server of `.olv` schemas on stdin/stdout (`--stdio`, the
//! default; editors pass it).

use oliviadb_lsp::{Next, Server, read_message, write_message};

fn main() {
    if std::env::args().any(|a| a == "--version") {
        println!("oliviadb-lsp {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let stdin = std::io::stdin();
    let mut r = stdin.lock();
    let stdout = std::io::stdout();
    let mut w = stdout.lock();
    let mut srv = Server::new();
    loop {
        let msg = match read_message(&mut r) {
            Ok(Some(m)) => m,
            Ok(None) => std::process::exit(1),
            Err(e) => {
                eprintln!("oliviadb-lsp: {e}");
                std::process::exit(1)
            }
        };
        let (out, next) = srv.handle(&msg);
        for m in out {
            if write_message(&mut w, &m).is_err() {
                std::process::exit(1);
            }
        }
        if let Next::Exit(code) = next {
            std::process::exit(code);
        }
    }
}
