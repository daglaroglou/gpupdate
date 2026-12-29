#![cfg_attr(not(windows), allow(dead_code))]

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::{AppError, AppResult};
use crate::gpu::Vendor;
use crate::sysutil::format_bytes;

#[cfg(windows)]
use crate::sysutil::{escape_powershell_single_quoted, hidden_command};

/// Parse a human-readable driver size such as `1.04 GB`, `45.12 MiB`, or a
/// plain byte count into bytes.
pub fn parse_size_bytes(text: &str) -> Option<u64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.split_whitespace();
    let value: f64 = parts.next()?.replace(',', "").parse().ok()?;
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    let multiplier: f64 = match parts.next().unwrap_or("B").to_ascii_lowercase().as_str() {
        "b" | "byte" | "bytes" => 1.0,
        "kb" | "k" => 1_000.0,
        "kib" => 1_024.0,
        "mb" | "m" => 1_000_000.0,
        "mib" => 1_048_576.0,
        "gb" | "g" => 1_000_000_000.0,
        "gib" => 1_073_741_824.0,
        "tb" | "t" => 1_000_000_000_000.0,
        "tib" => 1_099_511_627_776.0,
        _ => return None,
    };
    Some((value * multiplier).ceil() as u64)
}

/// Ensure the destination volume has enough free space for a download of
/// `file_size` plus a safety margin. Returns `Ok(())` when the size is unknown
/// or free space cannot be determined.
pub fn ensure_download_space(destination: &Path, file_size: &str) -> AppResult<()> {
    let Some(required_bytes) = parse_size_bytes(file_size) else {
        return Ok(());
    };
    ensure_space_with(destination, required_bytes, available_disk_space)
}

fn ensure_space_with<F>(destination: &Path, required_bytes: u64, available: F) -> AppResult<()>
where
    F: FnOnce(&Path) -> Option<u64>,
{
    let Some(available_bytes) = available(destination) else {
        return Ok(());
    };
    let margin = 256 * 1024 * 1024u64;
    let needed = required_bytes.saturating_add(margin);
    if available_bytes < needed {
        return Err(AppError::msg(format!(
            "Not enough free disk space at {}: need about {} (including a 256 MB safety margin), only {} available.",
            destination.display(),
            format_bytes(needed),
            format_bytes(available_bytes)
        )));
    }
    Ok(())
}

fn nearest_existing_ancestor(path: &Path) -> PathBuf {
    let mut current = path.to_path_buf();
    while !current.exists() {
        match current.parent() {
            Some(parent) if parent != current => current = parent.to_path_buf(),
            _ => break,
        }
    }
    current
}

/// Free bytes available to the current user on the volume containing `path`.
#[cfg(windows)]
pub fn available_disk_space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            directory_name: *const u16,
            free_bytes_available: *mut u64,
            total_bytes: *mut u64,
            total_free_bytes: *mut u64,
        ) -> i32;
    }
    let existing = nearest_existing_ancestor(path);
    let wide: Vec<u16> = existing.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut available = 0u64;
    let mut total = 0u64;
    let mut total_free = 0u64;
    // SAFETY: `wide` is a nul-terminated UTF-16 buffer that lives for the call,
    // and all output pointers point to valid, initialized u64 locals.
    let ok =
        unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut total_free) };
    if ok != 0 { Some(available) } else { None }
}

#[cfg(not(windows))]
pub fn available_disk_space(_path: &Path) -> Option<u64> {
    None
}

/// Return true when the certificate subject looks like the expected GPU vendor.
pub fn signer_matches_vendor(subject: &str, vendor: Vendor) -> bool {
    let lower = subject.to_ascii_lowercase();
    match vendor {
        Vendor::Nvidia => lower.contains("nvidia"),
        Vendor::Amd => lower.contains("advanced micro devices") || lower.contains("amd"),
        Vendor::Intel => lower.contains("intel"),
        Vendor::Unknown => false,
    }
}

#[derive(Debug, Deserialize)]
struct SignatureInfo {
    #[serde(rename = "Status")]
    status: String,
    #[serde(rename = "Subject")]
    subject: String,
}

fn parse_signature_info(json: &str) -> Option<(String, String)> {
    let info: SignatureInfo = serde_json::from_str(json).ok()?;
    Some((info.status, info.subject))
}

