//! The two kinds of request this crate makes: the releases list from the
//! API, and a release asset from github.com.
//!
//! Unauthenticated, as it has to be with no account in the app. GitHub allows
//! 60 such API requests an hour from one address, and a check once a day
//! with an ETag (a 304 does not count against the limit) stays far below it.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

use crate::release::Release;

const API: &str = "https://api.github.com";
/// Enough to be sure the newest stable release is in the list when a few
/// drafts or prereleases sit on top of it.
const PER_PAGE: u32 = 15;
/// The sums file is a few KB; this is generous and still bounded.
const MAX_TEXT: u64 = 1 << 20;

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum CheckError {
    /// No connection, DNS failed, or it timed out.
    #[error("GitHub could not be reached: {0}")]
    Offline(String),
    /// The hourly allowance for this address is used up.
    #[error("GitHub's rate limit for this network is used up for now")]
    RateLimited { reset_at: Option<u64> },
    #[error("GitHub answered with HTTP {0}")]
    Http(u16),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Io(String),
}

/// The last releases list and the ETag it came with.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Cache {
    pub etag: Option<String>,
    pub releases: Vec<Release>,
}

/// Whether a download URL is one of this project's release assets. The API is
/// trusted over TLS, but nothing else is ever fetched, whatever it says.
pub fn is_release_download_url(url: &str) -> bool {
    let prefix = format!("https://github.com/{}/releases/download/", crate::REPO);
    url.starts_with(&prefix) && !url[prefix.len()..].contains("..")
}

pub struct GitHub {
    http: reqwest::Client,
}

impl GitHub {
    /// `user_agent` names the app and version, which GitHub requires of every
    /// request. Nothing else identifies the machine.
    pub fn new(user_agent: &str) -> Result<Self, CheckError> {
        let http = reqwest::Client::builder()
            .user_agent(user_agent)
            // Generous: on a Windows test machine behind a VPN and Cloudflare
            // WARP, connecting to github.com now and then took more than ten
            // seconds while the same request from PowerShell went through.
            .connect_timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| CheckError::Invalid(e.to_string()))?;
        Ok(Self { http })
    }

    /// The releases list, newest first as GitHub orders it.
    pub async fn releases(&self, cache: Option<&Cache>) -> Result<Cache, CheckError> {
        let url = format!("{API}/repos/{}/releases?per_page={PER_PAGE}", crate::REPO);
        let mut req = self
            .http
            .get(&url)
            .timeout(Duration::from_secs(20))
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(etag) = cache.and_then(|c| c.etag.as_deref()) {
            req = req.header("If-None-Match", etag);
        }
        let resp = req.send().await.map_err(net_error)?;
        let status = resp.status().as_u16();
        if status == 304 {
            if let Some(c) = cache {
                return Ok(c.clone());
            }
        }
        if let Some(e) = limit_error(status, resp.headers()) {
            return Err(e);
        }
        if !(200..300).contains(&status) {
            return Err(CheckError::Http(status));
        }
        let etag = resp
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let body = resp.bytes().await.map_err(net_error)?;
        let releases: Vec<Release> = serde_json::from_slice(&body).map_err(|e| {
            CheckError::Invalid(format!("the releases list could not be read: {e}"))
        })?;
        Ok(Cache { etag, releases })
    }

    /// A small text asset, such as SHA256SUMS.txt.
    pub async fn text(&self, url: &str) -> Result<String, CheckError> {
        if !is_release_download_url(url) {
            return Err(CheckError::Invalid(format!("not a release asset: {url}")));
        }
        let resp = self
            .http
            .get(url)
            .timeout(Duration::from_secs(60))
            .send()
            .await
            .map_err(net_error)?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(CheckError::Http(status));
        }
        if resp.content_length().is_some_and(|n| n > MAX_TEXT) {
            return Err(CheckError::Invalid("the checksum file is too large".into()));
        }
        let body = resp.bytes().await.map_err(net_error)?;
        if body.len() as u64 > MAX_TEXT {
            return Err(CheckError::Invalid("the checksum file is too large".into()));
        }
        String::from_utf8(body.to_vec())
            .map_err(|_| CheckError::Invalid("the checksum file is not text".into()))
    }

    /// Download an asset to `dest`, through `dest.part`, refusing more than
    /// `max_bytes`. The file only takes its real name once it is complete.
    pub async fn download(
        &self,
        url: &str,
        dest: &Path,
        max_bytes: u64,
        mut progress: impl FnMut(u64, Option<u64>),
    ) -> Result<u64, CheckError> {
        if !is_release_download_url(url) {
            return Err(CheckError::Invalid(format!("not a release asset: {url}")));
        }
        let mut resp = self
            .http
            .get(url)
            .timeout(Duration::from_secs(30 * 60))
            .send()
            .await
            .map_err(net_error)?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(CheckError::Http(status));
        }
        let total = resp.content_length();
        if total.is_some_and(|n| n > max_bytes) {
            return Err(CheckError::Invalid(
                "the installer is larger than any release has been".into(),
            ));
        }
        if let Some(dir) = dest.parent() {
            tokio::fs::create_dir_all(dir).await.map_err(io_error)?;
        }
        let part = dest.with_extension("part");
        let mut file = tokio::fs::File::create(&part).await.map_err(io_error)?;
        let mut got: u64 = 0;
        let result: Result<(), CheckError> = async {
            while let Some(chunk) = resp.chunk().await.map_err(net_error)? {
                got += chunk.len() as u64;
                if got > max_bytes {
                    return Err(CheckError::Invalid(
                        "the installer is larger than any release has been".into(),
                    ));
                }
                file.write_all(&chunk).await.map_err(io_error)?;
                progress(got, total);
            }
            file.flush().await.map_err(io_error)?;
            Ok(())
        }
        .await;
        drop(file);
        if let Err(e) = result {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(e);
        }
        if total.is_some_and(|n| n != got) {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(CheckError::Offline("the download ended early".into()));
        }
        let _ = tokio::fs::remove_file(dest).await;
        tokio::fs::rename(&part, dest).await.map_err(io_error)?;
        Ok(got)
    }
}

