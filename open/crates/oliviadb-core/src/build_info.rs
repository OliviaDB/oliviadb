// SPDX-License-Identifier: Apache-2.0
//! Which build this is: what `--version`, the start lines and `GET /v1/capabilities` say.

/// The release, `-dev` on a build of the next one.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Twelve characters of the commit, `-dirty` when the checkout had changes, or `unknown`.
pub const COMMIT: &str = env!("OLIVIADB_COMMIT");
/// `release` or `debug`.
pub const PROFILE: &str = env!("OLIVIADB_PROFILE");
/// What follows a program's name: `X.Y.Z (commit abc, release build)`.
pub const LINE: &str = concat!(env!("CARGO_PKG_VERSION"), " (commit ", env!("OLIVIADB_COMMIT"), ", ", env!("OLIVIADB_PROFILE"), " build)");

#[cfg(test)]
mod tests {
    #[test]
    fn a_build_of_the_repository_says_its_commit_and_profile() {
        let id = super::COMMIT.strip_suffix("-dirty").unwrap_or(super::COMMIT);
        assert!(id == "unknown" || (id.len() == 12 && id.bytes().all(|b| b.is_ascii_hexdigit())), "{id}");
        assert!(matches!(super::PROFILE, "debug" | "release"), "{}", super::PROFILE);
    }
}
