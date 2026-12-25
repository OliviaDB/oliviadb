// SPDX-License-Identifier: Apache-2.0
//! `oliviadb-dlipp [--dbd DIR]... [--pcb-from-library [--not-pcb PREFIX]...] [-o OUT] SOURCE.cbl`: translate the EXEC DLI commands of a
//! fixed-format COBOL program into DL/I calls (see the library's documentation).

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut dbd_dirs: Vec<PathBuf> = vec![];
    let mut out: Option<PathBuf> = None;
    let mut input: Option<PathBuf> = None;
    let (mut pcb_from_library, mut not_pcb) = (false, vec![]);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--pcb-from-library" => pcb_from_library = true,
            "--not-pcb" => match args.next() {
                Some(p) => not_pcb.push(p),
                None => return no_value("--not-pcb"),
            },
            "--dbd" => match args.next() {
                Some(d) => dbd_dirs.push(d.into()),
                None => return no_value("--dbd"),
            },
            "-o" if out.is_some() => {
                eprintln!("oliviadb-dlipp: -o was given twice");
                return usage();
            }
            "-o" => match args.next() {
                Some(d) => out = Some(d.into()),
                None => return no_value("-o"),
            },
            "-h" | "--help" => return usage(),
            "--version" | "-V" => {
                println!("oliviadb-dlipp {}", oliviadb_core::build_info::LINE);
                return ExitCode::SUCCESS;
            }
            s if s.starts_with('-') => {
                eprintln!("oliviadb-dlipp: unknown option {s}");
                return usage();
            }
            _ if input.is_none() => input = Some(a.into()),
            _ => return usage(),
        }
    }
    let Some(input) = input else { return usage() };
    let source = match std::fs::read(&input) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) => {
            eprintln!("oliviadb-dlipp: {}: {e}", input.display());
            return ExitCode::from(2);
        }
    };
    let opts = match oliviadb_dlipp::Options::from_dirs(&dbd_dirs) {
        Ok(o) => oliviadb_dlipp::Options { pcb_from_library, not_pcb, ..o },
        Err(e) => {
            eprintln!("oliviadb-dlipp: {e}");
            return ExitCode::from(2);
        }
    };
    match oliviadb_dlipp::translate(&source, &opts) {
        Ok(text) => {
            let r = match out {
                Some(p) => std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display())),
                None => {
                    print!("{text}");
                    Ok(())
                }
            };
            if let Err(e) = r {
                eprintln!("oliviadb-dlipp: {e}");
                return ExitCode::from(2);
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{}:{}: error: {}", input.display(), e.line, e.message);
            ExitCode::from(1)
        }
    }
}

fn no_value(option: &str) -> ExitCode {
    eprintln!("oliviadb-dlipp: {option} needs a value");
    usage()
}

fn usage() -> ExitCode {
    eprintln!("usage: oliviadb-dlipp [--dbd DIR]... [--pcb-from-library [--not-pcb PREFIX]...] [-o OUT] SOURCE.cbl");
    ExitCode::from(2)
}
