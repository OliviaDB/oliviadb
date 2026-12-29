// SPDX-License-Identifier: Apache-2.0
//! Tool groups (OliviaDB/oliviadb#1195): which of the memory, state and swarm tools an MCP
//! server offers. Without the setting it offers all of them. The setting is about MCP: the
//! network API keeps every operation.

/// The names a setting takes.
pub const GROUP_NAMES: [&str; 4] = ["memory", "memory-core", "state", "swarm"];

/// The tools of `memory-core`: enough to look something up and to keep it.
const MEMORY_CORE: [&str; 7] = ["memory_recall", "memory_search", "memory_read", "memory_browse", "memory_expand", "memory_remember", "memory_assert"];

/// A chosen set of groups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolGroups(Vec<&'static str>);

impl ToolGroups {
    /// The groups named; an unknown name and an empty list are errors.
    pub fn parse<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<ToolGroups, String> {
        let known = GROUP_NAMES.join(", ");
        let mut chosen = vec![];
        for n in names {
            let n = n.trim();
            let g = GROUP_NAMES.iter().find(|g| **g == n).ok_or_else(|| format!("unknown tool group {n:?}; the groups are {known}"))?;
            chosen.push(*g);
        }
        if chosen.is_empty() {
            return Err(format!("name at least one tool group of {known}"));
        }
        Ok(ToolGroups(chosen))
    }

    /// Whether the setting leaves the tool `name` offered. Tools outside the three families (the
    /// server's data tools) are not governed by it.
    pub(crate) fn offers(&self, name: &str) -> bool {
        let has = |g: &str| self.0.contains(&g);
        match name.split_once('_').map(|(family, _)| family) {
            Some("memory") => has("memory") || (has("memory-core") && MEMORY_CORE.contains(&name)),
            Some(f @ ("state" | "swarm")) => has(f),
            _ => true,
        }
    }
}
