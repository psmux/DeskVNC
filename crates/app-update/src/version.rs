//! Release versions, compared by semver.
//!
//! Tags are `v0.36.10`. Comparing them as strings puts 0.36.9 after 0.36.10,
//! which is the mistake this module exists to avoid.

use semver::Version;

/// The version a tag or a version string means, or None when it is not one.
///
/// A leading `v` is accepted, and so is surrounding space. Anything else that
/// semver refuses is refused here too, so a tag like `nightly` is skipped
/// rather than guessed at.
pub fn parse(tag: &str) -> Option<Version> {
    let t = tag.trim();
    let t = t
        .strip_prefix('v')
        .or_else(|| t.strip_prefix('V'))
        .unwrap_or(t);
    Version::parse(t).ok()
}

/// A stable version: no `-rc.1` or similar after it.
pub fn is_stable(v: &Version) -> bool {
    v.pre.is_empty()
}

/// Whether `candidate` is newer than `current`.
///
/// Both have to parse. An unparseable running version (a hand build stamped
/// oddly) never sees an update offered, which is the safe way round.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse(candidate), parse(current)) {
        (Some(c), Some(r)) => c > r,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_parts_compare_as_numbers() {
        assert!(is_newer("v0.36.10", "0.36.9"));
        assert!(!is_newer("v0.36.9", "0.36.10"));
        assert!(is_newer("0.37.0", "0.36.99"));
        assert!(is_newer("1.0.0", "0.99.99"));
    }

    #[test]
    fn the_same_version_is_not_newer() {
        assert!(!is_newer("v0.36.10", "0.36.10"));
        assert!(!is_newer(" v0.36.10 ", "v0.36.10"));
    }

    #[test]
    fn a_prerelease_sorts_before_its_release() {
        assert!(!is_newer("0.37.0-rc.1", "0.37.0"));
        assert!(is_newer("0.37.0", "0.37.0-rc.1"));
        assert!(!is_stable(&parse("0.37.0-rc.1").unwrap()));
        assert!(is_stable(&parse("v0.37.0").unwrap()));
    }

    #[test]
    fn tags_that_are_not_versions_are_refused() {
        assert_eq!(parse("nightly"), None);
        assert_eq!(parse("v0.36"), None);
        assert_eq!(parse(""), None);
        assert!(!is_newer("nightly", "0.1.0"));
        assert!(!is_newer("v9.9.9", "not a version"));
    }
}
