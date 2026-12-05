// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Static analysis of COBOL programs for the semantic catalog: source text (reference
//! format, COPY), a concrete syntax tree from an external parse service, data layouts,
//! and what the PROCEDURE DIVISION does with the data (DL/I calls, conditions).

pub mod cst;
pub mod data;
pub mod proc;
pub mod text;

/// One analysed program.
#[derive(Debug, Clone)]
pub struct Program {
    /// PROGRAM-ID.
    pub name: String,
    pub records: Vec<data::Record>,
    pub facts: proc::ProcFacts,
    pub expanded: text::Expanded,
}

impl Program {
    /// The member (copybook) a record of the program comes from.
    pub fn member_of(&self, r: &data::Record) -> Option<String> {
        let l = r.items.first()?.line as usize;
        self.expanded.origins.get(l.checked_sub(1)?).and_then(|o| o.member.clone())
    }

    /// The text of a member (copybook) as the library gave it, if the program copied it.
    pub fn member_text(&self, name: &str) -> Option<&str> {
        self.expanded.members.get(name).map(String::as_str)
    }

    pub fn record_of(&self, item: &str) -> Option<(&data::Record, usize)> {
        self.records.iter().find_map(|r| r.find(item).map(|i| (r, i)))
    }
}

/// Analyse a program: expand COPY members, parse with the service, read its data and
/// procedure divisions.
pub fn analyze(src: &str, member: &dyn Fn(&str) -> Option<String>, svc: &mut cst::ParseService) -> Result<Program, String> {
    let expanded = text::expand(src, member);
    let tree = svc.parse(&expanded.text)?;
    let name = tree
        .find("programIdParagraph")
        .and_then(|p| p.find("programName"))
        .map(|n| n.text().trim_matches(['\'', '"']).to_ascii_uppercase())
        .unwrap_or_default();
    let records = data::records(&tree);
    let mut facts = proc::analyze(&tree, &records);
    // Call lines as in the program's source (calls inside members keep the member's).
    for c in facts.calls.iter_mut() {
        if let Some(o) = (c.line as usize).checked_sub(1).and_then(|l| expanded.origins.get(l)) {
            c.line = o.line as u32;
        }
    }
    Ok(Program { name, records, facts, expanded })
}

/// Analyse a copybook alone (its records only): wrapped in a minimal program.
pub fn analyze_copybook(name: &str, text: &str, member: &dyn Fn(&str) -> Option<String>, svc: &mut cst::ParseService) -> Result<Program, String> {
    let wrap = format!("{0}IDENTIFICATION DIVISION.\n{0}PROGRAM-ID. OLVCOPY.\n{0}DATA DIVISION.\n{0}WORKING-STORAGE SECTION.\n{0}COPY {name}.\n", "       ");
    let m = |n: &str| if n.eq_ignore_ascii_case(name) { Some(text.to_string()) } else { member(n) };
    let mut p = analyze(&wrap, &m, svc)?;
    p.name = String::new();
    Ok(p)
}
