// SPDX-License-Identifier: Apache-2.0
//! Offsets and lengths of the copybook reader against GnuCOBOL's, for a few hundred random
//! records (`tools/copybook_oracle.py` made `copybook-layouts.txt`; no cobc is needed here).

use oliviadb_dli_view::cobol::copybook::records;
use oliviadb_dli_view::cobol::text::expand;

#[test]
fn layouts_are_gnucobols() {
    let text = std::env::var("COPYBOOK_LAYOUTS").map_or_else(|_| include_str!("copybook-layouts.txt").to_string(), |p| std::fs::read_to_string(p).unwrap());
    let (mut cases, mut refused, mut wrong) = (0, 0, vec![]);
    for block in text.split("\ncase ").skip(1) {
        cases += 1;
        let mut book = String::new();
        let mut member = String::new();
        let mut want = vec![];
        for line in block.lines().skip(1) {
            if let Some(l) = line.strip_prefix('|') {
                book += &format!("{l}\n");
            } else if let Some(l) = line.strip_prefix('@') {
                member += &format!("{l}\n");
            } else {
                want.push(line);
            }
        }
        if !member.is_empty() {
            let free = |t: &str| format!(">>SOURCE FORMAT FREE\n{t}");
            let ex = expand(&free(&book), &|n| (n == "M").then(|| free(&member)));
            assert!(ex.errors.is_empty() && ex.missing.is_empty(), "{:?} {:?}", ex.errors, ex.missing);
            book = ex.text;
        }
        let got = match records(&book) {
            Ok(r) => r,
            // Refused by name, never laid out differently: a table whose slack bytes would
            // differ between occurrences, and the compilers' alignments of 8-byte binary.
            Err(e) if e.contains("slack bytes differ") || e.contains("places it differently") => {
                refused += 1;
                continue;
            }
            Err(e) => {
                wrong.push(format!("case {cases}: refused: {e}\n{book}"));
                continue;
            }
        };
        let r = &got[0];
        for w in want {
            let p: Vec<&str> = w.split_whitespace().collect();
            let i = if p[0] == "R" { 0 } else { r.find(p[0]).unwrap() };
            let it = &r.items[i];
            // The occurrences of a table are its length apart: the tables the item is or is in,
            // outermost first.
            let mut tables = vec![];
            let mut at = Some(i);
            while let Some(k) = at {
                if r.items[k].occurs > 1 {
                    tables.push(r.items[k].len.to_string());
                }
                at = r.items[k].parent;
            }
            tables.reverse();
            let have = [vec![p[0].to_string(), it.offset.to_string(), it.len.to_string()], tables].concat().join(" ");
            if have != w {
                wrong.push(format!("case {cases}: GnuCOBOL {w}, here {have}\n{book}"));
                break;
            }
        }
    }
    assert!(cases >= 200 && refused * 5 < cases, "{cases} cases, {refused} refused");
    assert!(wrong.is_empty(), "{} of {cases} cases differ; the first:\n{}", wrong.len(), wrong[..wrong.len().min(3)].join("\n"));
}
