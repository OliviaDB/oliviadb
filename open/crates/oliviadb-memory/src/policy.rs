// SPDX-License-Identifier: Apache-2.0
//! Agent policies: what an agent may see of memory. Row predicates over the operational
//! attributes of the entities a record is about (with the acting user's attributes
//! substituted), the fact attributes it may see, masking of fact values, and the
//! sensitivity class of free text (personal data masked). Derived data follows: search
//! ranks only what the policy lets through (masked text is searched in a separately
//! built masked index), digests are assembled from visible facts only.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Op {
    Eq,
    Ne,
    In,
}

/// `attr op value(s)`; a value `$user.<name>` is the acting user's attribute.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Predicate {
    pub attr: String,
    pub op: Op,
    pub values: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MaskHow {
    /// Replaced by `[masked]`.
    Redact,
    /// Only the last `n` characters shown.
    Partial(usize),
    /// Only the last `n` characters shown, after a fixed `***`: the length of the value is not shown.
    PartialFixed(usize),
    /// A stable pseudonym (keyed hash): equal values give equal tokens.
    Token,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Policy {
    pub name: String,
    /// All must hold for every entity a record is about.
    pub predicates: Vec<Predicate>,
    /// Required (with no predicates) to let the agent see every entity: a policy without
    /// predicates is refused otherwise.
    pub all_entities: bool,
    /// Fact attributes the agent may see; `None`: all.
    pub attributes: Option<Vec<String>>,
    /// Fact attributes whose values are masked.
    pub masks: Vec<(String, MaskHow)>,
    /// Free text and fact values in the "no personal data" class: personal data masked.
    pub mask_personal_data: bool,
}

impl Policy {
    /// Everything visible, nothing masked (trusted callers and tests).
    pub fn allow_all() -> Policy {
        Policy { name: "all".into(), predicates: vec![], all_entities: true, attributes: None, masks: vec![], mask_personal_data: false }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.predicates.is_empty() && !self.all_entities {
            return Err(format!("policy {}: no row predicate and all_entities not granted", self.name));
        }
        if !self.predicates.is_empty() && self.all_entities {
            return Err(format!("policy {}: all_entities together with row predicates", self.name));
        }
        Ok(())
    }

    /// Whether an entity with operational attributes `attrs` passes the predicates. A
    /// predicate that cannot be judged (no such attribute, no such `$user` attribute, bytes
    /// that are no value of the field, `x:`) does not hold.
    pub fn admits(&self, attrs: &[(String, String)], user: &HashMap<String, String>) -> bool {
        self.holds(attrs, None, user)
    }

    /// [`Policy::admits`] for a row of a hierarchy: `attrs` are the `TYPE.FIELD` values of the
    /// row and the rows above it, `types` their types. NE also holds for a row that has no
    /// row of the predicate's type on its path (a parent of the guarded type, or a type beside it).
    pub fn admits_path(&self, attrs: &[(String, String)], types: &[&str], user: &HashMap<String, String>) -> bool {
        self.holds(attrs, Some(types), user)
    }

    fn holds(&self, attrs: &[(String, String)], types: Option<&[&str]>, user: &HashMap<String, String>) -> bool {
        self.predicates.iter().all(|p| {
            let have = attrs.iter().find(|(k, _)| k == &p.attr).map(|(_, v)| v.as_str());
            let vals: Vec<&str> =
                p.values.iter().map(|v| v.strip_prefix("$user.").map_or(v.as_str(), |u| user.get(u).map_or("\u{0}unset", |x| x.as_str()))).collect();
            match (&p.op, have) {
                // An entity without the attribute fails positive predicates (fail closed).
                (Op::Eq, Some(h)) => vals.first().is_some_and(|v| *v == h),
                (Op::In, Some(h)) => vals.contains(&h),
                (Op::Ne, Some(h)) => {
                    let known = p.values.iter().all(|v| v.strip_prefix("$user.").is_none_or(|u| user.contains_key(u)));
                    let bytes = h.starts_with("x:") && !vals.iter().any(|v| v.starts_with("x:"));
                    known && !bytes && !vals.contains(&h)
                }
                (Op::Ne, None) => types.is_some_and(|t| p.attr.split_once('.').is_some_and(|(of, _)| !t.contains(&of))),
                _ => false,
            }
        })
    }

    pub fn sees_attr(&self, attr: &str) -> bool {
        self.attributes.as_ref().is_none_or(|a| a.iter().any(|x| x == attr))
    }

    pub fn mask_of(&self, attr: &str) -> Option<&MaskHow> {
        self.masks.iter().find(|(a, _)| a == attr).map(|(_, m)| m)
    }
}

/// A value as a mask shows it; `key` is the tenant's token key (equal values give equal
/// tokens under one key).
pub fn mask_value(how: &MaskHow, value: &str, key: &[u8; 32]) -> String {
    match how {
        MaskHow::Redact => "[masked]".to_string(),
        MaskHow::Partial(k) => {
            let c: Vec<char> = value.chars().collect();
            format!("{}{}", "*".repeat(c.len().saturating_sub(*k)), c[c.len().saturating_sub(*k)..].iter().collect::<String>())
        }
        MaskHow::PartialFixed(k) => {
            let c: Vec<char> = value.chars().collect();
            format!("***{}", c[c.len().saturating_sub(*k)..].iter().collect::<String>())
        }
        MaskHow::Token => {
            let h = crate::crypto::hmac(key, value.as_bytes());
            format!("tok:{}", h[..6].iter().map(|b| format!("{b:02x}")).collect::<String>())
        }
    }
}
