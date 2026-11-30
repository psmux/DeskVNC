//! What the GitHub Releases API says, and the choice made from it.

use serde::{Deserialize, Serialize};

use crate::version;

/// One release as `GET /repos/{owner}/{repo}/releases` lists it. Only the
/// fields used here are read; GitHub sends many more, and a cached list from
/// an older build with more fields in it still reads.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub name: Option<String>,
    /// The release page, which carries the notes and the downloads.
    pub html_url: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub published_at: Option<String>,
}

impl Release {
    /// The version without the `v`.
    pub fn version(&self) -> Option<String> {
        version::parse(&self.tag_name).map(|v| v.to_string())
    }
}

/// The newest stable release: not a draft, not marked prerelease, a tag that
/// is a version, and no prerelease part in that version either.
///
/// The list is not trusted to be in order. GitHub sorts by creation date, and
/// a patch release for an older line can be created after a newer one.
pub fn latest_stable(releases: &[Release]) -> Option<&Release> {
    releases
        .iter()
        .filter(|r| !r.draft && !r.prerelease)
        .filter_map(|r| version::parse(&r.tag_name).map(|v| (v, r)))
        .filter(|(v, _)| version::is_stable(v))
        .max_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, r)| r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, draft: bool, prerelease: bool) -> Release {
        Release {
            tag_name: tag.into(),
            name: Some(format!("DeskVNCViewer {tag}")),
            html_url: format!("https://github.com/psmux/DeskVNC/releases/tag/{tag}"),
            draft,
            prerelease,
            published_at: None,
        }
    }

    #[test]
    fn skips_drafts_and_prereleases_and_compares_by_semver() {
        let list = vec![
            release("v0.37.0", true, false),
            release("v0.37.0-rc.1", false, false),
            release("v0.36.99", false, true),
            release("v0.36.9", false, false),
            release("v0.36.10", false, false),
            release("nightly", false, false),
        ];
        assert_eq!(latest_stable(&list).unwrap().tag_name, "v0.36.10");
    }

    #[test]
    fn nothing_stable_means_none() {
        let list = vec![
            release("v1.0.0", true, false),
            release("v1.0.0-beta", false, false),
        ];
        assert_eq!(latest_stable(&list), None);
        assert_eq!(latest_stable(&[]), None);
    }

    #[test]
    fn parses_what_github_sends() {
        let json = r#"[{"url":"x","tag_name":"v0.36.10","name":"DeskVNCViewer v0.36.10",
            "html_url":"https://github.com/psmux/DeskVNC/releases/tag/v0.36.10","draft":false,
            "prerelease":false,"published_at":"2026-11-29T06:40:38Z","author":{"login":"a"},
            "assets":[{"name":"SHA256SUMS.txt","size":3000,"browser_download_url":"https://example.com/s","state":"uploaded"}]}]"#;
        let list: Vec<Release> = serde_json::from_str(json).unwrap();
        let latest = latest_stable(&list).unwrap();
        assert_eq!(latest.version().as_deref(), Some("0.36.10"));
        assert_eq!(
            latest.html_url,
            "https://github.com/psmux/DeskVNC/releases/tag/v0.36.10"
        );
    }
}
