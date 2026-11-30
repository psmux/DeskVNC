//! What the GitHub Releases API says, and the choices made from it.

use serde::{Deserialize, Serialize};

use crate::version;

/// One release as `GET /repos/{owner}/{repo}/releases` lists it. Only the
/// fields used here are read; GitHub sends many more.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub name: Option<String>,
    /// The release page, which carries the notes.
    pub html_url: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

impl Release {
    /// The version without the `v`, as the asset names spell it.
    pub fn version(&self) -> Option<String> {
        version::parse(&self.tag_name).map(|v| v.to_string())
    }

    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.name == name)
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

/// The architecture word in the Windows installer's name.
pub fn windows_arch_word(target_arch: &str) -> Option<&'static str> {
    match target_arch {
        "x86_64" => Some("x64"),
        "aarch64" => Some("arm64"),
        _ => None,
    }
}

/// The name the release workflow gives the NSIS installer:
/// `DeskVNCViewer_0.36.10_x64-setup.exe`.
pub fn windows_installer_name(version: &str, target_arch: &str) -> Option<String> {
    windows_arch_word(target_arch).map(|arch| format!("DeskVNCViewer_{version}_{arch}-setup.exe"))
}

/// The NSIS installer for this machine in a release, matched by its exact
/// name. A near miss (the `.msi`, another architecture, another version) is
/// never picked: running the wrong installer is worse than running none.
pub fn windows_installer<'a>(release: &'a Release, target_arch: &str) -> Option<&'a Asset> {
    let version = release.version()?;
    let name = windows_installer_name(&version, target_arch)?;
    release.asset(&name)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn release(tag: &str, draft: bool, prerelease: bool, assets: &[&str]) -> Release {
        Release {
            tag_name: tag.into(),
            name: Some(format!("DeskVNCViewer {tag}")),
            html_url: format!("https://github.com/psmux/DeskVNC/releases/tag/{tag}"),
            draft,
            prerelease,
            published_at: None,
            assets: assets
                .iter()
                .map(|n| Asset {
                    name: (*n).into(),
                    browser_download_url: format!("https://example.com/{n}"),
                    size: 10,
                })
                .collect(),
        }
    }

    #[test]
    fn skips_drafts_and_prereleases_and_compares_by_semver() {
        let list = vec![
            release("v0.37.0", true, false, &[]),
            release("v0.37.0-rc.1", false, false, &[]),
            release("v0.36.99", false, true, &[]),
            release("v0.36.9", false, false, &[]),
            release("v0.36.10", false, false, &[]),
            release("nightly", false, false, &[]),
        ];
        assert_eq!(latest_stable(&list).unwrap().tag_name, "v0.36.10");
    }

    #[test]
    fn nothing_stable_means_none() {
        let list = vec![
            release("v1.0.0", true, false, &[]),
            release("v1.0.0-beta", false, false, &[]),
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
        assert_eq!(list[0].assets[0].size, 3000);
        assert_eq!(
            latest_stable(&list).unwrap().version().as_deref(),
            Some("0.36.10")
        );
    }

    #[test]
    fn picks_the_setup_exe_for_this_architecture_only() {
        let r = release(
            "v0.36.10",
            false,
            false,
            &[
                "DeskVNCViewer_0.36.10_x64_en-US.msi",
                "DeskVNCViewer_0.36.10_arm64-setup.exe",
                "DeskVNCViewer_0.36.10_x64-setup.exe",
                "DeskVNCViewer_0.36.9_x64-setup.exe",
                "SHA256SUMS.txt",
            ],
        );
        assert_eq!(
            windows_installer(&r, "x86_64").unwrap().name,
            "DeskVNCViewer_0.36.10_x64-setup.exe"
        );
        assert_eq!(
            windows_installer(&r, "aarch64").unwrap().name,
            "DeskVNCViewer_0.36.10_arm64-setup.exe"
        );
        assert_eq!(windows_installer(&r, "x86"), None);
    }

    #[test]
    fn a_release_without_the_installer_has_none() {
        let r = release(
            "v0.36.10",
            false,
            false,
            &["DeskVNCViewer_0.36.10_x64_en-US.msi", "SHA256SUMS.txt"],
        );
        assert_eq!(windows_installer(&r, "x86_64"), None);
        // An installer named for another version is not this release's.
        let r = release(
            "v0.36.10",
            false,
            false,
            &["DeskVNCViewer_0.36.1_x64-setup.exe"],
        );
        assert_eq!(windows_installer(&r, "x86_64"), None);
    }
}
