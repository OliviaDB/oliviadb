// SPDX-License-Identifier: Apache-2.0
//! Deliberate faults for measuring how well DL/I conformance suites detect deviations
//! (`docs/conformance-mutation.md`).
//!
//! Fault injection is compiled in only when the opt-in `conformance-mutation` Cargo feature
//! is enabled; default and release builds compile `active` to `false` so no fault code or
//! environment check is included. When the feature is enabled, a fault activates only when
//! the [`ENV`] environment variable names its identifier.

/// Environment variable selecting a single planted fault when the `conformance-mutation`
/// Cargo feature is enabled.
pub const ENV: &str = "OLIVIADB_DLI_MUTATION";

/// Planted DL/I engine faults, grouped into six classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mutation {
    /// Swap `FIRST` and `LAST` placement for unsequenced and non-unique twins on `ISRT`
    /// (System Utilities, "SEGM statement parameter description").
    TwinOrderFirstLast,
    /// Under `HERE`, insert after the positioned twin instead of before it
    /// (System Utilities, "SEGM statement parameter description").
    TwinOrderHereAfter,
    /// Under `HERE` without a positioned twin, insert at the end instead of the front
    /// (System Utilities, "SEGM statement parameter description").
    TwinOrderHereUnpositionedLast,
    /// Let `GNP` cross one segment past the established parent before ending not-found
    /// (Application Programming APIs, "GNP/GHNP call").
    GnpBoundaryLeakOne,
    /// Allow a qualified `GNP` whose target is at the parent's own level instead of refusing
    /// it (Application Programming APIs, "GNP/GHNP call").
    GnpBoundaryLevelEq,
    /// Move the established parent onto the segment a `GNP` returns
    /// (Application Programming APIs, "GNP/GHNP call").
    GnpOverwritesParentage,
    /// Return `GE` instead of `GB` when `GN` reaches end of database
    /// (Messages and Codes, "DL/I status codes").
    StatusGbAsGe,
    /// Return `GB` instead of `GE` when a qualified `GN` finds no matching segment
    /// (Messages and Codes, "DL/I status codes").
    StatusGeAsGb,
    /// Return blank instead of `II` on a non-load duplicate unique-key `ISRT`
    /// (Messages and Codes, "DL/I status codes").
    StatusIiAsOk,
    /// Return blank instead of `GA` or `GK` on an unqualified `GN`/`GNP` level or type move
    /// (Messages and Codes, "DL/I status codes").
    StatusGaGkAsOk,
    /// Skip writing the PCB key feedback area on a successful `GU`/`GN`/`GNP`
    /// (Application Programming, "Specifying the DB PCB mask").
    KfbSkipGet,
    /// Skip writing the PCB key feedback area on a successful `ISRT`
    /// (Application Programming, "Specifying the DB PCB mask").
    KfbSkipIsrt,
    /// Skip writing the PCB key feedback area on a not-found call with a satisfied ancestor
    /// (Application Programming, "Specifying the DB PCB mask").
    KfbSkipGe,
    /// Leave position unchanged after an unsuccessful qualified `GN` instead of advancing it
    /// (Application Programming, "Position after an unsuccessful retrieval or ISRT call").
    PosAfterGnGeUnchanged,
    /// Advance position to the end of the parent after an unexamined `GNP` miss
    /// (Application Programming, "Position after an unsuccessful retrieval or ISRT call").
    PosAfterGnpGeToEnd,
    /// Leave position unchanged after a duplicate `ISRT` instead of before the duplicate
    /// (Messages and Codes, "DL/I status codes").
    PosAfterIiUnchanged,
    /// Allow `REPL` to proceed when the sequence key field in the I/O area was modified
    /// (Messages and Codes, "DL/I status codes").
    ReplAllowKeyChange,
    /// Drop the get-hold state after a successful `REPL` instead of keeping the segment held
    /// (Messages and Codes, "DL/I status codes").
    ReplDropHold,
    /// Allow `DLET` to proceed when the sequence key field in the I/O area was modified
    /// (Messages and Codes, "DL/I status codes").
    DletAllowKeyChange,
}

