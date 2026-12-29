// SPDX-License-Identifier: Apache-2.0
//! Enforcement of an access profile on calls (`spec/schema.md` 6). A call by a path the
//! profile does not grant is refused; a profile in observe mode lets it through and the
//! caller records it. The consistency a profile asks for is checked against what the
//! serving node can give; the transaction scope against the records a write touches;
//! the quota per profile.

use crate::ir::*;
use crate::path::{DataStep, GrantPath, covers};
use std::sync::Mutex;

/// What a call does with data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    /// Read one node (or the subtree under it).
    Get,
    /// List nodes of the path's last type, at most `limit`.
    List { limit: Option<u64> },
    /// Watch changes under the path.
    Watch,
    /// Search the aggregate's text with a token budget.
    Search { budget: Option<u64> },
    /// Insert the node the path names (a grant ending with its type covers it).
    Insert,
    /// Change the named fields of the node.
    Update { fields: Vec<String> },
    /// Delete the node and its subtree.
    Delete,
}

/// The outcome of a check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub allowed: bool,
    /// Allowed only because the profile is in observe mode: record it.
    pub observed: bool,
    /// Why (refused or observed), or the grant that allowed it.
    pub reason: String,
    /// The fields the grant shows of the node type (`None`: all) and those it takes out.
    pub fields: Option<Vec<String>>,
    pub except: Vec<String>,
    /// HTTP-like class of a refusal: 403 (not granted), 503 (consistency the node cannot
    /// give now; retryable), 429 (quota).
    pub status: u16,
    /// A refusal because a call exceeds what the grant allows per call: the grant's text and
    /// the most nodes it grants (the `grant` and `limit` of the problem document).
    pub limit: Option<(String, u32)>,
    /// A refusal of a transaction's records (`Guard::txn`): the scope that refused it
    /// (`aggregate`, `cross` or `agent`) and the records (`Aggregate/key`) that crossed it, for
    /// the `scope` and `records` of the problem document (issue 94).
    pub txn: Option<(String, Vec<String>)>,
}

impl Decision {
    fn ok(reason: String) -> Decision {
        Decision { allowed: true, observed: false, reason, fields: None, except: vec![], status: 200, limit: None, txn: None }
    }
}

/// What the serving node can give.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Freshness {
    /// The node is the leader (primary): its reads are strong.
    pub leader: bool,
    /// How far behind the leader a follower is, when known.
    pub lag_ms: Option<u64>,
}

impl Freshness {
    pub const LEADER: Freshness = Freshness { leader: true, lag_ms: Some(0) };
}

/// Whether a grant of a fitting verb reaches the path of a request.
fn grant_matches(g: &Grant, gp: &GrantPath, access: &Access, agg: &str, steps: &[DataStep], listing: bool) -> bool {
    // A get grant serves a listing only through `**` (a subtree); a watch covers
    // the path and everything under it.
    match (g.verb, access) {
        (Verb::Watch, _) => {
            covers(gp, agg, steps) || {
                let mut gp2 = gp.clone();
                gp2.steps.push(crate::path::Step::Rest);
                covers(&gp2, agg, steps)
            }
        }
        (Verb::Get, Access::List { .. }) => gp.subtree() && covers(gp, agg, steps),
        (Verb::List | Verb::Range, _) => listing && covers(gp, agg, steps),
        // `insert Customer/{id}/Note` grants inserting any Note under a customer.
        (Verb::Insert, _) => {
            covers(gp, agg, steps)
                || (!listing && !gp.ends_with_key() && !gp.subtree() && {
                    let mut s2 = steps.to_vec();
                    s2.last_mut().unwrap().keyed = false;
                    covers(gp, agg, &s2)
                })
        }
        _ => covers(gp, agg, steps),
    }
}

/// A concrete data path: `<aggregate>/<type>=<key>/<type>...` (keys percent-encoded; a
/// type with `[n]` names one occurrence; a type alone at the end lists). Returns the
/// aggregate and the steps.
pub fn data_path(p: &str) -> Option<(String, Vec<DataStep>)> {
    let p = p.trim_matches('/');
    let p = p.split('?').next()?;
    let mut it = p.split('/');
    let agg = unesc(it.next()?)?;
    let mut steps = vec![];
    for e in it {
        let (head, keyed) = match e.split_once('=') {
            Some((t, _)) => (t, true),
            None => match e.split_once('[') {
                Some((t, _)) => (t, true),
                None => (e, false),
            },
        };
        steps.push(DataStep { ty: unesc(head)?, keyed });
    }
    Some((agg, steps))
}

