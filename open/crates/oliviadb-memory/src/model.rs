// SPDX-License-Identifier: Apache-2.0
//! Stored records and call types of agent memory.

use crate::crypto::Sealed;
use serde::{Deserialize, Serialize};

/// Where a write lives and what a crash may cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Durability {
    /// Synced to the log before the call returns; full history.
    Durable,
    /// Written to the session tree without a sync per call (group commit by the OS):
    /// a machine crash may lose the last moments; a process crash loses nothing.
    Session,
}

/// Who may read a record (besides the row predicates of the reader's policy).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Visibility {
    /// Only the principal that wrote it.
    Private,
    /// Principals in the named team.
    Team(String),
    /// Every principal of the tenant.
    Tenant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourceKind {
    /// Extracted by or asserted by an agent.
    Agent,
    /// Stated by the data subject (rectification, GDPR art. 16).
    Subject,
    /// An authoritative system of record.
    System,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ClaimStatus {
    Active,
    /// Closed by a newer claim (valid_to / superseded_at set).
    Superseded,
    /// Withdrawn as wrong; kept for audit, never recalled.
    Retracted(String),
    /// Contradicts an active claim of higher trust; recalled next to it, flagged.
    Disputed,
}

/// A fact about an entity: (entity, attribute) = value over a valid-time interval,
/// recorded at a transaction time (bitemporal).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaimRec {
    pub id: u64,
    pub entity: String,
    pub attr: String,
    /// The value, sealed under the subject's key.
    pub value: Sealed,
    pub valid_from: u64,
    pub valid_to: Option<u64>,
    /// Commit timestamp of the write that recorded it (HLC) and of the one that closed it.
    pub recorded_ts: u64,
    pub superseded_ts: Option<u64>,
    pub status: ClaimStatus,
    pub source: SourceKind,
    pub trust: f32,
    pub conf: f32,
    pub support_n: u32,
    /// Episode ids (or external evidence references) supporting it.
    pub evidence: Vec<String>,
    pub author: String,
    pub visibility: Visibility,
    /// Inferred by an agent (GDPR art. 22: profiling) rather than stated.
    pub inferred: bool,
    /// Prompt-injection risk (0..1) of the fact's entity, attribute and value, or of the
    /// episode it was written with, from the configured guard at write time; a risky fact is
    /// withheld from recall until expanded on purpose, as a risky episode is.
    #[serde(default)]
    pub risk: f32,
    /// Commit timestamp of the retraction (a repeated retract answers it; unset on records
    /// retracted before it was kept).
    #[serde(default)]
    pub retracted_ts: Option<u64>,
    /// The pseudonym (hex) of the name this claim was written under when write-time matching or
    /// `add_alias` had joined that name to the entity: `Memory::remove_alias` moves the claims
    /// that carry it to the entity of that name (OliviaDB/oliviadb#694). Unset when the claim
    /// came in under the entity's own name, and on claims written before it was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
}

/// One interaction of a principal in a thread.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EpisodeRec {
    pub id: u64,
    pub principal: String,
    pub thread: String,
    pub at_ms: u64,
    pub recorded_ts: u64,
    /// The text; sealed so that every listed subject's key (and the thread key) is
    /// needed: erasing any subject erases the episode.
    pub body: Sealed,
    /// Entity ids the episode is about (row predicates, erasure search).
    pub entities: Vec<String>,
    pub visibility: Visibility,
    pub durability: Durability,
    /// Decayed: the body was replaced by its summary (evidence ids still point here).
    pub cold: bool,
    pub retracted: Option<String>,
    /// Prompt-injection risk of the text (0..1) from the configured guard, set at write
    /// time; risky text is withheld from recall until expanded on purpose.
    #[serde(default)]
    pub risk: f32,
    /// Entities the personal-data detector found in the text without the caller naming
    /// them: sealed under their keys and in the mention index (erasure finds them), not
    /// used for row predicates.
    #[serde(default)]
    pub mentions: Vec<String>,
    /// Commit timestamp of the retraction (see [`ClaimRec::retracted_ts`]).
    #[serde(default)]
    pub retracted_ts: Option<u64>,
    /// The facts and episodes this episode (a summary, a plan) was derived from, as the writer
    /// declared (`Memory::remember_derived`; OliviaDB/oliviadb#438): when one of them is
    /// superseded, retracted or erased, reads of this episode say it is outdated.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub derived_from: Vec<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityRec {
    pub id: u64,
    pub eid: String,
    /// Display name, sealed under the subject key.
    pub name: Sealed,
    /// Processing restricted (legal hold, GDPR art. 18) until this time (ms), if set.
    pub restricted_until: Option<u64>,
    pub legal_hold: Option<String>,
    /// Operational attributes the tenant's row predicates test (branch, jurisdiction…).
    pub attrs: Vec<(String, String)>,
    /// What tells this entity from another of the same name (identity attribute values, the
    /// qualifier a text gave), folded; recorded by write-time matching (`Config::match_threshold`).
    #[serde(default)]
    pub ident: Vec<(String, String)>,
    /// Names (alias pseudonyms, hex) an operator removed from this entity
    /// (`Memory::remove_alias`): write-time matching never joins them to it again.
    #[serde(default)]
    pub apart: Vec<String>,
}

