use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

use reqwest::blocking::Client;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::Palette;
use crate::error::{AppError, AppResult};
use crate::updater::download_file;
use crate::version::NumericVersion;

const RELEASE_API_URL: &str = "https://api.github.com/repos/daglaroglou/gpupdate/releases/latest";
const CHECKSUM_ASSET_NAME: &str = "SHA256SUMS.txt";
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Environment variable set on the re-launched process so a freshly updated
/// binary does not immediately try to update itself again.
pub const SELF_UPDATED_ENV: &str = "GPUPDATE_SELF_UPDATED";
/// Environment variable that disables the startup update check.
pub const DISABLE_SELF_UPDATE_ENV: &str = "GPUPDATE_NO_SELF_UPDATE";

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
const WINDOWS_ASSET: &str = "gpupdate-windows-x86_64.exe";
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const LINUX_ASSET: &str = "gpupdate-linux-x86_64";

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Deserialize)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
}

/// Name of the GitHub release asset for the current platform.
pub fn platform_asset_name() -> Option<&'static str> {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        Some(WINDOWS_ASSET)
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        Some(LINUX_ASSET)
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64")
    )))]
    {
        None
    }
}

/// Parse a release tag such as `v0.3.0` into a comparable version.
fn version_from_tag(tag: &str) -> Option<NumericVersion> {
    let trimmed = tag.trim();
    let trimmed = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    NumericVersion::parse(trimmed)
}

/// Find the expected SHA-256 hex digest for `file_name` in a `sha256sum`
/// formatted checksum file.
fn checksum_for(checksums: &str, file_name: &str) -> Option<String> {
    for line in checksums.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(name) = parts.next() else {
            continue;
        };
        let name = name.strip_prefix('*').unwrap_or(name);
        if name == file_name && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(hash.to_string());
        }
    }
    None
}

fn sha256_file(path: &Path) -> AppResult<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest.iter() {
        hex.push(HEX[(byte >> 4) as usize] as char);
        hex.push(HEX[(byte & 0x0f) as usize] as char);
    }
    Ok(hex)
}

fn sibling_path(exe: &Path, suffix: &str) -> PathBuf {
    let mut path = exe.as_os_str().to_os_string();
    path.push(suffix);
    PathBuf::from(path)
}

fn staged_path(exe: &Path) -> PathBuf {
    sibling_path(exe, ".update")
}

fn old_path(exe: &Path) -> PathBuf {
    sibling_path(exe, ".old")
}

/// Best-effort removal of the executable left behind by a previous update.
fn cleanup_old_binary(exe: &Path) {
    let _ = fs::remove_file(old_path(exe));
}

fn replace_binary(exe: &Path, staged: &Path) -> AppResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(staged, fs::Permissions::from_mode(0o755))?;
        fs::rename(staged, exe)?;
        Ok(())
    }

    #[cfg(windows)]
    {
        let old = old_path(exe);
        let _ = fs::remove_file(&old);
        fs::rename(exe, &old)?;
        if let Err(err) = fs::rename(staged, exe) {
            let _ = fs::rename(&old, exe);
            return Err(err.into());
        }
        Ok(())
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = (exe, staged);
        Err(AppError::msg(
            "Self-update is not supported on this platform.",
        ))
    }
}

fn rerun_updated(exe: &Path) -> AppResult<ExitCode> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let status = Command::new(exe)
        .args(args)
        .env(SELF_UPDATED_ENV, "1")
        .status()?;
    let code = status.code().unwrap_or(1);
    Ok(ExitCode::from(code as u8))
}

fn fetch_release(client: &Client) -> Option<Release> {
    client
        .get(RELEASE_API_URL)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .and_then(|response| response.error_for_status())
        .and_then(|response| response.json::<Release>())
        .ok()
}

fn fetch_checksums(client: &Client, url: &str) -> AppResult<String> {
    Ok(client.get(url).send()?.error_for_status()?.text()?)
}