fn net_error(e: reqwest::Error) -> CheckError {
    // reqwest's own message is only the outer layer ("error sending request
    // for url"); the reason (DNS, refused, a certificate) is in the sources.
    let mut text = e.to_string();
    let mut source = std::error::Error::source(&e);
    while let Some(s) = source {
        text.push_str(": ");
        text.push_str(&s.to_string());
        source = s.source();
    }
    if e.is_connect() || e.is_timeout() || e.is_request() || e.is_body() {
        CheckError::Offline(text)
    } else {
        CheckError::Invalid(text)
    }
}

fn io_error(e: std::io::Error) -> CheckError {
    CheckError::Io(e.to_string())
}

/// 403 and 429 mean the rate limit when GitHub says no requests remain, or
/// says how long to wait.
pub fn limit_error(status: u16, headers: &reqwest::header::HeaderMap) -> Option<CheckError> {
    if status != 403 && status != 429 {
        return None;
    }
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
    };
    let remaining_zero = header("x-ratelimit-remaining") == Some("0");
    let retry_after = header("retry-after").is_some();
    if !(remaining_zero || retry_after || status == 429) {
        return None;
    }
    let reset_at = header("x-ratelimit-reset").and_then(|v| v.parse().ok());
    Some(CheckError::RateLimited { reset_at })
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue};

    #[test]
    fn only_this_projects_release_assets_are_fetched() {
        assert!(is_release_download_url(
            "https://github.com/psmux/DeskVNC/releases/download/v0.36.10/DeskVNCViewer_0.36.10_x64-setup.exe"
        ));
        assert!(!is_release_download_url(
            "http://github.com/psmux/DeskVNC/releases/download/v1/x.exe"
        ));
        assert!(!is_release_download_url(
            "https://github.com/someone/DeskVNC/releases/download/v1/x.exe"
        ));
        assert!(!is_release_download_url(
            "https://example.com/psmux/DeskVNC/releases/download/v1/x.exe"
        ));
        assert!(!is_release_download_url(
            "https://github.com/psmux/DeskVNC/releases/download/../../x.exe"
        ));
        assert!(!is_release_download_url(
            "https://github.com.example.com/psmux/DeskVNC/releases/download/v1/x"
        ));
    }

    #[test]
    fn tells_the_rate_limit_from_other_refusals() {
        let mut h = HeaderMap::new();
        h.insert("x-ratelimit-remaining", HeaderValue::from_static("0"));
        h.insert("x-ratelimit-reset", HeaderValue::from_static("1764400000"));
        assert_eq!(
            limit_error(403, &h),
            Some(CheckError::RateLimited {
                reset_at: Some(1764400000)
            })
        );
        assert_eq!(
            limit_error(429, &HeaderMap::new()),
            Some(CheckError::RateLimited { reset_at: None })
        );

        let mut h = HeaderMap::new();
        h.insert("x-ratelimit-remaining", HeaderValue::from_static("42"));
        assert_eq!(
            limit_error(403, &h),
            None,
            "a 403 with requests left is some other refusal"
        );
        assert_eq!(limit_error(404, &HeaderMap::new()), None);
        assert_eq!(limit_error(200, &HeaderMap::new()), None);
    }
}