/// How many current values an attribute holds for an entity (and scope). `One`: a new value
/// supersedes the one that holds (the default). `Many`: every distinct value is its own claim
/// with its own validity; asserting adds a value, retracting a claim removes that one value.
/// Declared per attribute name for a tenant ([`crate::Memory::declare_cardinality`]), as Datomic
/// declares `:db.cardinality/many` per attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Cardinality {
    One,
    Many,
}

/// A claim to remember with an episode.
#[derive(Debug, Clone)]
pub struct ClaimIn {
    pub entity: String,
    pub attr: String,
    pub value: String,
    pub valid_from: Option<u64>,
    pub inferred: bool,
}

#[derive(Debug, Clone)]
pub struct Remember {
    pub tenant: String,
    pub principal: String,
    pub thread: String,
    /// Idempotency key: the agent step's id. Repeating a call with it returns the first
    /// result and writes nothing.
    pub step_id: String,
    pub text: String,
    pub at_ms: Option<u64>,
    /// Names of the entities the episode is about.
    pub entities: Vec<String>,
    pub claims: Vec<ClaimIn>,
    pub durability: Durability,
    pub visibility: Visibility,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Decision {
    New(u64),
    /// Same value already active: its support grew.
    Reinforce(u64),
    /// Replaced an active claim (closed at the new claim's valid_from).
    Supersede {
        old: u64,
        new: u64,
    },
    /// Conflicts with a claim of higher trust: stored as disputed.
    Dispute {
        with: u64,
        new: u64,
    },
    /// Not supported by the episode text (verification against the source failed).
    Rejected(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RememberResult {
    pub episode: u64,
    /// Commit timestamp: pass as `min_ts` to read your writes.
    pub wts: u64,
    pub decisions: Vec<Decision>,
    /// The call repeated an earlier step id.
    pub replayed: bool,
    /// The injection guard flagged the episode's text: recall withholds it (its pack item says
    /// so) until a reader expands it on purpose. Set by the call that wrote the episode; a
    /// replay of the step does not repeat it (false).
    pub flagged: bool,
    /// The names of this write that were filed under an existing entity because a matching rule
    /// joined them (a nickname, an initial, a title ...): the name the caller sent, the entity's
    /// own name, the rule and its score. Empty for names that were new or already aliases. Not
    /// kept with the step: a replay of it answers empty.
    #[serde(default)]
    pub matched: Vec<NameJoin>,
    /// A replay only: the step's episode is gone since (its subject was erased), and nothing
    /// is written again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub erased: bool,
}

/// A name a write sent that matching joined to an existing entity ([`RememberResult::matched`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NameJoin {
    pub name: String,
    pub entity: String,
    pub rule: String,
    pub score: f32,
}

#[derive(Debug, Clone)]
pub struct Recall {
    pub tenant: String,
    pub principal: String,
    pub teams: Vec<String>,
    /// Limit to one thread for the recent channel (optional).
    pub thread: Option<String>,
    pub query: String,
    pub budget: usize,
    /// Fail unless every write up to this timestamp is visible.
    pub min_ts: Option<u64>,
    /// Transaction time to read at (what was known then); `None`: now.
    pub known_at: Option<u64>,
    /// Valid time the facts must hold at (ms); `None`: now.
    pub valid_at: Option<u64>,
    /// Refs already given to the agent this task (delta mode leaves them out).
    pub already: Vec<String>,
    /// Show every visible scope's value of an attribute (private, team, tenant), not only
    /// the most specific one; the claim lines then name the scope.
    pub alternatives: bool,
}

/// Options of a recall that narrow what may enter the pack.
#[derive(Debug, Clone, Default)]
pub struct RecallOpts {
    /// Leave out items whose score (the one the pack reports for them) is below this.
    pub min_score: Option<f32>,
    /// Only records that name an entity of the query or share a word with it: an unrelated
    /// query then gives an empty pack instead of the best of what is stored.
    pub only_matches: bool,
    /// Only the episodes of the recall's `thread` may enter the pack (`thread` alone only
    /// favours that thread's recent episodes). Facts and digests carry no thread and are left
    /// out. Needs `thread`: without one the call is refused.
    pub thread_only: bool,
}

/// Why a derived object (a summary or plan episode, an agent-state document) or an episode that
/// restates a fact is out of date (OliviaDB/oliviadb#438): the current facts that replaced what
/// it relies on, and whether a source it was derived from was retracted or erased. The object
/// itself is never rewritten: this is the mark readers show next to it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Outdated {
    /// The current facts that replaced the superseded facts the object relies on.
    pub superseded_by: Vec<PackFact>,
    /// A source it was derived from was retracted.
    pub retracted_source: bool,
    /// A source it was derived from no longer exists (erased).
    pub erased_source: bool,
    /// Not every source was looked at: there are more than `MAX_DERIVED_EXAMINED` records, or
    /// sources of sources beyond four levels. A change among those is not in this mark.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unchecked_sources: bool,
}

impl Outdated {
    pub fn is_empty(&self) -> bool {
        self.superseded_by.is_empty() && !self.retracted_source && !self.erased_source && !self.unchecked_sources
    }