/// Check GitHub Releases for a newer gpupdate build, download and verify it,
/// replace the current executable, and re-run it with the original arguments.
///
/// Returns `Ok(Some(exit_code))` when this process re-ran the updated binary
/// and should exit with the returned code. Returns `Ok(None)` when there is no
/// update available (or the check could not be completed offline).
pub fn ensure_updated(palette: Palette) -> AppResult<Option<ExitCode>> {
    let Some(asset_name) = platform_asset_name() else {
        return Ok(None);
    };

    let exe = std::env::current_exe()?;
    cleanup_old_binary(&exe);

    let client = Client::builder()
        .user_agent(format!("gpupdate/{CURRENT_VERSION}"))
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(8))
        .build()?;

    let Some(release) = fetch_release(&client) else {
        return Ok(None);
    };
    let Some(latest) = version_from_tag(&release.tag_name) else {
        return Ok(None);
    };
    let Some(current) = NumericVersion::parse(CURRENT_VERSION) else {
        return Ok(None);
    };
    if latest <= current {
        return Ok(None);
    }

    let Some(asset) = release.assets.iter().find(|a| a.name == asset_name) else {
        return Err(AppError::msg(format!(
            "Release {} does not include asset {asset_name}.",
            release.tag_name
        )));
    };
    let Some(checksum_asset) = release
        .assets
        .iter()
        .find(|a| a.name == CHECKSUM_ASSET_NAME)
    else {
        return Err(AppError::msg(format!(
            "Release {} does not include {CHECKSUM_ASSET_NAME}.",
            release.tag_name
        )));
    };

    let checksums = fetch_checksums(&client, &checksum_asset.browser_download_url)?;
    let Some(expected_hash) = checksum_for(&checksums, asset_name) else {
        return Err(AppError::msg(format!(
            "No checksum found for {asset_name} in {CHECKSUM_ASSET_NAME}."
        )));
    };

    eprintln!(
        "{} Updating gpupdate v{} -> {}...",
        palette.cyan("→"),
        CURRENT_VERSION,
        release.tag_name
    );

    let staged = staged_path(&exe);
    let download_client = crate::http::make_download_client()?;
    if let Err(err) = download_file(
        &download_client,
        &asset.browser_download_url,
        &staged,
        |_, _| {},
    ) {
        let _ = fs::remove_file(&staged);
        return Err(err);
    }

    let actual_hash = match sha256_file(&staged) {
        Ok(hash) => hash,
        Err(err) => {
            let _ = fs::remove_file(&staged);
            return Err(err);
        }
    };
    if !actual_hash.eq_ignore_ascii_case(&expected_hash) {
        let _ = fs::remove_file(&staged);
        return Err(AppError::msg(format!(
            "Checksum mismatch for {asset_name}: expected {expected_hash}, got {actual_hash}."
        )));
    }

    replace_binary(&exe, &staged)?;
    eprintln!(
        "{} Updated to gpupdate {}. Re-running...",
        palette.green("✔"),
        release.tag_name
    );
    rerun_updated(&exe).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_asset_for_current_platform() {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        assert_eq!(platform_asset_name(), Some(WINDOWS_ASSET));
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(platform_asset_name(), Some(LINUX_ASSET));
    }

    #[test]
    fn parses_release_tags() {
        assert!(version_from_tag("v0.3.0").is_some());
        assert_eq!(
            version_from_tag("v0.3.0").unwrap(),
            NumericVersion::parse("0.3.0").unwrap()
        );
        assert!(version_from_tag("v0.4.0") > version_from_tag("v0.3.9"));
        assert_eq!(version_from_tag("nightly"), None);
        assert_eq!(version_from_tag("v0.3.0-beta.1"), None);
    }

    #[test]
    fn parses_checksum_entries() {
        let digest = "a".repeat(64);
        let text = format!(
            "{}  gpupdate-linux-x86_64\n{} *gpupdate-windows-x86_64.exe\n",
            "b".repeat(64),
            digest
        );
        assert_eq!(
            checksum_for(&text, "gpupdate-windows-x86_64.exe"),
            Some(digest)
        );
        assert_eq!(
            checksum_for(&text, "gpupdate-linux-x86_64"),
            Some("b".repeat(64))
        );
        assert_eq!(checksum_for(&text, "missing"), None);
        assert_eq!(
            checksum_for("not a checksum", "gpupdate-linux-x86_64"),
            None
        );
    }

    #[test]
    fn builds_sibling_paths() {
        let exe = Path::new("/tmp/gpupdate");
        assert_eq!(staged_path(exe), PathBuf::from("/tmp/gpupdate.update"));
        assert_eq!(old_path(exe), PathBuf::from("/tmp/gpupdate.old"));
    }
}
