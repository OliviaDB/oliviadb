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
//! and from the colon-separated `OLIVIADB_DBD`. `--pcb-from-library` and `--not-pcb PREFIX` are
//! the translator's options for programs without a PCB list. The compiler is `cobc` or `$OLIVIADB_COBC`.
//!
//! `-x --psb PSB` builds an executable that is the region controller and the program in one:
//! the program is compiled to an object and linked with a C `main`, with
//! `liboliviadb_dli_region.a` (the run of `oliviadb-dlirun`) and with `liboliviadb_dli`.
//! `--bmp`, `--store` and `--lib` set what it uses when the environment says nothing;
//! `--library` names the library to link. Without `--psb`, `-x` is cobc's own.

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
    let (mut pcb_from_library, mut not_pcb) = (false, vec![]);
    let mut exe = Exe::default();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        if matches!(a.as_str(), "--psb" | "--store" | "--lib" | "--library") {
            let Some(v) = it.next() else { return usage() };
            match a.as_str() {
                "--psb" => exe.psb = Some(v),
                "--store" => exe.store = Some(v),
                "--lib" => exe.libs.push(v),
                _ => exe.library = Some(v.into()),
            }
        } else if a == "--bmp" {
            exe.bmp = true;
        } else if a == "--dbd" {
            match it.next() {
                Some(d) => dbd.push(d.into()),
                None => return usage(),
            }
        } else if a == "--pcb-from-library" {
            pcb_from_library = true;
        } else if a == "--not-pcb" {
            match it.next() {
                Some(p) => not_pcb.push(p),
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
    if args.is_empty() && exe.psb.is_none() || args.iter().any(|a| a == "-h" || a == "--help") && !args.iter().any(|a| is_source(a)) {
        return usage();
    }
    // The release, then GnuCOBOL's own answer from the `cobc` the arguments go to
    // (OliviaDB/oliviadb#1124).
    if args.iter().any(|a| a == "--version" || a == "-V") && !args.iter().any(|a| is_source(a)) {
        println!("oliviadb-cobc {}", oliviadb_core::build_info::LINE);
    }
    let opts = match oliviadb_dlipp::Options::from_dirs(&dbd) {
        Ok(o) => oliviadb_dlipp::Options { pcb_from_library, not_pcb, ..o },
        Err(e) => {
            eprintln!("oliviadb-cobc: {e}");
            return ExitCode::from(2);
        }
    };
    let tmp = match std::env::temp_dir().canonicalize().and_then(|t| private_temp(&t)) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("oliviadb-cobc: temporary directory: {e}");
            return ExitCode::from(2);
        }
    };
    let executable = exe.psb.is_some();
    if executable && !args.iter().any(|a| a == "-x") || !executable && (exe.bmp || exe.store.is_some() || !exe.libs.is_empty() || exe.library.is_some()) {
        eprintln!("oliviadb-cobc: a DL/I executable is -x --psb PSB; --bmp, --store, --lib and --library go with these two");
        return ExitCode::from(2);
    }
    let code = build(&args, &opts, &tmp, executable.then_some(&exe));
    let _ = std::fs::remove_dir_all(&tmp);
    code
}

/// A directory of this run's own in `parent`: made now, the caller's alone (0700). One that is
/// there already is never used: another account may have made it, or a link in its place.
fn private_temp(parent: &Path) -> std::io::Result<PathBuf> {
    use std::hash::{BuildHasher, Hasher};
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    let mut last = None;
    for _ in 0..16 {
        // The standard library's per-process random state: a name nobody can take beforehand.
        let r = std::collections::hash_map::RandomState::new().build_hasher().finish();
        let dir = parent.join(format!("oliviadb-cobc-{}-{r:016x}", std::process::id()));
        match b.create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::ErrorKind::AlreadyExists.into()))
}

fn build(args: &[String], opts: &oliviadb_dlipp::Options, tmp: &Path, exe: Option<&Exe>) -> ExitCode {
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
    match exe {
        Some(exe) => executable(exe, &out_args, &maps, tmp),
        None => {
            let code = cobc(&out_args, &maps);
            if code != ExitCode::SUCCESS && out_args.iter().any(|a| a == "-x") {
                hint(&out_args);
            }
            code
        }
    }
}