    /// The mark readers show after the object's text, as a recall pack does: `[outdated: ...]`.
    pub fn note(&self) -> String {
        if self.is_empty() {
            return String::new();
        }
        let mut why: Vec<String> = vec![];
        if !self.superseded_by.is_empty() {
            why.push(format!(
                "superseded by {}",
                self.superseded_by.iter().map(|f| format!("{} {}: {}", f.entity, f.attr, f.value)).collect::<Vec<_>>().join("; ")
            ));
        }
        if self.retracted_source {
            why.push("a source it was derived from was retracted".into());
        }
        if self.erased_source {
            why.push("a source it was derived from was erased".into());
        }
        const UNCHECKED: &str = "not all of its sources were checked";
        if why.is_empty() {
            return format!(" [{UNCHECKED}]");
        }
        if self.unchecked_sources {
            why.push(UNCHECKED.into());
        }
        format!(" [outdated: {}]", why.join("; "))
    }
}

/// A fact of a context pack item, as structured data (what the item's text says).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackFact {
    /// The fact's id (what `memory_retract` takes).
    pub id: u64,
    pub entity: String,
    /// The attribute's canonical name.
    pub attr: String,
    pub value: String,
    /// `private`, `team:<name>` or `tenant`.
    pub scope: String,
    /// The attribute's version in that scope: the number of decisions on it, what
    /// `memory_assert`'s `expected_version` compares.
    #[serde(default)]
    pub version: u64,
    /// With `alternatives`, in a current read, for an attribute that has values in more than
    /// one scope this reader sees: whether this value is one the reader gets without
    /// `alternatives`. Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holds_for_you: Option<bool>,
}

/// One item of a context pack.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackItem {
    /// Short reference the agent cites, e.g. `m3`.
    pub r#ref: String,
    /// Stable node id and kind (`claim`, `episode`, `digest`).
    pub node: u64,
    pub kind: String,
    /// The facts of a `claim` item (one) or a `digest` item (all of the entity's current
    /// candidates, in the order shown); empty for an episode. `memory_expand` of a digest
    /// returns all of them.
    #[serde(default)]
    pub facts: Vec<PackFact>,
    /// An episode that stated facts which were replaced since: the current facts that
    /// replaced them (the item's text says so too); empty otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub superseded_by: Vec<PackFact>,
    pub text: String,
    pub tokens: usize,
    #[serde(serialize_with = "serialize_f32")]
    pub score: f32,
    /// Rank of the node in each channel that found it (for feedback credit).
    pub channels: Vec<(String, usize)>,
    /// An episode the injection guard flagged: its text is not in the pack. Such items come
    /// after all others, whatever their score.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub withheld: bool,
    /// An episode whose sources were not all checked for its mark (see [`Outdated`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unchecked_sources: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextPack {
    pub id: u64,
    /// Canonical text: T0 (policies, core), then the retrieved items.
    pub text: String,
    pub items: Vec<PackItem>,
    pub tokens: usize,
    pub budget: usize,
    /// Hash of the stable prefix (T0): unchanged prefix → prompt cache hit.
    pub prefix_hash: String,
    pub weights_version: u64,
    /// Read timestamp of the pack.
    pub ts: u64,
    /// Set when the pack is empty because the best-ranked item does not fit the budget even
    /// in its smallest form (a less relevant item that fits is not taken instead): the
    /// tokens that item needs.
    pub needs_budget: Option<usize>,
    /// Items left out because their text says the same as a better-ranked item's (near-duplicate
    /// suppression, `Config::dedupe_cos`): raise `dedupe_cos` to keep more (#608).
    pub deduped: usize,
}