fn unesc(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(s.get(i + 1..i + 3)?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A profile ready to check calls.
pub struct Guard {
    pub profile: Profile,
    /// Root type name of each aggregate the schema has (a data path names the root type).
    roots: Vec<(String, String)>,
    /// Calls in the current quota window: (window start, ms; count).
    window: Mutex<(u64, u64)>,
    /// This guard applies a proposal under the author's `propose` grants (`applying`): a refusal
    /// names `propose`, since a revoked `propose` grant is what it reports (issue 130).
    applies: bool,
}

impl Guard {
    pub fn new(sc: &Schema, profile: Profile) -> Guard {
        Guard { profile, roots: sc.aggregates.iter().map(|a| (a.name.clone(), a.root.name.clone())).collect(), window: Mutex::new((0, 0)), applies: false }
    }

    fn refuse(&self, status: u16, why: String) -> Decision {
        let mut why = readable_paths(&why);
        // A caller no profile of the schema names has an empty profile: say whose, and what to add
        // (issue 265), instead of "profile (no profile)".
        if self.profile.name == "(no profile)" {
            why = why.replacen(
                "profile (no profile) does not grant",
                &format!(
                    "principal {:?} has no access profile in the schema (declare `profile NAME for service {:?} {{ ... }}`), so no grant allows",
                    self.profile.id, self.profile.id
                ),
                1,
            );
        }
        if self.profile.observe {
            Decision { allowed: true, observed: true, reason: why, fields: None, except: vec![], status: 200, limit: None, txn: None }
        } else {
            Decision { allowed: false, observed: false, reason: why, fields: None, except: vec![], status, limit: None, txn: None }
        }
    }

    /// Check a call on a data path (`<aggregate>/<type>=<key>/...`).
    pub fn check(&self, path: &str, access: &Access) -> Decision {
        self.check_as(path, access, false)
    }

    /// Check a proposed write (`propose update|insert|delete`, `spec/schema.md` 6.3): only
    /// the profile's `propose` grants count, and a direct grant does not propose.
    pub fn check_propose(&self, path: &str, access: &Access) -> Decision {
        self.check_as(path, access, true)
    }

    fn check_as(&self, path: &str, access: &Access, propose: bool) -> Decision {
        let name = &self.profile.name;
        let Some((agg, steps)) = data_path(path) else { return self.refuse(403, format!("profile {name}: {path} is not a data path")) };
        if let Access::Search { budget } = access {
            let gs: Vec<&Grant> = self.profile.grants.iter().filter(|g| g.verb == Verb::Search && g.path == agg).collect();
            if gs.iter().any(|g| budget.is_none() || g.budget.is_none_or(|m| budget.is_some_and(|b| b <= m))) {
                return Decision::ok(format!("search {agg}"));
            }
            if let Some(m) = gs.iter().filter_map(|g| g.budget).max() {
                return self.refuse(403, format!("profile {name}: search {agg} with a budget of {} tokens, {m} granted", budget.unwrap_or(0)));
            }
            return self.refuse(403, format!("profile {name} does not grant search {agg}"));
        }
        if steps.is_empty() {
            // The aggregate's catalog: visible when anything in it is granted.
            if self.profile.grants.iter().any(|g| g.path.split('/').next() == Some(agg.as_str()) || g.target.as_deref() == Some(agg.as_str())) {
                return Decision::ok(format!("catalog of {agg}"));
            }
            return self.refuse(403, format!("profile {name} grants nothing in {agg}"));
        }
        if let Some((_, root)) = self.roots.iter().find(|(a, _)| *a == agg)
            && steps[0].ty != *root
        {
            return self.refuse(403, format!("profile {name}: {} is not the root type of {agg}", steps[0].ty));
        }
        let listing = !steps.last().is_some_and(|s| s.keyed);
        let verbs: &[Verb] = match access {
            Access::Get => &[Verb::Get],
            Access::List { .. } => &[Verb::List, Verb::Range, Verb::Get],
            Access::Watch => &[Verb::Watch],
            Access::Insert => &[Verb::Insert],
            Access::Update { .. } => &[Verb::Update],
            Access::Delete => &[Verb::Delete],
            Access::Search { .. } => unreachable!(),
        };
        let mut over_limit = None;
        let mut field_refusal = None;
        // A `get .../**` grant serves a listing only where no `list` or `range` grant covers
        // it: the list grant's `limit` governs, a subtree get does not lift it (#275). A check
        // without a limit (`limit: None`) is not a listing request: it is the question whether a
        // tree read of the parent includes this child type, which the subtree get answers.
        let list_governs = matches!(access, Access::List { limit: Some(_) })
            && self.profile.grants.iter().any(|g| {
                matches!(g.verb, Verb::List | Verb::Range)
                    && g.propose == propose
                    && listing
                    && GrantPath::parse(&g.path).is_ok_and(|gp| covers(&gp, &agg, &steps))
            });
        for g in &self.profile.grants {
            if !verbs.contains(&g.verb) || g.propose != propose || (list_governs && g.verb == Verb::Get) {
                continue;
            }
            let Ok(gp) = GrantPath::parse(&g.path) else { continue };
            let ok = grant_matches(g, &gp, access, &agg, &steps, listing);
            if !ok {
                continue;
            }
            if let (Access::List { limit }, Some(m)) = (access, g.limit)
                && limit.is_none_or(|l| l > m)
            {
                over_limit = Some((g, m));
                continue;
            }
            let mut d = Decision::ok(format!("{} {}", g.verb.word(), g.path));
            d.fields = g.fields.clone();
            // The request's type path: the aggregate, then the types under the root.
            let tp = std::iter::once(agg.as_str()).chain(steps[1..].iter().map(|s| s.ty.as_str())).collect::<Vec<_>>().join("/");
            // `except` names a type's field: it holds for every grant of the profile
            // that reaches the type (a listing does not show what a get takes out).
            d.except = self
                .profile
                .grants
                .iter()
                .flat_map(|g| g.except.iter())
                .filter_map(|e| e.rsplit_once('.'))
                .filter(|(p, _)| *p == tp)
                .map(|(_, f)| f.to_string())
                .collect();
            d.except.dedup();
            // A write may give only fields the grant has and no field it takes out.
            if let Access::Update { fields } = access
                && let Some(f) = fields.iter().find(|f| g.fields.as_ref().is_some_and(|gf| !gf.contains(f)) || d.except.contains(f))
            {
                field_refusal = Some(format!("profile {name}: {} {} does not grant changing {f}", g.verb.word(), g.path));
                continue;
            }
            return d;
        }
        if let Some(why) = field_refusal {
            return self.refuse(403, why);
        }
        if let Some((g, m)) = over_limit {
            let mut d = self.refuse(403, format!("profile {name}: {} {} grants at most {m} nodes per call", g.verb.word(), g.path));
            d.limit = Some((format!("{} {}", g.verb.word(), g.path), m as u32));
            return d;
        }
        let what = match access {
            Access::Get => "get",
            Access::List { .. } => "list",
            Access::Watch => "watch",
            Access::Search { .. } => "search",
            Access::Insert => "insert",
            Access::Update { .. } => "update",
            Access::Delete => "delete",
        };
        self.refuse(403, format!("profile {name} does not grant {}{what} {path}", if propose || self.applies { "propose " } else { "" }))
    }

    /// The `fields(...)` of every reading grant (`get`, `list`, `range`, `watch`) that reaches
    /// `path`, whichever of them [`Guard::check`] would serve (`None`: all fields). `except` is
    /// not applied: a decision carries it, for every grant alike.
    pub fn reading_fields(&self, path: &str) -> Vec<Option<&[String]>> {
        let Some((agg, steps)) = data_path(path) else { return vec![] };
        let listing = !steps.last().is_some_and(|s| s.keyed);
        let accesses = [Access::Get, Access::List { limit: None }, Access::Watch];
        let reads = |g: &Grant, gp: &GrantPath| {
            accesses.iter().any(|a| {
                let verb = match a {
                    Access::Get => g.verb == Verb::Get,
                    Access::Watch => g.verb == Verb::Watch,
                    _ => listing && matches!(g.verb, Verb::List | Verb::Range | Verb::Get),
                };
                verb && grant_matches(g, gp, a, &agg, &steps, listing)
            })
        };
        self.profile.grants.iter().filter(|g| !g.propose && GrantPath::parse(&g.path).is_ok_and(|gp| reads(g, &gp))).map(|g| g.fields.as_deref()).collect()
    }

    /// The profile that applies this profile's proposals: its `propose` grants as direct
    /// ones, nothing else changed (rows, masks, scope), never in observe mode.
    pub fn applying(&self) -> Guard {
        let mut p = self.profile.clone();
        p.observe = false;
        p.kind = PrincipalKind::Service;
        p.quota = None;
        p.grants = p
            .grants
            .into_iter()
            .filter(|g| g.propose)
            .map(|mut g| {
                g.propose = false;
                g
            })
            .collect();
        Guard { profile: p, roots: self.roots.clone(), window: Mutex::new((0, 0)), applies: true }
    }

    /// Whether this profile may list, inspect, approve and reject the proposals of the
    /// named profile (`approve proposals of ...`).
    pub fn approves(&self, author_profile: &str) -> bool {
        self.profile.kind != PrincipalKind::Agent && self.profile.approves.iter().any(|a| a == author_profile)
    }

    /// Check an entry through a secondary index (`lookup <index> -> <aggregate>`).
    pub fn lookup(&self, index: &str) -> Decision {
        if let Some(g) = self.profile.grants.iter().find(|g| g.verb == Verb::Lookup && g.path == index && !g.propose) {
            return Decision::ok(format!("lookup {index} -> {}", g.target.as_deref().unwrap_or("?")));
        }
        self.refuse(403, format!("profile {} does not grant lookup {index}", self.profile.name))
    }

    /// Check the consistency of a read: the node's freshness, and whether it is "as of"
    /// an earlier time.
    pub fn consistency(&self, f: Freshness, as_of: bool) -> Decision {
        let c = self.profile.consistency;
        let name = &self.profile.name;
        if as_of && !c.as_of {
            return self.refuse(403, format!("profile {name} does not allow reads as of a time (consistency ..., as_of allowed)"));
        }
        if as_of {
            return Decision::ok("as of a time".into());
        }
        match c.level {
            Level::Strong if !f.leader => self.refuse(503, format!("profile {name} reads with strong consistency; this node is a follower")),
            Level::Follower { max_lag_ms: Some(m) } if !f.leader => match f.lag_ms {
                Some(l) if l <= m => Decision::ok(format!("follower {l} ms behind")),
                Some(l) => self.refuse(503, format!("profile {name} allows {m} ms of lag; this follower is {l} ms behind")),
                None => self.refuse(503, format!("profile {name} allows {m} ms of lag; this follower cannot tell its lag")),
            },
            _ => Decision::ok("consistency".into()),
        }
    }

    /// Check the records a transaction writes, each as (aggregate, root key), distinct
    /// (`spec/schema.md` 6.2): under `txn scope aggregate` one record (403 for a second);
    /// under `txn scope cross` any records the profile may write (each operation checked by
    /// its grants before), of the aggregates `on` names when it names some (403), at most
    /// `max N records` or, without `max`, `default_max` (413). An agent's `cross` covers
    /// proposed writes only, so an agent's direct transaction stays in one record.
    pub fn txn(&self, records: &[(String, String)], default_max: u32) -> Decision {
        let name = &self.profile.name;
        let Some(first) = records.first() else { return Decision::ok("transaction scope".into()) };
        let Some(other) = records.iter().find(|r| *r != first) else { return Decision::ok("transaction scope: one record".into()) };
        let named = |rs: &[&(String, String)]| rs.iter().map(|r| format!("{}/{}", r.0, r.1)).collect::<Vec<_>>();
        if !self.profile.cross_aggregate {
            let mut d = self.refuse(
                403,
                format!("profile {name}: one transaction writes {}/{} and {}/{}; its scope is one aggregate record", first.0, first.1, other.0, other.1),
            );
            d.txn = Some(("aggregate".into(), named(&[first, other])));
            return d;
        }
        if self.profile.kind == PrincipalKind::Agent {
            let mut d = self.refuse(
                403,
                format!(
                    "profile {name}: one transaction writes {}/{} and {}/{}; an agent writes several records in one transaction only through propose",
                    first.0, first.1, other.0, other.1
                ),
            );
            d.txn = Some(("agent".into(), named(&[first, other])));
            return d;
        }
        if !self.profile.txn_on.is_empty()
            && let Some(r) = records.iter().find(|r| !self.profile.txn_on.contains(&r.0))
        {
            let mut d = self.refuse(
                403,
                format!("profile {name}: one transaction writes {}/{}, outside txn scope cross on ({})", r.0, r.1, self.profile.txn_on.join(", ")),
            );
            d.txn = Some(("cross".into(), named(&[r])));
            return d;
        }
        let max = self.profile.txn_max_records.unwrap_or(default_max);
        let count = records.iter().collect::<std::collections::BTreeSet<_>>().len();
        if count > max as usize {
            let bound = if self.profile.txn_max_records.is_some() {
                format!("its bound is txn scope cross max {max} records; a larger `max` in the profile raises it, up to the server's txn_limits.max_records")
            } else {
                format!(
                    "its bound is the server's default of {max} records (txn scope cross without max); raise it with `txn scope cross max N records` in the profile, or with txn_limits.default_records in the server's configuration"
                )
            };
            let mut d = self.refuse(413, format!("profile {name}: one transaction writes more than {max} records; {bound}"));
            d.limit = Some(("txn scope cross".into(), max));
            d.txn = Some(("cross".into(), vec![]));
            return d;
        }
        Decision::ok(format!("transaction scope: {count} records"))
    }

    /// Count a call against the quota at `now_ms`.
    pub fn quota(&self, now_ms: u64) -> Decision {
        let Some(q) = &self.profile.quota else { return Decision::ok("no quota".into()) };
        let span = match q.per.as_str() {
            "s" => 1000,
            "h" => 3_600_000,
            _ => 60_000,
        };
        let mut w = self.window.lock().unwrap();
        if now_ms >= w.0 + span {
            *w = (now_ms - now_ms % span, 0);
        }
        if w.1 >= q.calls {
            drop(w);
            return self.refuse(429, format!("profile {}: quota of {} calls/{} used", self.profile.name, q.calls, q.per));
        }
        w.1 += 1;
        Decision::ok("quota".into())
    }
}

/// The profiles of a schema, found by the principal they are for.
pub struct Profiles {
    pub schema: Schema,
    guards: Vec<std::sync::Arc<Guard>>,
}

impl Profiles {
    pub fn new(schema: Schema) -> Profiles {
        let guards = schema.profiles.iter().map(|p| std::sync::Arc::new(Guard::new(&schema, p.clone()))).collect();
        Profiles { schema, guards }
    }

    /// The profile for a principal: the one declared for it, or one whose identity
    /// binding names it.
    pub fn for_principal(&self, principal: &str) -> Option<std::sync::Arc<Guard>> {
        self.guards.iter().find(|g| g.profile.id == principal || g.profile.identities.iter().any(|i| i.value == principal)).cloned()
    }

    pub fn observing(&self) -> Vec<&str> {
        self.guards.iter().filter(|g| g.profile.observe).map(|g| g.profile.name.as_str()).collect()
    }
}

/// The paths in a refusal's text as a request writes them. The checks name a node as
/// `Customer/Customer=C9/Account=A` (a type and its key at every level, the form grants are
/// matched in); a caller reads and sends `Customer/C9/Account/A`, and `**` is not
/// percent-encoded twice (issue 130).
pub fn readable_paths(why: &str) -> String {
    why.split(' ')
        .map(|tok| {
            let end = tok.trim_end_matches([',', ';', ':', ')', '.']).len();
            let (body, tail) = tok.split_at(end);
            // Only the native aggregates' form (`Agg/Agg=key/...`: the root type repeats the
            // aggregate); a DL/I path (`ORG/DEPT=D1`) is already a path as its callers write it.
            // The listing of an aggregate's roots is `Agg/Agg` here (the aggregate, then the root type
            // listed) and `Agg` in a grant: `does not grant watch Pay`, not `Pay/Pay` (OliviaDB/oliviadb#597).
            if let Some((a, b)) = body.split_once('/')
                && a == b
                && !a.is_empty()
                && !a.contains(['=', '/'])
            {
                return format!("{a}{tail}");
            }
            let mut segs = body.split('/');
            let native = matches!((segs.next(), segs.next().and_then(|x| x.split_once('='))), (Some(a), Some((t, _))) if a == t);
            if !native {
                return tok.to_string();
            }
            let mut out: Vec<String> = vec![];
            for (i, seg) in body.split('/').enumerate() {
                match seg.split_once('=') {
                    Some((ty, key)) if i > 0 && !ty.is_empty() => {
                        let key = unesc(key).unwrap_or_else(|| key.to_string());
                        if i > 1 {
                            out.push(ty.to_string());
                        }
                        out.push(key);
                    }
                    _ => out.push(seg.to_string()),
                }
            }
            format!("{}{tail}", out.join("/"))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod readable_tests {
    use super::readable_paths;

    /// The reason a proposal's hidden operation gives its author is the guard's text with the
    /// path as a request writes it (issue 130): not `Customer/Customer=C9`.
    #[test]
    fn the_listing_of_roots_is_named_as_a_grant_names_it() {
        assert_eq!(readable_paths("profile teller does not grant watch Pay/Pay"), "profile teller does not grant watch Pay");
        assert_eq!(readable_paths("profile t does not grant list Pay/Pay."), "profile t does not grant list Pay.");
        // A path with a key, or another type below, is left to the rules below.
        assert_eq!(readable_paths("does not grant get Pay/Pay=P1/Line"), "does not grant get Pay/P1/Line");
    }

    #[test]
    fn a_proposal_reason_names_the_path_as_requests_write_it() {
        assert_eq!(
            readable_paths("your profile does not grant get Customer/Customer=C9, so the values are not shown"),
            "your profile does not grant get Customer/C9, so the values are not shown"
        );
    }
}
