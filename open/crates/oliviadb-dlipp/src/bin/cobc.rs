// SPDX-License-Identifier: Apache-2.0
//! `oliviadb-cobc [--dbd DIR]... [cobc options] SOURCE.cbl...`: GnuCOBOL's `cobc` with the EXEC DLI
//! translation built in. Each source file that holds EXEC DLI commands is translated into a
//! temporary file (the library of `oliviadb-dlipp`) and that file is compiled; the other files
//! and all other arguments go to `cobc` as they are, so `oliviadb-cobc -m -I cpy PROG.cbl` builds
//! `PROG.so` like `cobc -m -I cpy PROG.cbl` would for a program without EXEC DLI. The temporary
//! file has the name of the original, so the module is named as the original is, and the
//! directory of the original is added as a copybook directory. The positions in the compiler's
//! messages (`file:LINE:`) are those of the original file: lines the translation generated
//! point at the command or section they belong to.
//!
//! The DBDs the translator reads for KEYS and field lengths come from `--dbd DIR` (repeatable)
//! and from the colon-separated `OLIVIADB_DBD`. The compiler is `cobc` or `$OLIVIADB_COBC`.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

/// `cobc` options whose value is the next argument.
const WITH_VALUE: &[&str] = &["-o", "-I", "-L", "-l", "-A", "-B", "-D", "-T", "-t", "-e", "-j"];

fn is_source(a: &str) -> bool {
    let ext = Path::new(a).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "cbl" | "cob" | "cobol") && Path::new(a).is_file()
}

/// Replace `TMP:N:` at the start of a message line by the original name and line.
fn remap(line: &str, tmp: &str, orig: &str, map: &[usize]) -> String {
    let Some(rest) = line.strip_prefix(tmp).and_then(|r| r.strip_prefix(':')) else { return line.to_string() };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let Ok(n) = digits.parse::<usize>() else { return line.to_string() };
    let src = if n >= 1 { map.get(n - 1).copied().unwrap_or(n) } else { n };
    format!("{orig}:{src}{}", &rest[digits.len()..])
}

fn main() -> ExitCode {
    let mut dbd: Vec<PathBuf> = std::env::var("OLIVIADB_DBD").map(|v| v.split(':').filter(|s| !s.is_empty()).map(PathBuf::from).collect()).unwrap_or_default();
    let mut args: Vec<String> = vec![];
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        if a == "--dbd" {
            match it.next() {
                Some(d) => dbd.push(d.into()),
                None => return usage(),
            }
        } else {
            args.push(a.clone());
            if WITH_VALUE.contains(&a.as_str())
                && let Some(v) = it.next()
            {
                args.push(v);
            }
        }
    }
    if args.iter().any(|a| a == "-h" || a == "--help") && !args.iter().any(|a| is_source(a)) {
        return usage();
    }
    let opts = match oliviadb_dlipp::Options::from_dirs(&dbd) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("oliviadb-cobc: {e}");
            return ExitCode::from(2);
        }
    };
    let tmp = match std::env::temp_dir().canonicalize() {
        Ok(t) => t.join(format!("oliviadb-cobc-{}", std::process::id())),
        Err(e) => {
            eprintln!("oliviadb-cobc: temporary directory: {e}");
            return ExitCode::from(2);
        }
    };
    let code = build(&args, &opts, &tmp);
    let _ = std::fs::remove_dir_all(&tmp);
    code
}

fn build(args: &[String], opts: &oliviadb_dlipp::Options, tmp: &Path) -> ExitCode {
    let mut out_args: Vec<String> = vec![];
    // (translated path, original name, line map) per translated source.
    let mut maps: Vec<(String, String, Vec<usize>)> = vec![];
    let mut extra_inc: Vec<String> = vec![];
    let mut skip = false;
    for (n, a) in args.iter().enumerate() {
        if skip {
            skip = false;
            out_args.push(a.clone());
            continue;
        }
        if WITH_VALUE.contains(&a.as_str()) {
            skip = true;
            out_args.push(a.clone());
            continue;
        }
        if !is_source(a) {
            out_args.push(a.clone());
            continue;
        }
        let text = match std::fs::read(a) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) => {
                eprintln!("oliviadb-cobc: {a}: {e}");
                return ExitCode::from(2);
            }
        };
        match oliviadb_dlipp::translate_mapped(&text, opts) {
            Err(e) => {
                eprintln!("{a}:{}: error: {}", e.line, e.message);
                return ExitCode::from(1);
            }
            Ok((t, map)) => {
                if map.iter().enumerate().all(|(i, &l)| l == i + 1) {
                    out_args.push(a.clone());
                    continue;
                }
                let dir = tmp.join(n.to_string());
                let path = dir.join(Path::new(a).file_name().unwrap());
                if let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, t)) {
                    eprintln!("oliviadb-cobc: {}: {e}", path.display());
                    return ExitCode::from(2);
                }
                let od = Path::new(a).parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
                extra_inc.push(od.display().to_string());
                maps.push((path.display().to_string(), a.clone(), map));
                out_args.push(path.display().to_string());
            }
        }
    }
    for d in extra_inc {
        out_args.push("-I".into());
        out_args.push(d);
    }
    let cobc = std::env::var("OLIVIADB_COBC").unwrap_or_else(|_| "cobc".into());
    let out = match Command::new(&cobc).args(&out_args).stdin(Stdio::inherit()).stdout(Stdio::inherit()).stderr(Stdio::piped()).output() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("oliviadb-cobc: cannot run {cobc}: {e}");
            return ExitCode::from(2);
        }
    };
    let err = String::from_utf8_lossy(&out.stderr);
    for l in err.lines() {
        let mut s = l.to_string();
        for (t, o, m) in &maps {
            s = remap(&s, t, o, m).replace(t.as_str(), o);
        }
        eprintln!("{s}");
    }
    match out.status.code() {
        Some(0) => ExitCode::SUCCESS,
        Some(c) => ExitCode::from(c.clamp(1, 255) as u8),
        None => ExitCode::from(1),
    }
}

fn usage() -> ExitCode {
    eprintln!("usage: oliviadb-cobc [--dbd DIR]... [cobc options] SOURCE.cbl...   (cobc with EXEC DLI translated)");
    ExitCode::from(2)
}
