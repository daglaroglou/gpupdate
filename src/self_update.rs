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
use crate::history::{self, HistoryEvent};
use crate::updater::download_file;
use crate::version::NumericVersion;

const RELEASE_API_URL: &str = "https://api.github.com/repos/daglaroglou/gpupdate/releases/latest";
const CHECKSUM_ASSET_NAME: &str = "SHA256SUMS.txt";
const SIGNATURE_ASSET_NAME: &str = "SHA256SUMS.txt.sig";
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Ed25519 public key (base64) used to verify `SHA256SUMS.txt.sig` from
/// GitHub releases. The matching private key is stored only as the
/// `GPUPDATE_SIGNING_KEY` repository secret for the release workflow.
pub const RELEASE_PUBLIC_KEY_BASE64: &str = "d7cKK/VNAIydB7Szmj4VyHO5B/KfeOjZdG1Z2QezJUU=";

/// Environment variable set on the re-launched process so a freshly updated
/// binary does not immediately try to update itself again.
pub const SELF_UPDATED_ENV: &str = "GPUPDATE_SELF_UPDATED";
/// Environment variable that disables the startup update check.
pub const DISABLE_SELF_UPDATE_ENV: &str = "GPUPDATE_NO_SELF_UPDATE";
/// Interval between automatic startup update checks.
pub const STARTUP_CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
const WINDOWS_X86_64_ASSET: &str = "gpupdate-windows-x86_64.exe";
#[cfg(all(target_os = "windows", target_arch = "aarch64"))]
const WINDOWS_ARM64_ASSET: &str = "gpupdate-windows-aarch64.exe";
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const LINUX_X86_64_ASSET: &str = "gpupdate-linux-x86_64";
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const LINUX_ARM64_ASSET: &str = "gpupdate-linux-aarch64";

#[derive(Debug, Clone, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
}

/// Name of the GitHub release asset for the current platform.
pub fn platform_asset_name() -> Option<&'static str> {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        Some(WINDOWS_X86_64_ASSET)
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        Some(WINDOWS_ARM64_ASSET)
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        Some(LINUX_X86_64_ASSET)
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        Some(LINUX_ARM64_ASSET)
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64")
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

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut output = Vec::with_capacity(input.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    let mut ended = false;

    for byte in input.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if byte == b'=' {
            ended = true;
            continue;
        }
        if ended {
            return None;
        }
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32;
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    if bits >= 6 {
        return None;
    }
    Some(output)
}

/// Verify an Ed25519 signature (both key and signature base64 encoded).
pub fn verify_signature(public_key_base64: &str, message: &[u8], signature_base64: &str) -> bool {
    let Some(public_key) = decode_base64(public_key_base64) else {
        return false;
    };
    let Some(signature) = decode_base64(signature_base64) else {
        return false;
    };
    if public_key.len() != 32 || signature.len() != 64 {
        return false;
    }
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, public_key.as_slice())
        .verify(message, signature.as_slice())
        .is_ok()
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

fn update_client() -> AppResult<Client> {
    Ok(Client::builder()
        .user_agent(format!("gpupdate/{CURRENT_VERSION}"))
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .build()?)
}

fn fetch_release(client: &Client) -> AppResult<Release> {
    let response = client
        .get(RELEASE_API_URL)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()?
        .error_for_status()?;
    Ok(response.json::<Release>()?)
}

fn fetch_text(client: &Client, url: &str) -> AppResult<String> {
    Ok(client.get(url).send()?.error_for_status()?.text()?)
}

/// Returns the version of `release` when it is newer than the running binary.
fn newer_version(release: &Release) -> AppResult<Option<NumericVersion>> {
    let Some(latest) = version_from_tag(&release.tag_name) else {
        return Err(AppError::msg(format!(
            "Could not parse release tag '{}'.",
            release.tag_name
        )));
    };
    let Some(current) = NumericVersion::parse(CURRENT_VERSION) else {
        return Err(AppError::msg(format!(
            "Could not parse current version '{CURRENT_VERSION}'."
        )));
    };
    if latest > current {
        Ok(Some(latest))
    } else {
        Ok(None)
    }
}

