// SPDX-License-Identifier: Apache-2.0
//! Offsets and lengths of the copybook reader against GnuCOBOL's, for a few hundred random
//! records (`tools/copybook_oracle.py` made `copybook-layouts.txt`; no cobc is needed here).

use oliviadb_dli_view::cobol::copybook::records;

#[test]
fn layouts_are_gnucobols() {
    let text = std::env::var("COPYBOOK_LAYOUTS").map_or_else(|_| include_str!("copybook-layouts.txt").to_string(), |p| std::fs::read_to_string(p).unwrap());
    let (mut cases, mut refused, mut wrong) = (0, 0, vec![]);
    for block in text.split("\ncase ").skip(1) {
        cases += 1;
        let mut book = String::new();
        let mut want = vec![];
        for line in block.lines().skip(1) {
            match line.strip_prefix('|') {
                Some(l) => book += &format!("{l}\n"),
                None => want.push(line),
            }
        }
        let got = match records(&book) {
            Ok(r) => r,
            // Refused by name, never laid out differently.
            Err(e) if e.contains("places it differently") => {
                refused += 1;
                continue;
            }
            Err(e) => {
                wrong.push(format!("case {cases}: refused: {e}\n{book}"));
                continue;
            }
        };
        let r = &got[0];
        if r.gnucobol.as_ref().is_some_and(Vec::is_empty) {
            refused += 1;
            continue;
        }
        for w in want {
            let p: Vec<&str> = w.split_whitespace().collect();
            let it = &r.items[if p[0] == "R" { 0 } else { r.find(p[0]).unwrap() }];
            // `gnucobol`, when set, is what GnuCOBOL does where IBM differs.
            let i = if p[0] == "R" { 0 } else { r.find(p[0]).unwrap() };
            let (offset, len) = r.gnucobol.as_ref().map_or((it.offset, it.len), |g| g[i]);
            let have = format!("{} {offset} {len}", p[0]);
            if have != w {
                wrong.push(format!("case {cases}: GnuCOBOL {w}, here {have}\n{book}"));
                break;
            }
        }
    }
    assert!(cases >= 200 && refused * 5 < cases, "{cases} cases, {refused} refused");
    assert!(wrong.is_empty(), "{} of {cases} cases differ; the first:\n{}", wrong.len(), wrong[..wrong.len().min(3)].join("\n"));
}
