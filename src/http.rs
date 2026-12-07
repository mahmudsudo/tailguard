//! HTTP helper: retry on 429 / 5xx / transient network errors with backoff.

use anyhow::Result;
use reqwest::{RequestBuilder, Response, StatusCode};
use std::time::Duration;

pub const MAX_ATTEMPTS: u32 = 4;

/// Delay before retry number `attempt` (0-based). A server-provided
/// `Retry-After` wins, but is capped so a bad header can't stall us.
pub fn backoff_delay(attempt: u32, retry_after_secs: Option<u64>) -> Duration {
    if let Some(s) = retry_after_secs {
        return Duration::from_secs(s.min(30));
    }
    Duration::from_millis(500u64 << attempt.min(5)).min(Duration::from_secs(8))
}

pub fn is_retryable(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

/// Sends the request built by `build`, retrying where it makes sense.
/// The final response is returned even if it is an error status.
pub async fn send_with_retry(build: impl Fn() -> RequestBuilder) -> Result<Response> {
    let mut attempt = 0;
    loop {
        match build().send().await {
            Ok(resp) if is_retryable(resp.status()) && attempt + 1 < MAX_ATTEMPTS => {
                let retry_after = resp
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse().ok());
                tokio::time::sleep(backoff_delay(attempt, retry_after)).await;
            }
            Ok(resp) => return Ok(resp),
            Err(e) if attempt + 1 < MAX_ATTEMPTS && (e.is_timeout() || e.is_connect()) => {
                tokio::time::sleep(backoff_delay(attempt, None)).await;
            }
            Err(e) => return Err(e.without_url().into()),
        }
        attempt += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff_delay(0, None), Duration::from_millis(500));
        assert_eq!(backoff_delay(1, None), Duration::from_secs(1));
        assert_eq!(backoff_delay(2, None), Duration::from_secs(2));
        assert_eq!(backoff_delay(10, None), Duration::from_secs(8));
    }

    #[test]
    fn retry_after_is_honoured_but_capped() {
        assert_eq!(backoff_delay(0, Some(3)), Duration::from_secs(3));
        assert_eq!(backoff_delay(0, Some(9999)), Duration::from_secs(30));
    }

    #[test]
    fn only_429_and_5xx_retry() {
        assert!(is_retryable(StatusCode::TOO_MANY_REQUESTS));
        assert!(is_retryable(StatusCode::BAD_GATEWAY));
        assert!(!is_retryable(StatusCode::NOT_FOUND));
        assert!(!is_retryable(StatusCode::OK));
    }
}