fn find_asset<'a>(release: &'a Release, name: &str) -> Option<&'a ReleaseAsset> {
    release.assets.iter().find(|asset| asset.name == name)
}

fn apply_update(
    client: &Client,
    release: &Release,
    asset_name: &str,
    exe: &Path,
    palette: Palette,
) -> AppResult<()> {
    let asset = find_asset(release, asset_name).ok_or_else(|| {
        AppError::msg(format!(
            "Release {} does not include asset {asset_name}.",
            release.tag_name
        ))
    })?;
    let checksum_asset = find_asset(release, CHECKSUM_ASSET_NAME).ok_or_else(|| {
        AppError::msg(format!(
            "Release {} does not include {CHECKSUM_ASSET_NAME}.",
            release.tag_name
        ))
    })?;
    let signature_asset = find_asset(release, SIGNATURE_ASSET_NAME).ok_or_else(|| {
        AppError::msg(format!(
            "Release {} does not include a signed {SIGNATURE_ASSET_NAME}; refusing to self-update.",
            release.tag_name
        ))
    })?;

    let checksums = fetch_text(client, &checksum_asset.browser_download_url)?;
    let signature = fetch_text(client, &signature_asset.browser_download_url)?;
    if !verify_signature(RELEASE_PUBLIC_KEY_BASE64, checksums.as_bytes(), &signature) {
        return Err(AppError::msg(format!(
            "Release signature verification failed for {CHECKSUM_ASSET_NAME} ({}). Refusing to self-update.",
            release.tag_name
        )));
    }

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

    let staged = staged_path(exe);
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

    replace_binary(exe, &staged)?;
    Ok(())
}

fn throttle_file() -> PathBuf {
    crate::config::cache_dir().join("self-update-check")
}

/// Return true when a startup check is due given the last-check timestamp.
pub fn throttle_due_at(path: &Path, now: u64, interval_secs: u64) -> bool {
    if interval_secs == 0 {
        return true;
    }
    let last = fs::read_to_string(path)
        .ok()
        .and_then(|content| content.trim().parse::<u64>().ok());
    match last {
        Some(last) => now.saturating_sub(last) >= interval_secs,
        None => true,
    }
}

fn startup_interval_secs() -> u64 {
    std::env::var("GPUPDATE_SELF_UPDATE_INTERVAL_SECS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(STARTUP_CHECK_INTERVAL_SECS)
}

fn startup_check_due(now: u64) -> bool {
    throttle_due_at(&throttle_file(), now, startup_interval_secs())
}

fn mark_startup_check(now: u64) {
    let path = throttle_file();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, now.to_string());
}

/// Check GitHub Releases for a newer gpupdate build, download it, verify its
/// Ed25519 signature and SHA-256 checksum, replace the current executable, and
/// re-run it with the original arguments.
///
/// Returns `Ok(Some(exit_code))` when this process re-ran the updated binary
/// and should exit with the returned code. Returns `Ok(None)` when there is no
/// update available, the check is throttled, or the check could not be
/// completed offline.
pub fn ensure_updated(palette: Palette) -> AppResult<Option<ExitCode>> {
    let Some(asset_name) = platform_asset_name() else {
        return Ok(None);
    };
    let now = history::now_unix();
    if !startup_check_due(now) {
        return Ok(None);
    }
    mark_startup_check(now);

    let exe = std::env::current_exe()?;
    cleanup_old_binary(&exe);

    let client = update_client()?;
    let release = match fetch_release(&client) {
        Ok(release) => release,
        Err(_) => return Ok(None),
    };
    let Some(_latest) = newer_version(&release)? else {
        return Ok(None);
    };

    apply_update(&client, &release, asset_name, &exe, palette)?;
    eprintln!(
        "{} Updated to gpupdate {}. Re-running...",
        palette.green("✔"),
        release.tag_name
    );
    rerun_updated(&exe).map(Some)
}

