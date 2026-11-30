//! Update checks for DeskVNCViewer, read from the project's GitHub Releases.
//!
//! The only network traffic is a GET of the releases list on api.github.com.
//! Nothing about the machine or the person is sent: the request carries a
//! User-Agent naming the app and its version, which GitHub requires.
//!
//! Nothing is downloaded or installed. When a newer stable release is out,
//! the app says so and links to its page on GitHub, where people download it
//! the way they installed it.

pub mod github;
pub mod release;
pub mod version;

/// Where releases come from.
pub const REPO: &str = "psmux/DeskVNC";

/// The releases page, for a person who wants to look for themselves.
pub const RELEASES_PAGE: &str = "https://github.com/psmux/DeskVNC/releases";

/// Whether `url` is a page of this project's releases on GitHub. The app
/// opens nothing else from an update check, whatever the API sent.
pub fn is_release_page(url: &str) -> bool {
    if url == RELEASES_PAGE {
        return true;
    }
    url.strip_prefix(RELEASES_PAGE)
        .and_then(|rest| rest.strip_prefix("/tag/"))
        .is_some_and(|tag| {
            !tag.is_empty()
                && !tag.starts_with('.')
                && tag
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_projects_release_pages_are_opened() {
        assert!(is_release_page("https://github.com/psmux/DeskVNC/releases"));
        assert!(is_release_page(
            "https://github.com/psmux/DeskVNC/releases/tag/v0.36.10"
        ));
        assert!(!is_release_page(
            "https://github.com/psmux/DeskVNC/releases/tag/"
        ));
        assert!(!is_release_page(
            "https://github.com/psmux/DeskVNC/releases/tag/../../x"
        ));
        assert!(!is_release_page(
            "https://github.com/someone/DeskVNC/releases/tag/v1"
        ));
        assert!(!is_release_page(
            "http://github.com/psmux/DeskVNC/releases"
        ));
        assert!(!is_release_page(
            "https://github.com/psmux/DeskVNC/releases.example.com/tag/v1"
        ));
        assert!(!is_release_page("file:///etc/passwd"));
    }
}
