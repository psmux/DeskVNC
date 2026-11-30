//! The one request this crate makes: the releases list from the API.
//!
//! Unauthenticated, as it has to be with no account in the app. GitHub allows
//! 60 such API requests an hour from one address, and a check once a day
//! with an ETag (a 304 does not count against the limit) stays far below it.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::release::Release;

const API: &str = "https://api.github.com";
/// Enough to be sure the newest stable release is in the list when a few
/// drafts or prereleases sit on top of it.
const PER_PAGE: u32 = 15;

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
}

/// The last releases list and the ETag it came with.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Cache {
    pub etag: Option<String>,
    pub releases: Vec<Release>,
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
