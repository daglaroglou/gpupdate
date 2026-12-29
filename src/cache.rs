use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::blocking::Client;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

use crate::error::{AppError, AppResult};

const RETRY_ATTEMPTS: usize = 3;

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn key_for(url: &str) -> String {
    let digest = Sha256::digest(url.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub fn cache_file_for(dir: &Path, url: &str) -> PathBuf {
    dir.join(format!("{}.cache", key_for(url)))
}

fn read_entry(path: &Path) -> Option<(u64, String)> {
    let content = fs::read_to_string(path).ok()?;
    let (timestamp, body) = content.split_once('\n')?;
    let timestamp = timestamp.trim().parse::<u64>().ok()?;
    Some((timestamp, body.to_string()))
}

fn read_fresh(dir: &Path, url: &str, ttl_secs: u64, now: u64) -> Option<String> {
    if ttl_secs == 0 {
        return None;
    }
    let (timestamp, body) = read_entry(&cache_file_for(dir, url))?;
    if now.saturating_sub(timestamp) < ttl_secs {
        Some(body)
    } else {
        None
    }
}

fn read_stale(dir: &Path, url: &str) -> Option<String> {
    read_entry(&cache_file_for(dir, url)).map(|(_, body)| body)
}

fn write_entry(dir: &Path, url: &str, body: &str, now: u64) {
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let path = cache_file_for(dir, url);
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let content = format!("{now}\n{body}");
    if fs::write(&tmp, content).is_ok() && fs::rename(&tmp, &path).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

fn fetch_with_retry(client: &Client, url: &str) -> AppResult<String> {
    let mut last_error: Option<String> = None;
    for attempt in 0..RETRY_ATTEMPTS {
        match client.get(url).send() {
            Ok(response) => {
                let status = response.status();
                if status.is_success() {
                    return Ok(response.text()?);
                }
                let retryable = status.is_server_error() || status.as_u16() == 429;
                last_error = Some(format!("HTTP {status} for {url}"));
                if !retryable || attempt + 1 == RETRY_ATTEMPTS {
                    return Err(AppError::msg(format!("HTTP {} for {url}", status.as_u16())));
                }
            }
            Err(err) => {
                let retryable = err.is_timeout() || err.is_connect() || err.is_request();
                last_error = Some(err.to_string());
                if !retryable || attempt + 1 == RETRY_ATTEMPTS {
                    return Err(err.into());
                }
            }
        }
        thread::sleep(Duration::from_millis(200 * (1 << attempt)));
    }
    Err(AppError::msg(
        last_error.unwrap_or_else(|| format!("Request failed for {url}")),
    ))
}

fn get_text_cached(
    client: &Client,
    url: &str,
    dir: &Path,
    ttl_secs: u64,
    now: u64,
) -> AppResult<String> {
    if let Some(fresh) = read_fresh(dir, url, ttl_secs, now) {
        return Ok(fresh);
    }
    match fetch_with_retry(client, url) {
        Ok(body) => {
            write_entry(dir, url, &body, now);
            Ok(body)
        }
        Err(err) => match read_stale(dir, url) {
            Some(stale) => Ok(stale),
            None => Err(err),
        },
    }
}

/// Fetch a URL as text, using the on-disk TTL cache when enabled and falling
/// back to stale cached data if the network request fails.
pub fn get_text(client: &Client, url: &str) -> AppResult<String> {
    let ttl = crate::config::get().cache_ttl_secs;
    get_text_cached(client, url, &crate::config::cache_dir(), ttl, now_unix())
}

/// Fetch a URL and deserialize its JSON body using the same cache rules.
pub fn get_json<T: DeserializeOwned>(client: &Client, url: &str) -> AppResult<T> {
    let text = get_text(client, url)?;
    Ok(serde_json::from_str(&text)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp_cache(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "gpupdate-cache-test-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    fn serve_once(
        payload: &'static str,
        hits: Arc<AtomicUsize>,
    ) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                hits.fetch_add(1, Ordering::SeqCst);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (format!("http://{addr}/page"), handle)
    }

    #[test]
    fn caches_responses_within_ttl() {
        let dir = temp_cache("fresh");
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, server) = serve_once("cached-body", hits.clone());
        let client = Client::builder().build().unwrap();

        let first = get_text_cached(&client, &url, &dir, 300, 1_000).unwrap();
        server.join().unwrap();
        assert_eq!(first, "cached-body");
        // No server is listening anymore, so a second network request would fail.
        let second = get_text_cached(&client, &url, &dir, 300, 1_100).unwrap();
        assert_eq!(second, "cached-body");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn falls_back_to_stale_cache_on_error() {
        let dir = temp_cache("stale");
        let hits = Arc::new(AtomicUsize::new(0));
        let (url, server) = serve_once("stale-body", hits);
        let client = Client::builder()
            .timeout(Duration::from_millis(500))
            .build()
            .unwrap();
        get_text_cached(&client, &url, &dir, 0, 1_000).unwrap();
        server.join().unwrap();
        let body = get_text_cached(&client, &url, &dir, 60, 5_000).unwrap();
        assert_eq!(body, "stale-body");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_file_names_are_deterministic() {
        let dir = Path::new("/tmp/cache");
        assert_eq!(
            cache_file_for(dir, "https://a"),
            cache_file_for(dir, "https://a")
        );
        assert_ne!(
            cache_file_for(dir, "https://a"),
            cache_file_for(dir, "https://b")
        );
    }
}
