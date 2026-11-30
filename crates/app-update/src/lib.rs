//! Updates for DeskVNCViewer, read from the project's GitHub Releases.
//!
//! The only network traffic is a GET of the releases list on api.github.com
//! and, when a person asks for it (or switched on automatic installs), the
//! download of one installer and of `SHA256SUMS.txt` from the same release.
//! Nothing about the machine or the person is sent: the request carries a
//! User-Agent naming the app and its version, which GitHub requires.
//!
//! Installing is Windows only, and only for the NSIS (per user `setup.exe`)
//! install, because that is the one install this app can replace in place
//! without asking anyone for rights. An installer is run only when all of
//! these hold:
//!
//! 1. it came from a release that is neither a draft nor a prerelease and is
//!    newer than the running build by semver;
//! 2. its SHA-256 matches the line for its file name in that release's
//!    `SHA256SUMS.txt`;
//! 3. Windows trusts its Authenticode signature, and the signer's subject is
//!    the same as the one on the running `deskvncviewer.exe`, read from that
//!    file when the check runs. No name is written into this code.
//!
//! The checks run when the installer is downloaded and again right before it
//! is started, since it sits in a folder the user can write to in between.
//!
//! macOS and Linux get the check and a link to the release. Homebrew, the
//! deb and rpm, the AppImage and the AUR each have their own way to update,
//! and replacing a signed `.app` or a package owned by the system package
//! manager from inside the app would fight them.

pub mod checksum;
pub mod github;
pub mod install;
pub mod pending;
pub mod release;
pub mod signature;
pub mod version;

/// Where releases come from.
pub const REPO: &str = "psmux/DeskVNC";

/// The releases page, for a person who wants to look for themselves.
pub const RELEASES_PAGE: &str = "https://github.com/psmux/DeskVNC/releases";

/// The checksum file every published release carries.
pub const SUMS_ASSET: &str = "SHA256SUMS.txt";
