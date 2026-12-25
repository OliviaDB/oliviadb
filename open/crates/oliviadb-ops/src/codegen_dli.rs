// SPDX-License-Identifier: Apache-2.0
//! `oliviadb codegen java|python|rust|typescript`: records and PSB access classes from the DBD and
//! PSB sources of an IMS estate and the COBOL copybooks of its segments (docs/dli-codegen-java.md).
//!
//! ```text
//! oliviadb codegen java --dbd DIR... --psb DIR... [--copybooks DIR]... [--copybook-map FILE]
//!         [--target spring-boot-4|spring-boot-3|plain] [--package NAME] [--out DIR] [--emit-json FILE]
//! ```

use crate::cli::usage_err;
use oliviadb_dli::dbd::Dbd;
use oliviadb_dli::psb::Psb;
use oliviadb_dli_view::codegen;
use oliviadb_dli_view::javagen::{self, Target};
use oliviadb_dli_view::mapping::{CopySource, Mapping};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "oliviadb codegen java|python|rust|typescript --dbd DIR... --psb DIR... [--copybooks DIR]... [--copybook-map FILE] [--target spring-boot-4|spring-boot-3|plain (java)] [--package NAME] [--out DIR] [--emit-json FILE]";

/// The language of the sources to write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Java,
    Python,
    Rust,
    TypeScript,
}

impl Lang {
    pub fn parse(s: &str) -> Option<Lang> {
        match s {
            "java" => Some(Lang::Java),
            "python" => Some(Lang::Python),
            "rust" => Some(Lang::Rust),
            "typescript" => Some(Lang::TypeScript),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Lang::Java => "Java",
            Lang::Python => "Python",
            Lang::Rust => "Rust",
            Lang::TypeScript => "TypeScript",
        }
    }
}

#[derive(Default)]
struct A {
    dbd: Vec<PathBuf>,
    psb: Vec<PathBuf>,
    copybooks: Vec<PathBuf>,
    map: Option<PathBuf>,
    target: Option<String>,
    package: Option<String>,
    out: Option<PathBuf>,
    json: Option<PathBuf>,
}

fn parse(args: &[String]) -> Result<A, String> {
    let mut a = A::default();
    let mut i = 0;
    while i < args.len() {
        let f = args[i].as_str();
        let mut val = || -> Result<String, String> {
            i += 1;
            args.get(i).cloned().ok_or_else(|| usage_err(format!("{f} needs a value")))
        };
        match f {
            "--dbd" => a.dbd.push(val()?.into()),
            "--psb" => a.psb.push(val()?.into()),
            "--copybooks" => a.copybooks.push(val()?.into()),
            "--copybook-map" => a.map = Some(val()?.into()),
            "--target" => a.target = Some(val()?),
            "--package" => a.package = Some(val()?),
            "--out" | "-o" => a.out = Some(val()?.into()),
            "--emit-json" => a.json = Some(val()?.into()),
            x => return Err(usage_err(format!("unknown argument {x}\n{USAGE}"))),
        }
        i += 1;
    }
    Ok(a)
}

/// The source files of a directory (or the file itself) with one of `exts`, in name order.
fn sources(p: &Path, exts: &[&str]) -> Result<Vec<PathBuf>, String> {
    if p.is_file() {
        return Ok(vec![p.to_path_buf()]);
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(p).map_err(|e| crate::cli::path_err(p, e))?.filter_map(|e| e.ok().map(|e| e.path())).collect();
    files.sort();
    files.retain(|f| f.extension().and_then(|e| e.to_str()).is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x))));
    Ok(files)
}

pub fn run(lang: Lang, argv: &[String], out: &mut dyn Write) -> Result<i32, String> {
    let a = parse(argv)?;
    if a.dbd.is_empty() {
        return Err(usage_err(format!("--dbd DIR is required\n{USAGE}")));
    }
    if a.out.is_none() && a.json.is_none() {
        return Err(usage_err(format!("give --out DIR (the sources) or --emit-json FILE (the mapping), or both\n{USAGE}")));
    }
    if lang != Lang::Java && a.target.is_some() {
        return Err(usage_err(format!("--target is for java only\n{USAGE}")));
    }
    let target = Target::parse(a.target.as_deref().unwrap_or("spring-boot-4")).map_err(usage_err)?;
    let (mut dbds, mut psbs) = (vec![], vec![]);
    for d in &a.dbd {
        for f in sources(d, &["dbd"])? {
            let t = std::fs::read_to_string(&f).map_err(|e| crate::cli::path_err(&f, e))?;
            dbds.push(Dbd::parse(&t).map_err(|e| format!("{}: {e}", f.display()))?);
        }
    }
    for d in &a.psb {
        for f in sources(d, &["psb"])? {
            let t = std::fs::read_to_string(&f).map_err(|e| crate::cli::path_err(&f, e))?;
            psbs.push(Psb::parse(&t).map_err(|e| format!("{}: {e}", f.display()))?);
        }
    }
    if dbds.is_empty() {
        return Err("no *.dbd file in the --dbd directories".into());
    }
    let mut src = CopySource { dirs: a.copybooks.clone(), rules: Default::default() };
    let map = match &a.map {
        Some(p) => Some(std::fs::read_to_string(p).map_err(|e| crate::cli::path_err(p, e))?),
        None => match a.copybooks.iter().find_map(|d| oliviadb_dli_view::mapping::read_map(d).transpose()) {
            Some(r) => Some(r?),
            None => None,
        },
    };
    if let Some(m) = map {
        src = src.with_map(&m)?;
    }
    let m = Mapping::build(&dbds, &psbs, &src)?;
    for w in &m.warnings {
        eprintln!("oliviadb codegen: warning: {w}");
    }
    let mut n = 0;
    if let Some(dir) = &a.out {
        let files = match lang {
            Lang::Java => javagen::generate(&m, a.package.as_deref().unwrap_or("com.example.ims"), target)?,
            Lang::Python => codegen::python::generate(&m, a.package.as_deref().unwrap_or("ims_dli"))?,
            Lang::Rust => codegen::rust::generate(&m, a.package.as_deref().unwrap_or("dli"))?,
            Lang::TypeScript => codegen::typescript::generate(&m, a.package.as_deref().unwrap_or("dli"))?,
        };
        for (p, text) in &files {
            let path = dir.join(p);
            std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| format!("{}: {e}", path.display()))?;
            std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
            n += 1;
        }
    }
    if let Some(p) = &a.json {
        let mut text = serde_json::to_string_pretty(&m.to_json()).map_err(|e| e.to_string())?;
        text.push('\n');
        std::fs::write(p, text).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    let segs: usize = m.databases.iter().map(|d| d.segments.len()).sum();
    writeln!(
        out,
        "{} databases, {segs} segments, {} PSBs: {n} {} files{}",
        m.databases.len(),
        m.psbs.len(),
        lang.name(),
        a.json.as_ref().map(|p| format!(", mapping in {}", p.display())).unwrap_or_default()
    )
    .map_err(|e| e.to_string())?;
    Ok(0)
}
