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
    /// Ignored by this reference model (it has one timeline per attribute); present so
    /// the two crates are driven by the same test code.
    pub alternatives: bool,
}

/// One item of a context pack.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackItem {
    /// Short reference the agent cites, e.g. `m3`.
    pub r#ref: String,
    /// Stable node id and kind (`claim`, `episode`, `digest`).
    pub node: u64,
    pub kind: String,
    pub text: String,
    pub tokens: usize,
    pub score: f32,
    /// Rank of the node in each channel that found it (for feedback credit).
    pub channels: Vec<(String, usize)>,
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
    pub key_destroyed: bool,
    pub claims_deleted: usize,
    pub aliases_deleted: usize,
    pub episodes_shredded: usize,
    /// Under legal hold or retention: restricted instead of erased, until (ms).
    pub restricted_until: Option<u64>,
    /// Claims about other entities whose evidence was erased: to be reviewed.
    pub needs_review: Vec<u64>,
}

/// Who reads: tenant, principal and teams (visibility), for navigation calls.
#[derive(Debug, Clone)]
pub struct Viewer {
    pub tenant: String,
    pub principal: String,
    pub teams: Vec<String>,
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
    pub trust: f32,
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
