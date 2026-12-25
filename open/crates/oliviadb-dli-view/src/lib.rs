// SPDX-License-Identifier: Apache-2.0
//! Internal crate of OliviaDB; no stability guarantee. Use `oliviadb-embedded` (Rust) or a client library.
//!
//! DL/I databases as layer-1 operational data for agents and for the SQL projection.
//!
//! * [`replica::ReplicaSource`]: physical databases of a [`oliviadb_dli::System`] (kept current
//!   by the capture applier) as an [`oliviadb_memory::operational::OperationalSource`]: paths
//!   from sequence fields, reads at a version, the applied changes.
//! * [`agentpsb::AgentPsb`]: agent PSBs (PSBGEN with SENSEG/SENFLD, plus row predicates,
//!   masks and the personal-data class), compiled to the open part's policies.
//! * [`layout`]: field layouts and value encodings (DBD fields, or a semantic catalog).
//! * [`catalog`] and [`cobol`]: the semantic catalog from static analysis of COBOL
//!   programs and copybooks (through an external parse service).

pub mod agentpsb;
pub mod catalog;
pub mod cobol;
pub mod codegen;
pub mod javagen;
pub mod layout;
pub mod mapping;
pub mod replica;
pub mod unload;

use oliviadb_memory::operational::AgentView;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// An agent view of the replica under an agent PSB, for a user with these attributes.
pub fn agent_view(
    src: Arc<replica::ReplicaSource>,
    sys: &Arc<Mutex<oliviadb_dli::System>>,
    agent_psb: &agentpsb::AgentPsb,
    user: HashMap<String, String>,
    masker: Option<Arc<dyn oliviadb_memory::text::TextMasker>>,
) -> Result<AgentView, String> {
    let policies = {
        let mut s = sys.lock().unwrap();
        let mut dbds = HashMap::new();
        for p in &agent_psb.psb.pcbs {
            if let Ok(d) = s.need_dbd(&p.dbd) {
                dbds.insert(p.dbd.clone(), d);
            }
        }
        drop(s);
        agent_psb.compile(&|n| dbds.get(n).cloned(), &|d, g| src.layout_by_name(d, g))?
    };
    AgentView::new(src, policies, user, masker)
}