/// Verify the Authenticode signature of a downloaded installer on Windows and
/// ensure it was signed by the expected vendor. No-op on other platforms.
pub fn verify_installer(path: &Path, vendor: Vendor) -> AppResult<()> {
    #[cfg(windows)]
    {
        if !path.exists() {
            return Err(AppError::msg(format!(
                "Installer not found: {}",
                path.display()
            )));
        }
        let path_ps = escape_powershell_single_quoted(&path.display().to_string());
        let script = format!(
            "$ErrorActionPreference='Stop'; $sig = Get-AuthenticodeSignature -LiteralPath '{path_ps}'; \
             [pscustomobject]@{{ Status = [string]$sig.Status; Subject = if ($sig.SignerCertificate) {{ [string]$sig.SignerCertificate.Subject }} else {{ '' }} }} | ConvertTo-Json -Compress"
        );
        let output = hidden_command("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(AppError::msg(format!(
                "Could not verify installer signature: {}",
                stderr.trim()
            )));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let (status, subject) = parse_signature_info(stdout.trim()).ok_or_else(|| {
            AppError::msg("Could not parse Authenticode signature verification output.")
        })?;
        if status != "Valid" {
            return Err(AppError::msg(format!(
                "Installer signature is not valid (status: {status}). Refusing to launch {}.",
                path.display()
            )));
        }
        if !signer_matches_vendor(&subject, vendor) {
            return Err(AppError::msg(format!(
                "Installer was signed by an unexpected publisher '{subject}'. Expected {}.",
                vendor.label()
            )));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (path, vendor);
        Ok(())
    }
}

/// Encode a PowerShell script as UTF-16LE base64 for `-EncodedCommand`.
fn encode_powershell_command(script: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = script
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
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

/// Create a Windows System Restore point before installing a driver.
pub fn create_restore_point(description: &str) -> AppResult<()> {
    #[cfg(windows)]
    {
        let description_ps = escape_powershell_single_quoted(description);
        let script = format!(
            "$ErrorActionPreference='Stop'; Checkpoint-Computer -Description '{description_ps}' -RestorePointType 'DEVICE_DRIVER_INSTALL'"
        );
        let encoded = encode_powershell_command(&script);
        let outer = format!(
            "$p = Start-Process -FilePath 'powershell' -ArgumentList @('-NoProfile','-NonInteractive','-EncodedCommand','{encoded}') -Verb RunAs -Wait -PassThru; exit $p.ExitCode"
        );
        let output = hidden_command("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &outer])
            .output()?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(AppError::msg(if stderr.trim().is_empty() {
                format!(
                    "System Restore point creation failed (exit code {}).",
                    output.status.code().unwrap_or(1)
                )
            } else {
                stderr.trim().to_string()
            }));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = description;
        Err(AppError::msg(
            "System Restore points are only supported on Windows.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_size_strings() {
        assert_eq!(parse_size_bytes("1.04 GB"), Some(1_040_000_000));
        assert_eq!(parse_size_bytes("512 MiB"), Some(512 * 1_048_576));
        assert_eq!(parse_size_bytes("45.12 KiB"), Some(46_203));
        assert_eq!(parse_size_bytes("1024"), Some(1024));
        assert_eq!(parse_size_bytes(""), None);
        assert_eq!(parse_size_bytes("unknown"), None);
        assert_eq!(parse_size_bytes("0 GB"), None);
    }

    #[test]
    fn checks_free_space_with_margin() {
        let dest = Path::new("/tmp/drivers/nvidia.exe");
        let enough = ensure_space_with(dest, 1_000_000_000, |_| Some(2_000_000_000));
        assert!(enough.is_ok());
        let too_small = ensure_space_with(dest, 1_000_000_000, |_| Some(1_000_000_000));
        assert!(too_small.is_err());
        let unknown = ensure_space_with(dest, 1_000_000_000, |_| None);
        assert!(unknown.is_ok());
    }

    #[test]
    fn encodes_powershell_commands_as_utf16le_base64() {
        // "AB" in UTF-16LE is 41 00 42 00.
        assert_eq!(encode_powershell_command("AB"), "QQBCAA==");
        assert!(encode_powershell_command("Checkpoint").starts_with("QwBoAGUAYwBrA"));
    }

    #[test]
    fn matches_vendor_signers() {
        assert!(signer_matches_vendor(
            "CN=NVIDIA Corporation, OU=Driver Signing, O=NVIDIA Corporation, C=US",
            Vendor::Nvidia
        ));
        assert!(signer_matches_vendor(
            "CN=Advanced Micro Devices, Inc., O=Advanced Micro Devices, Inc.",
            Vendor::Amd
        ));
        assert!(signer_matches_vendor(
            "CN=Intel(R) Wireless, O=Intel Corporation",
            Vendor::Intel
        ));
        assert!(!signer_matches_vendor(
            "CN=Intel Corporation",
            Vendor::Nvidia
        ));
        assert!(!signer_matches_vendor("CN=Someone Else", Vendor::Unknown));
    }

    #[test]
    fn parses_signature_json() {
        let (status, subject) =
            parse_signature_info(r#"{"Status":"Valid","Subject":"CN=NVIDIA Corporation"}"#)
                .unwrap();
        assert_eq!(status, "Valid");
        assert_eq!(subject, "CN=NVIDIA Corporation");
        assert!(parse_signature_info("not json").is_none());
    }
}
