use std::time::Duration;

use reqwest::blocking::{Client, ClientBuilder};
use reqwest::header::{
    ACCEPT, ACCEPT_ENCODING, ACCEPT_LANGUAGE, HeaderMap, HeaderName, HeaderValue,
};

use crate::error::AppResult;

const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
     (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const ACCEPT_HTML: &str =
    "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8";
const CHROME_CLIENT_HINTS: &str = "\"Chromium\";v=\"131\", \"Not_A Brand\";v=\"24\"";

fn browser_builder(navigation: bool) -> ClientBuilder {
    Client::builder()
        .user_agent(BROWSER_USER_AGENT)
        .default_headers(browser_headers(navigation))
}

fn browser_headers(navigation: bool) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static(ACCEPT_HTML));
    headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_static("en-US,en;q=0.9"));
    if navigation {
        // Vendor download pages sit behind bot protection (notably Akamai in
        // front of intel.com) that rejects clients missing browser navigation
        // headers or a compression offer.
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
        headers.insert(
            HeaderName::from_static("upgrade-insecure-requests"),
            HeaderValue::from_static("1"),
        );
        headers.insert(
            HeaderName::from_static("sec-fetch-dest"),
            HeaderValue::from_static("document"),
        );
        headers.insert(
            HeaderName::from_static("sec-fetch-mode"),
            HeaderValue::from_static("navigate"),
        );
        headers.insert(
            HeaderName::from_static("sec-fetch-site"),
            HeaderValue::from_static("none"),
        );
        headers.insert(
            HeaderName::from_static("sec-fetch-user"),
            HeaderValue::from_static("?1"),
        );
        headers.insert(
            HeaderName::from_static("sec-ch-ua"),
            HeaderValue::from_static(CHROME_CLIENT_HINTS),
        );
        headers.insert(
            HeaderName::from_static("sec-ch-ua-mobile"),
            HeaderValue::from_static("?0"),
        );
        headers.insert(
            HeaderName::from_static("sec-ch-ua-platform"),
            HeaderValue::from_static("\"Windows\""),
        );
    }
    headers
}

pub fn make_api_client() -> AppResult<Client> {
    Ok(browser_builder(true)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(45))
        .build()?)
}

/// Client for large downloads: no overall timeout, only a connect timeout.
pub fn make_download_client() -> AppResult<Client> {
    Ok(browser_builder(false)
        .connect_timeout(Duration::from_secs(20))
        .build()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_headers_satisfy_bot_protection() {
        let navigation = browser_headers(true);
        assert_eq!(
            navigation
                .get(ACCEPT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("gzip")
        );
        assert_eq!(
            navigation
                .get("sec-fetch-mode")
                .and_then(|v| v.to_str().ok()),
            Some("navigate")
        );
        assert_eq!(
            navigation
                .get("upgrade-insecure-requests")
                .and_then(|v| v.to_str().ok()),
            Some("1")
        );
        let download = browser_headers(false);
        assert!(download.get(ACCEPT_ENCODING).is_none());
        assert!(download.get("sec-fetch-mode").is_none());
    }
}