#[derive(Debug, Clone)]
pub enum Outcome {
    Success,
    Failure,
    Unknown,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ConsolidateReport {
    pub decayed_utility: usize,
    pub cooled_episodes: usize,
    pub disputes_found: usize,
    pub canonicalized: usize,
    pub gc_watermark: u64,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct EraseReport {
    pub entity: String,
    /// Every entity the erased name resolved to (a name can have several: two people of one
    /// name, OliviaDB/oliviadb#600); `entity` is the first.
    #[serde(default)]
    pub entities: Vec<String>,
    pub key_destroyed: bool,
    pub claims_deleted: usize,
    pub aliases_deleted: usize,
    pub episodes_shredded: usize,
    /// Under legal hold or retention: restricted instead of erased, until (ms).
    pub restricted_until: Option<u64>,
    /// Claims about other entities whose evidence was erased: to be reviewed.
    pub needs_review: Vec<u64>,
    /// Agent-state documents deleted because they are about the subject: Mem0-facade
    /// memories of the subject's `user_id` (with their history and add events) and
    /// documents with the subject in a top-level `subject` field, of every principal.
    #[serde(default)]
    pub state_items_deleted: usize,
    /// This call also completed an earlier erasure of the subject that had not ended.
    #[serde(default)]
    pub finished_interrupted: bool,
    /// What erasure cannot reach, said every time (docs/agent-memory.md, "Erasing a person").
    #[serde(default)]
    pub not_reached: Vec<String>,
}

/// What an erasure does not reach, in the answer of every erasure.
pub const ERASE_NOT_REACHED: [&str; 2] = [
    "agent-state documents that name the person only in their text: state is found by the top-level `subject` field or, for the Mem0 facade, by `user_id`",
    "copies outside the store: exports and backups already taken, and the audit log and change stream, which hold the keys of what was deleted",
];

/// Who reads: tenant, principal and teams (visibility), for navigation calls.
#[derive(Debug, Clone)]
pub struct Viewer {
    pub tenant: String,
    pub principal: String,
    pub teams: Vec<String>,
}

/// A float32 as the number it prints as (`0.6`, not the double nearest to the float,
/// `0.6000000238418579`): no precision is claimed that the value does not have.
pub fn serialize_f32<S: serde::Serializer>(v: &f32, s: S) -> std::result::Result<S::Ok, S::Error> {
    s.serialize_f64(format!("{v}").parse::<f64>().unwrap_or(*v as f64))
}

/// A fact as navigation shows it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FactView {
    pub id: u64,
    pub attr: String,
    pub value: String,
    pub valid_from: u64,
    pub valid_to: Option<u64>,
    pub status: String,
    #[serde(serialize_with = "serialize_f32")]
    pub trust: f32,
    /// The visibility scope of the fact's timeline: `private`, `team:<name>` or `tenant`.
    #[serde(default)]
    pub scope: String,
    /// The attribute's decision counter in that scope (what `memory_assert`'s
    /// `expected_version` compares).
    #[serde(default)]
    pub version: u64,
}

/// A page of [`crate::Memory::own_records`]: the records and the `(recorded time, id)` to continue
/// after (`None` on the last page).
pub type OwnPage = (Vec<serde_json::Value>, Option<(u64, u64)>);

/// Which of a principal's own records [`crate::Memory::own_records`] lists.
#[derive(Debug, Clone, Default)]
pub struct OwnFilter {
    /// `fact`, `episode`; `None`: both.
    pub kind: Option<String>,
    /// Facts: the entity's name starts with this (case-insensitive); episodes: one of the
    /// entities it is about does.
    pub entity_prefix: Option<String>,
    /// Facts only: the canonical attribute.
    pub attr: Option<String>,
    /// `active` (the default), `superseded`, `disputed`, `retracted` or `any`. An episode is
    /// `active` or `retracted`.
    pub status: Option<String>,
    /// Episodes only: the thread.
    pub thread: Option<String>,
    /// A time range over a fact's `valid_from` and an episode's time (ms since the epoch).
    pub since: Option<u64>,
    pub until: Option<u64>,
    /// Show the text of episodes the injection guard flagged (withheld otherwise).
    pub include_untrusted: bool,
    /// Whole episode text (an export) instead of a preview of 200 characters.
    pub full_text: bool,
}

/// An episode as navigation shows it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EpisodeView {
    pub id: u64,
    pub at_ms: u64,
    pub principal: String,
    pub thread: String,
    pub text: String,
    pub risk: f32,
}

/// One change to agent memory as a change-stream consumer sees it
/// ([`crate::Memory::changes_as`]): a claim or an episode written, changed or deleted by
/// one commit of the durable tree. The record shows the claim or episode as it is now
/// (as the viewer may see it now): a consumer keeps the latest record per `id`. A delete
/// (an erasure) carries only the id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryChange {
    /// The same for the same change on every copy (version and id): a consumer drops a
    /// record whose key it has seen.
    pub key: String,
    /// Resume after this record from here.
    pub position: String,
    /// `claim` or `episode`.
    pub kind: String,
    /// `insert`, `replace` or `delete`.
    pub op: String,
    pub id: u64,
    pub version: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attr: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// `active`, `superseded`, `retracted` or `disputed` (claims).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<u64>,
}