/// Runs the compiler; its messages name the original files and lines.
fn cobc(out_args: &[String], maps: &[(String, String, Vec<usize>)]) -> ExitCode {
    let cobc = std::env::var("OLIVIADB_COBC").unwrap_or_else(|_| "cobc".into());
    let out = match Command::new(&cobc).args(out_args).stdin(Stdio::inherit()).stdout(Stdio::inherit()).stderr(Stdio::piped()).output() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("oliviadb-cobc: cannot run {cobc}: {e}");
            return ExitCode::from(2);
        }
    };
    let err = String::from_utf8_lossy(&out.stderr);
    for l in err.lines() {
        let mut s = l.to_string();
        for (t, o, m) in maps {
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

/// Whether the compiler says it is older than GnuCOBOL 3.2, the first with
/// `cob_last_runtime_error`. An answer with no version in it is not taken as old: the compiler
/// then speaks for itself.
fn older_than_3_2() -> bool {
    let cobc = std::env::var("OLIVIADB_COBC").unwrap_or_else(|_| "cobc".into());
    let Ok(out) = Command::new(cobc).arg("--version").stdin(Stdio::null()).output() else { return false };
    String::from_utf8_lossy(&out.stdout).lines().next().and_then(gnucobol_version).is_some_and(|v| v < (3, 2))
}

/// Major and minor of the first line of `cobc --version`: `cobc (GnuCOBOL) 3.1.2.0`.
fn gnucobol_version(line: &str) -> Option<(u32, u32)> {
    let mut parts = line.split_once("(GnuCOBOL)")?.1.trim().split(['.', '-']);
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// The words of a source on one line, as written, without comment lines and sequence numbers.
fn words(source: &str) -> String {
    source
        .lines()
        // Not a comment line: `*` or `/` in column 7, or `*>` first.
        .filter(|l| !matches!(l.as_bytes().get(6), Some(b'*' | b'/')) && !l.trim_start().starts_with("*>"))
        .flat_map(str::split_whitespace)
        // Sequence numbers of columns 1-6 and 73-80 are not part of a statement.
        .filter(|w| w.len() < 6 || !w.bytes().all(|b| b.is_ascii_digit()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// [`words`] in upper case.
fn statements(source: &str) -> String {
    words(source).to_ascii_uppercase()
}

fn has_entry_dlitcbl(statements: &str) -> bool {
    statements.contains("ENTRY 'DLITCBL'") || statements.contains("ENTRY \"DLITCBL\"")
}

/// After cobc refused `-x`: a program that expects PCBs cannot be started by itself as it is.
fn hint(args: &[String]) {
    let expects = |f: &String| {
        is_source(f)
            && std::fs::read(f).is_ok_and(|b| {
                let s = statements(&String::from_utf8_lossy(&b));
                s.contains("PROCEDURE DIVISION USING") || has_entry_dlitcbl(&s)
            })
    };
    if args.iter().any(expects) {
        eprintln!("oliviadb-cobc: a DL/I program expects its PCBs: build it with -x --psb PSB, or with -m and run it by oliviadb-dlirun");
    }
}

/// What `-x --psb` puts into the executable.
#[derive(Default)]
struct Exe {
    psb: Option<String>,
    store: Option<String>,
    libs: Vec<String>,
    library: Option<PathBuf>,
    bmp: bool,
}

/// The entry `cobc` gives a program: a hyphen of the PROGRAM-ID is two underscores, and a name
/// that begins with a digit gets one in front (GnuCOBOL 3.2, cobc/tree.c, cb_encode_program_id).
fn entry_name(source: &str) -> Option<String> {
    // The name as it is written: cobc keeps its case.
    let written = words(source);
    let at = written.to_ascii_uppercase().find("PROGRAM-ID")?;
    let rest = written[at + "PROGRAM-ID".len()..].trim_start_matches(['.', ' ']);
    let name: String = rest.trim_start_matches(['"', '\'']).chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    if name.is_empty() {
        return None;
    }
    let lead = if name.starts_with(|c: char| c.is_ascii_digit()) { "_" } else { "" };
    Some(format!("{lead}{}", name.replace('-', "__")))
}

/// A C string literal (bytes outside printable ASCII in octal).
fn c_string(s: &str) -> String {
    let body: String = s
        .bytes()
        .map(|b| match b {
            b'"' | b'\\' | b'?' => format!("\\{}", b as char),
            0x20..=0x7E => (b as char).to_string(),
            _ => format!("\\{b:03o}"),
        })
        .collect();
    format!("\"{body}\"")
}

/// The C `main` of an executable. `oliviadb_region_defaults` is `Defaults` of
/// `oliviadb-dli-region`.
fn stub(exe: &Exe, program: &str, entry: &str) -> String {
    let opt = |v: &Option<String>| v.as_deref().map_or("0".into(), c_string);
    let dbdlib = (!exe.libs.is_empty()).then(|| exe.libs.join(":"));
    format!(
        "#include <libcob.h>\n\
         typedef struct {{ const char *program, *psb, *store, *dbdlib; int bmp; const char *(*last_runtime_error)(void); }} oliviadb_region_defaults;\n\
         extern int oliviadb_region_main(const oliviadb_region_defaults *, void *);\n\
         extern int {entry}();\n\
         int main(int argc, char **argv) {{\n\
         \x20 static const oliviadb_region_defaults d = {{ {}, {}, {}, {}, {}, cob_last_runtime_error }};\n\
         \x20 cob_init(argc, argv);\n\
         \x20 cob_stop_run(oliviadb_region_main(&d, (void *){entry}));\n\
         }}\n",
        c_string(program),
        opt(&exe.psb),
        opt(&exe.store),
        opt(&dbdlib),
        i32::from(exe.bmp),
    )
}

/// Why the libraries were not found. A musl build's archive holds programs only
/// (OliviaDB/oliviadb#1018), so pointing at the usual places would not help.
fn no_library(musl: bool) -> String {
    if musl {
        "cannot find liboliviadb_dli: this is the musl build of oliviadb-cobc, and the musl release archives carry no libraries (liboliviadb_dli, \
         liboliviadb_dli_region.a), so -x --psb needs the Linux glibc or the macOS archive; -m and plain -x work here"
            .into()
    } else {
        "cannot find liboliviadb_dli: use --library, OLIVIADB_DLI_LIB or OLIVIADB_HOME".into()
    }
}

/// Whether a library is one a musl program cannot be linked with: built for glibc (it asks for
/// `libc.so.6`), or for macOS (a 64-bit Mach-O file).
fn foreign_to_musl(library: &[u8]) -> bool {
    library.starts_with(&[0xcf, 0xfa, 0xed, 0xfe]) || library.windows(9).any(|w| w == b"libc.so.6")
}

/// `liboliviadb_dli` and `liboliviadb_dli_region.a`, from the directory of the named library
/// (`--library`, `OLIVIADB_DLI_LIB`; either may name the directory itself), else of `OLIVIADB_HOME`, of `oliviadb-cobc`, or the
/// `lib` beside its directory (an installation with `bin` and `lib`).
fn libraries(explicit: Option<&Path>) -> Result<(PathBuf, PathBuf), String> {
    let has_dli = |d: &PathBuf| ["liboliviadb_dli.so", "liboliviadb_dli.dylib"].iter().any(|n| d.join(n).exists());
    let named = explicit.map(Path::to_path_buf).or_else(|| std::env::var_os("OLIVIADB_DLI_LIB").map(PathBuf::from));
    let dir = match named {
        Some(d) if d.is_dir() => Some(d),
        Some(f) => f.parent().map(|p| if p.as_os_str().is_empty() { PathBuf::from(".") } else { p.to_path_buf() }),
        None => {
            let beside = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
            std::env::var_os("OLIVIADB_HOME")
                .map(PathBuf::from)
                .into_iter()
                .chain(beside.clone())
                .chain(beside.and_then(|d| d.parent().map(|p| p.join("lib"))))
                .find(has_dli)
        }
    };
    let dir = dir.ok_or_else(|| no_library(cfg!(target_env = "musl")))?;
    let dir = std::path::absolute(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let region = dir.join("liboliviadb_dli_region.a");
    if !region.exists() {
        return Err(format!("{} is not there: it is in the release archive, beside liboliviadb_dli", region.display()));
    }
    if cfg!(target_env = "musl") {
        for name in ["liboliviadb_dli.so", "liboliviadb_dli.dylib"] {
            if std::fs::read(dir.join(name)).is_ok_and(|b| foreign_to_musl(&b)) {
                return Err(format!(
                    "{}: a glibc or macOS library; this musl build of oliviadb-cobc cannot link it: use the oliviadb-cobc of that archive",
                    dir.join(name).display()
                ));
            }
        }
    }
    Ok((dir, region))
}

/// What the Rust code of `liboliviadb_dli_region.a` needs from the system (`rustc --print
/// native-static-libs`), and dropping what it does not use of it. libcob finds a program that is
/// CALLed by name among the executable's own symbols, which nothing refers to: `-export_dynamic`
/// keeps them from `-dead_strip` (ld(1): "Preserves all global symbols in main executables";
/// OliviaDB/oliviadb#1116). On Linux `cobc -x` passes `--export-dynamic` itself.
const NATIVE: &[&str] = if cfg!(target_os = "macos") {
    &["-Q", "-Wl,-dead_strip", "-Q", "-Wl,-export_dynamic", "-l", "iconv"]
} else {
    &["-Q", "-Wl,--gc-sections", "-l", "pthread", "-l", "dl", "-l", "rt", "-l", "util", "-l", "m"]
};

/// `-x --psb`: each source to an object, then the objects and the C `main` into the executable.
fn executable(exe: &Exe, args: &[String], maps: &[(String, String, Vec<usize>)], tmp: &Path) -> ExitCode {
    let fail = |m: String| {
        eprintln!("oliviadb-cobc: {m}");
        ExitCode::from(2)
    };
    // Options for both steps, the sources, and what only the link takes.
    let (mut opts, mut sources, mut link) = (vec![], vec![], vec![]);
    let mut out = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-x" => {}
            "-o" => out = it.next().cloned(),
            "-l" | "-L" | "-Q" => {
                link.push(a.clone());
                link.extend(it.next().cloned());
            }
            _ if WITH_VALUE.contains(&a.as_str()) => {
                opts.push(a.clone());
                opts.extend(it.next().cloned());
            }
            _ if is_source(a) => sources.push(a.clone()),
            _ if a.ends_with(".o") || a.ends_with(".c") || a.ends_with(".a") => link.push(a.clone()),
            _ => opts.push(a.clone()),
        }
    }
    let Some(first) = sources.first() else { return usage() };
    if older_than_3_2() {
        // The words of `oliviadb-dlirun`, which finds it out from the library (OliviaDB/oliviadb#1143).
        eprintln!("oliviadb-cobc: libcob has no cob_last_runtime_error: GnuCOBOL 3.2 or later is needed to tell an abnormal end from STOP RUN");
        return ExitCode::from(1);
    }
    if std::env::var("OLIVIADB_COBC").is_ok_and(|c| Path::new(&c).file_name().is_some_and(|n| n.to_string_lossy().contains("gcobol"))) {
        return fail("-x --psb builds with GnuCOBOL only, not with GCC COBOL (gcobol)".into());
    }
    let original = |source: &str| maps.iter().find(|(t, ..)| t == source).map_or(source.to_string(), |(_, o, _)| o.clone());
    let text = match std::fs::read(first) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) => return fail(format!("{}: {e}", original(first))),
    };
    // With PROCEDURE DIVISION USING too (as in AWS CardDemo), the program starts there, as under
    // oliviadb-dlirun; ENTRY 'DLITCBL' alone would never be given its PCBs.
    let s = statements(&text);
    if has_entry_dlitcbl(&s) && !s.contains("PROCEDURE DIVISION USING") {
        return fail(format!("{}: ENTRY 'DLITCBL' is not provided: name the PCBs in PROCEDURE DIVISION USING", original(first)));
    }
    let Some(entry) = entry_name(&text) else { return fail(format!("{}: no PROGRAM-ID", original(first))) };
    let program = Path::new(&original(first)).file_stem().map_or_else(|| entry.clone(), |s| s.to_string_lossy().into_owned());
    let (dir, region) = match libraries(exe.library.as_deref()) {
        Ok(l) => l,
        Err(e) => return fail(e),
    };
    if let Err(e) = std::fs::create_dir_all(tmp) {
        return fail(format!("{}: {e}", tmp.display()));
    }
    let mut objects = vec![];
    for (n, source) in sources.iter().enumerate() {
        let object = tmp.join(format!("{n}.o")).display().to_string();
        let mut a = opts.clone();
        a.extend(["-c".into(), "-o".into(), object.clone(), source.clone()]);
        let code = cobc(&a, maps);
        if code != ExitCode::SUCCESS {
            return code;
        }
        objects.push(object);
    }
    let main = tmp.join("oliviadb_main.c");
    if let Err(e) = std::fs::write(&main, stub(exe, &program, &entry)) {
        return fail(format!("{}: {e}", main.display()));
    }
    let mut a = vec!["-x".into(), "-o".into(), out.unwrap_or(program), main.display().to_string()];
    a.extend(objects);
    a.extend(link);
    a.extend([region.display().to_string(), "-L".into(), dir.display().to_string(), "-l".into(), "oliviadb_dli".into()]);
    a.extend(NATIVE.iter().map(|s| s.to_string()));
    // The library is found beside the executable too, so the two can move together. cobc runs
    // the linker through a shell and escapes `$` itself (GnuCOBOL 3.2).
    let beside = if cfg!(target_os = "macos") { "@loader_path" } else { "$ORIGIN" };
    for rpath in [dir.display().to_string(), beside.to_string()] {
        a.extend(["-Q".into(), format!("-Wl,-rpath,{rpath}")]);
    }
    cobc(&a, maps)
}

const USAGE: &str =
    "usage: oliviadb-cobc [--dbd DIR]... [--pcb-from-library [--not-pcb PREFIX]...] [cobc options] SOURCE.cbl...   (cobc with EXEC DLI translated)
       oliviadb-cobc -x --psb PSB [--bmp] [--store DIR] [--lib DIR]... [--library PATH] [--dbd DIR]... [cobc options] SOURCE.cbl...
                                                                      (a DL/I program as an executable)

  --psb PSB        the PSB the executable schedules
  --bmp            a BMP region (default: DL/I batch)
  --store DIR      the store (default at the run: ./store, which must exist)
  --lib DIR        DBD and PSB directory (default at the run: ./lib)
  --library PATH   liboliviadb_dli to link; liboliviadb_dli_region.a is taken from beside it
  --dbd DIR        DBDs for the EXEC DLI translation (also OLIVIADB_DBD)

At the start of the executable: OLIVIADB_DLI_PSB, OLIVIADB_DLI_REGION (DLI or BMP),
OLIVIADB_DLI_STORE, OLIVIADB_DLI_DBDLIB (':' between directories), OLIVIADB_DLI_OUT
(DATASET=FILE,...), OLIVIADB_DLI_RUNTIME, OLIVIADB_DLI_SERVER. They win over the build's values.";

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    /// Each run makes a directory of its own, closed to others; nothing that is there is used.
    #[test]
    fn a_temporary_directory_is_new_and_private() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (super::private_temp(t.path()).unwrap(), super::private_temp(t.path()).unwrap());
        assert_ne!(a, b);
        assert_eq!(std::fs::read_dir(&a).unwrap().count(), 0);
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&a).unwrap().permissions()) & 0o777, 0o700);
    }

    #[test]
    fn the_entry_of_a_program_id() {
        let src = "       IDENTIFICATION DIVISION.\n      *PROGRAM-ID. NOT-THIS.\n       PROGRAM-ID. PAUD-BUNL.\n";
        assert_eq!(super::entry_name(src).as_deref(), Some("PAUD__BUNL"));
        assert_eq!(super::entry_name("       program-id.\n           \"1abc\".").as_deref(), Some("_1abc"));
        assert_eq!(super::entry_name("       DISPLAY 'X'."), None);
        // Sequence numbers, as in AWS CardDemo.
        assert_eq!(super::entry_name("000100 IDENTIFICATION DIVISION. 00010000\n000200 PROGRAM-ID. PAUDBUNL. 00020000").as_deref(), Some("PAUDBUNL"));
    }
}

#[cfg(test)]
mod no_library_tests {
    use super::no_library;

    #[test]
    fn a_musl_build_names_the_glibc_archive() {
        assert!(no_library(true).contains("this is the musl build") && no_library(true).contains("carry no libraries") && no_library(true).contains("glibc"));
        // It does not point at a way that cannot work.
        assert!(!no_library(true).contains("--library"));
        assert!(!no_library(false).contains("musl"));
    }

    #[test]
    fn a_glibc_or_macos_library_is_not_for_a_musl_build() {
        assert!(super::foreign_to_musl(b"\x7fELF....libc.so.6\0"));
        assert!(super::foreign_to_musl(&[0xcf, 0xfa, 0xed, 0xfe, 0, 0]));
        assert!(!super::foreign_to_musl(b"\x7fELF....libc.musl-x86_64.so.1\0"));
    }
}