impl Mutation {
    /// Every planted fault in stable order.
    pub const ALL: &'static [Mutation] = &[
        Mutation::TwinOrderFirstLast,
        Mutation::TwinOrderHereAfter,
        Mutation::TwinOrderHereUnpositionedLast,
        Mutation::GnpBoundaryLeakOne,
        Mutation::GnpBoundaryLevelEq,
        Mutation::GnpOverwritesParentage,
        Mutation::StatusGbAsGe,
        Mutation::StatusGeAsGb,
        Mutation::StatusIiAsOk,
        Mutation::StatusGaGkAsOk,
        Mutation::KfbSkipGet,
        Mutation::KfbSkipIsrt,
        Mutation::KfbSkipGe,
        Mutation::PosAfterGnGeUnchanged,
        Mutation::PosAfterGnpGeToEnd,
        Mutation::PosAfterIiUnchanged,
        Mutation::ReplAllowKeyChange,
        Mutation::ReplDropHold,
        Mutation::DletAllowKeyChange,
    ];

    /// Fault identifier used in [`ENV`] and ratchet files.
    pub const fn id(self) -> &'static str {
        match self {
            Mutation::TwinOrderFirstLast => "twin-order-first-last",
            Mutation::TwinOrderHereAfter => "twin-order-here-after",
            Mutation::TwinOrderHereUnpositionedLast => "twin-order-here-unpositioned-last",
            Mutation::GnpBoundaryLeakOne => "gnp-boundary-leak-one",
            Mutation::GnpBoundaryLevelEq => "gnp-boundary-level-eq",
            Mutation::GnpOverwritesParentage => "gnp-overwrites-parentage",
            Mutation::StatusGbAsGe => "status-gb-as-ge",
            Mutation::StatusGeAsGb => "status-ge-as-gb",
            Mutation::StatusIiAsOk => "status-ii-as-ok",
            Mutation::StatusGaGkAsOk => "status-ga-gk-as-ok",
            Mutation::KfbSkipGet => "kfb-skip-get",
            Mutation::KfbSkipIsrt => "kfb-skip-isrt",
            Mutation::KfbSkipGe => "kfb-skip-ge",
            Mutation::PosAfterGnGeUnchanged => "pos-after-gn-ge-unchanged",
            Mutation::PosAfterGnpGeToEnd => "pos-after-gnp-ge-to-end",
            Mutation::PosAfterIiUnchanged => "pos-after-ii-unchanged",
            Mutation::ReplAllowKeyChange => "repl-allow-key-change",
            Mutation::ReplDropHold => "repl-drop-hold",
            Mutation::DletAllowKeyChange => "dlet-allow-key-change",
        }
    }

    /// Fault class name.
    pub const fn class(self) -> &'static str {
        match self {
            Mutation::TwinOrderFirstLast | Mutation::TwinOrderHereAfter | Mutation::TwinOrderHereUnpositionedLast => "twin-order",
            Mutation::GnpBoundaryLeakOne | Mutation::GnpBoundaryLevelEq | Mutation::GnpOverwritesParentage => "gnp-parentage",
            Mutation::StatusGbAsGe | Mutation::StatusGeAsGb | Mutation::StatusIiAsOk | Mutation::StatusGaGkAsOk => "status-code",
            Mutation::KfbSkipGet | Mutation::KfbSkipIsrt | Mutation::KfbSkipGe => "kfb-update",
            Mutation::PosAfterGnGeUnchanged | Mutation::PosAfterGnpGeToEnd | Mutation::PosAfterIiUnchanged => "unsuccessful-pos",
            Mutation::ReplAllowKeyChange | Mutation::ReplDropHold | Mutation::DletAllowKeyChange => "hold-and-update",
        }
    }

    /// Parse a fault identifier.
    pub fn parse(s: &str) -> Option<Mutation> {
        Self::ALL.iter().copied().find(|m| m.id() == s)
    }
}

#[cfg(feature = "conformance-mutation")]
fn selected() -> Option<Mutation> {
    static ACTIVE: std::sync::OnceLock<Option<Mutation>> = std::sync::OnceLock::new();
    *ACTIVE.get_or_init(|| {
        let raw = std::env::var(ENV).ok()?;
        let name = raw.trim();
        if name.is_empty() {
            return None;
        }
        match Mutation::parse(name) {
            Some(m) => Some(m),
            None => {
                let known: Vec<&str> = Mutation::ALL.iter().map(|m| m.id()).collect();
                panic!("unknown {ENV}={name:?}; expected one of: {}", known.join(", "));
            }
        }
    })
}

/// Whether planted fault `m` is active in this process. Always `false` unless compiled with
/// the `conformance-mutation` feature and selected via [`ENV`].
#[inline(always)]
pub(crate) fn active(m: Mutation) -> bool {
    #[cfg(feature = "conformance-mutation")]
    {
        selected() == Some(m)
    }
    #[cfg(not(feature = "conformance-mutation"))]
    {
        let _ = m;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn ids_are_unique_and_round_trip() {
        let mut seen = HashSet::new();
        for &m in Mutation::ALL {
            assert!(seen.insert(m.id()), "duplicate mutation id {}", m.id());
            assert_eq!(Mutation::parse(m.id()), Some(m));
            assert!(!m.class().is_empty());
        }
        assert_eq!(Mutation::parse("does-not-exist"), None);
    }

    #[cfg(not(feature = "conformance-mutation"))]
    #[test]
    fn disabled_without_feature() {
        for &m in Mutation::ALL {
            assert!(!active(m), "{} must be inactive without conformance-mutation", m.id());
        }
    }
}