/// Handle the explicit `gpupdate self-update` command.
///
/// With `check_only`, prints whether an update is available and returns exit
/// code 100 when one is available (0 when up to date). Otherwise downloads,
/// verifies, and installs the update without re-running the command.
pub fn explicit_update(palette: Palette, check_only: bool) -> AppResult<ExitCode> {
    let Some(asset_name) = platform_asset_name() else {
        return Err(AppError::msg(
            "Self-update is not available for this platform/architecture.",
        ));
    };
    let client = update_client()?;
    let release = fetch_release(&client)?;
    let Some(latest) = newer_version(&release)? else {
        println!(
            "{} gpupdate v{CURRENT_VERSION} is up to date (latest release: {}).",
            palette.green("✔"),
            release.tag_name
        );
        return Ok(ExitCode::SUCCESS);
    };

    if check_only {
        println!(
            "Update available: v{CURRENT_VERSION} -> {} ({latest})",
            release.tag_name
        );
        return Ok(ExitCode::from(100));
    }

    let exe = std::env::current_exe()?;
    cleanup_old_binary(&exe);
    apply_update(&client, &release, asset_name, &exe, palette)?;
    println!(
        "{} Updated to gpupdate {}. Re-run gpupdate to use the new version.",
        palette.green("✔"),
        release.tag_name
    );
    history::record(
        HistoryEvent::now("self_update", "updated")
            .with_versions(
                Some(CURRENT_VERSION.to_string()),
                Some(release.tag_name.clone()),
            )
            .with_details("signature verified"),
    );
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::Ed25519KeyPair;

    // Test-only key pair (not used for real releases).
    const TEST_SEED_BASE64: &str = "aTfOA860wCcu1NjeKAbSZRbBUfISZZeOMya2C71/7Y4=";
    const TEST_PUBLIC_BASE64: &str = "x+pYJ0bWpNBe8NBlnTwLZ5gY/ZvO0ZlJcpyyBliNjUQ=";

    #[test]
    fn selects_asset_for_current_platform() {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        assert_eq!(platform_asset_name(), Some(WINDOWS_X86_64_ASSET));
        #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
        assert_eq!(platform_asset_name(), Some(WINDOWS_ARM64_ASSET));
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(platform_asset_name(), Some(LINUX_X86_64_ASSET));
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        assert_eq!(platform_asset_name(), Some(LINUX_ARM64_ASSET));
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

    #[test]
    fn decodes_base64() {
        assert_eq!(decode_base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode_base64("aGVsbG8").unwrap(), b"hello");
        assert_eq!(decode_base64("").unwrap(), Vec::<u8>::new());
        assert!(decode_base64("a").is_none());
        assert!(decode_base64("not base64!").is_none());
        assert!(decode_base64("aGVsbG8=trailing").is_none());
    }

    #[test]
    fn verifies_ed25519_signatures() {
        let seed = decode_base64(TEST_SEED_BASE64).unwrap();
        let keypair = Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
        let message = b"checksum file contents";
        let signature = keypair.sign(message);
        let signature_b64 = encode_base64_for_test(signature.as_ref());

        assert!(verify_signature(
            TEST_PUBLIC_BASE64,
            message,
            &signature_b64
        ));
        assert!(!verify_signature(
            TEST_PUBLIC_BASE64,
            b"tampered",
            &signature_b64
        ));
        assert!(!verify_signature(
            RELEASE_PUBLIC_KEY_BASE64,
            message,
            &signature_b64
        ));
        assert!(!verify_signature(TEST_PUBLIC_BASE64, message, "invalid"));
    }

    fn encode_base64_for_test(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = *chunk.get(1).unwrap_or(&0) as u32;
            let b2 = *chunk.get(2).unwrap_or(&0) as u32;
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            if chunk.len() > 1 {
                out.push(TABLE[((n >> 6) & 63) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(TABLE[(n & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
        out
    }

    #[test]
    fn throttles_startup_checks() {
        let dir =
            std::env::temp_dir().join(format!("gpupdate-throttle-test-{}", std::process::id()));
        let path = dir.join("last-check");
        let _ = fs::remove_file(&path);
        assert!(throttle_due_at(&path, 1_000, 86_400));
        let _ = fs::create_dir_all(&dir);
        fs::write(&path, "1000").unwrap();
        assert!(!throttle_due_at(&path, 1_000 + 86_399, 86_400));
        assert!(throttle_due_at(&path, 1_000 + 86_400, 86_400));
        assert!(throttle_due_at(&path, 1_000, 0));
        let _ = fs::remove_dir_all(&dir);
    }
}
