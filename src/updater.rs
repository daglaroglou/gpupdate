use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::gpu::{Gpu, Vendor, detect_gpus, reindex};
use crate::models::url_decode;
use crate::nvidia::{
    DriverInfo, NvidiaCatalogEntry, fetch_catalog, lookup_latest_driver, make_api_client,
};
use crate::package::{
    DriverPackage, PackageCandidate, PackageManager, detect_distro, query_package_candidate,
};
#[cfg(windows)]
use crate::sysutil::{escape_powershell_single_quoted, hidden_command};
use crate::version::DriverVersion;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateStatus {
    UpToDate,
    UpdateAvailable,
    Unsupported,
    Error,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuStatus {
    #[serde(flatten)]
    pub gpu: Gpu,
    pub normalized_version: Option<String>,
    pub installed_version: String,
    pub latest: Option<DriverInfo>,
    pub status: UpdateStatus,
    pub message: Option<String>,
    /// Distribution package selected for installation on Linux.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<DriverPackage>,
}

impl GpuStatus {
    pub fn latest_version(&self) -> Option<&str> {
        self.latest.as_ref().map(|d| d.version.as_str())
    }
}

/// Detect GPUs and query the latest driver for each supported one.
pub fn check_gpus(include_virtual: bool) -> AppResult<Vec<GpuStatus>> {
    let all = detect_gpus()?;
    let mut gpus: Vec<Gpu> = all
        .into_iter()
        .filter(|gpu| include_virtual || gpu.physical)
        .collect();
    reindex(&mut gpus);

    if cfg!(target_os = "linux") {
        return Ok(check_gpus_linux(gpus));
    }

    let client = make_api_client()?;
    let mut catalog: Option<Result<Vec<NvidiaCatalogEntry>, String>> = None;
    let mut results = Vec::with_capacity(gpus.len());

    for gpu in gpus {
        let normalized = gpu.normalized_nvidia_version();
        let installed_version = normalized
            .clone()
            .unwrap_or_else(|| gpu.driver_version.clone());

        if !gpu.physical || gpu.vendor != Vendor::Nvidia {
            results.push(GpuStatus {
                message: Some(gpu.vendor_support_message()),
                gpu,
                normalized_version: normalized,
                installed_version,
                latest: None,
                status: UpdateStatus::Unsupported,
                package: None,
            });
            continue;
        }

        let catalog_result =
            catalog.get_or_insert_with(|| fetch_catalog(&client).map_err(|e| e.to_string()));
        let catalog_entries = match catalog_result {
            Ok(entries) => entries,
            Err(err) => {
                results.push(GpuStatus {
                    message: Some(format!("Failed to fetch NVIDIA driver catalog: {err}")),
                    gpu,
                    normalized_version: normalized,
                    installed_version,
                    latest: None,
                    status: UpdateStatus::Error,
                    package: None,
                });
                continue;
            }
        };

        match lookup_latest_driver(&client, catalog_entries, &gpu) {
            Ok(driver) => {
                let installed_keys = DriverVersion::parse(&gpu.driver_version);
                let latest_key = DriverVersion::parse(&driver.version);
                let (status, message) = match (installed_keys, latest_key) {
                    (Some(installed), Some(latest)) => {
                        if latest.is_newer_than(installed) {
                            (
                                UpdateStatus::UpdateAvailable,
                                Some(format!("Update available: {} -> {}", installed, latest)),
                            )
                        } else {
                            (UpdateStatus::UpToDate, None)
                        }
                    }
                    (None, _) => (
                        UpdateStatus::Unknown,
                        Some(format!(
                            "Could not parse installed driver version '{}'.",
                            gpu.driver_version
                        )),
                    ),
                    (_, None) => (
                        UpdateStatus::Unknown,
                        Some(format!(
                            "Could not parse latest driver version '{}'.",
                            driver.version
                        )),
                    ),
                };
                results.push(GpuStatus {
                    gpu,
                    normalized_version: normalized,
                    installed_version,
                    latest: Some(driver),
                    status,
                    message,
                    package: None,
                });
            }
            Err(err) => {
                results.push(GpuStatus {
                    message: Some(err.to_string()),
                    gpu,
                    normalized_version: normalized,
                    installed_version,
                    latest: None,
                    status: UpdateStatus::Error,
                    package: None,
                });
            }
        }
    }

    Ok(results)
}

fn linux_driver_info(candidate: &PackageCandidate) -> DriverInfo {
    let target = &candidate.target;
    DriverInfo {
        id: target.package.clone(),
        name: format!("NVIDIA driver package ({})", target.package),
        version: target.candidate_version.clone(),
        release_date: candidate.release_date.clone().unwrap_or_default(),
        file_size: candidate.size.clone().unwrap_or_default(),
        download_url: String::new(),
        details_url: target.manager.driver_guide_url().to_string(),
        release_notes: candidate.description.clone(),
        is_beta: false,
        is_whql: false,
        product_family: Some(target.distro_name.clone()),
        os_name: Some(format!(
            "{} ({})",
            target.distro_name,
            target.manager.label()
        )),
    }
}

fn check_gpus_linux(gpus: Vec<Gpu>) -> Vec<GpuStatus> {
    let distro = detect_distro();
    let kernel_release = crate::linux::kernel_release().unwrap_or_default();
    let manager = PackageManager::from_family(distro.family);
    let mut candidate: Option<Result<PackageCandidate, String>> = None;
    let mut results = Vec::with_capacity(gpus.len());

    for gpu in gpus {
        let normalized = gpu.normalized_nvidia_version();
        let installed_version = normalized.clone().unwrap_or_else(|| {
            if gpu.driver_version.trim().is_empty() {
                "Not installed".to_string()
            } else {
                gpu.driver_version.clone()
            }
        });

        if !gpu.physical || gpu.vendor != Vendor::Nvidia {
            results.push(GpuStatus {
                message: Some(gpu.vendor_support_message()),
                gpu,
                normalized_version: normalized,
                installed_version,
                latest: None,
                status: UpdateStatus::Unsupported,
                package: None,
            });
            continue;
        }

        let Some(manager) = manager else {
            results.push(GpuStatus {
                message: Some(format!(
                    "Automatic driver updates on Linux are supported on Arch-based and Debian-based distributions; detected '{}'.",
                    distro.name()
                )),
                gpu,
                normalized_version: normalized,
                installed_version,
                latest: None,
                status: UpdateStatus::Unsupported,
                package: None,
            });
            continue;
        };

        let candidate_result = candidate.get_or_insert_with(|| {
            query_package_candidate(&distro, &kernel_release).map_err(|e| e.to_string())
        });
        let candidate = match candidate_result {
            Ok(candidate) => candidate.clone(),
            Err(err) => {
                results.push(GpuStatus {
                    message: Some(format!(
                        "Failed to query {} driver package: {err}",
                        manager.label()
                    )),
                    gpu,
                    normalized_version: normalized,
                    installed_version,
                    latest: None,
                    status: UpdateStatus::Error,
                    package: None,
                });
                continue;
            }
        };

        let driver = linux_driver_info(&candidate);
        let loaded_key = DriverVersion::parse(&gpu.driver_version);
        let package_key = candidate
            .target
            .installed_package_version
            .as_deref()
            .and_then(DriverVersion::parse);
        let candidate_key = DriverVersion::parse(&candidate.target.candidate_version);

        let Some(candidate_key) = candidate_key else {
            results.push(GpuStatus {
                message: Some(format!(
                    "Could not parse candidate driver version '{}'.",
                    candidate.target.candidate_version
                )),
                gpu,
                normalized_version: normalized,
                installed_version,
                latest: Some(driver),
                status: UpdateStatus::Unknown,
                package: Some(candidate.target.clone()),
            });
            continue;
        };

        let effective_installed = match (loaded_key, package_key) {
            (Some(loaded), Some(package)) => Some(loaded.max(package)),
            (Some(loaded), None) => Some(loaded),
            (None, Some(package)) => Some(package),
            (None, None) => None,
        };
        let display_installed = loaded_key.or(package_key);
        let normalized_version = display_installed.map(|version| version.to_string());
        let installed_version = normalized_version.clone().unwrap_or(installed_version);

        let (status, message) = match effective_installed {
            None => (
                UpdateStatus::UpdateAvailable,
                Some(format!(
                    "NVIDIA driver is not installed; package {} {} is available.",
                    candidate.target.package, candidate.target.candidate_version
                )),
            ),
            Some(installed) if candidate_key.is_newer_than(installed) => (
                UpdateStatus::UpdateAvailable,
                Some(format!(
                    "Update available: {installed} -> {candidate_key} (package {})",
                    candidate.target.package
                )),
            ),
            Some(_) => {
                let reboot_message = (package_key.is_some()
                    && loaded_key.is_none_or(|loaded| loaded < candidate_key))
                .then(|| {
                    format!(
                        "Driver package {} {} is installed; reboot to load the new driver.",
                        candidate.target.package, candidate.target.candidate_version
                    )
                });
                (UpdateStatus::UpToDate, reboot_message)
            }
        };

        results.push(GpuStatus {
            gpu,
            normalized_version,
            installed_version,
            latest: Some(driver),
            status,
            message,
            package: Some(candidate.target.clone()),
        });
    }

    results
}

/// Pick a GPU either by 1-based index or a case-insensitive name substring.
pub fn select_gpu<'a>(
    statuses: &'a [GpuStatus],
    selector: Option<&str>,
) -> AppResult<&'a GpuStatus> {
    if statuses.is_empty() {
        return Err(AppError::msg(
            "No display adapters were detected on this system.",
        ));
    }

    if let Some(selector) = selector {
        let selector = selector.trim();
        if selector.is_empty() {
            return Err(AppError::msg("GPU selector cannot be empty."));
        }
        let matching: Vec<&GpuStatus> = if let Ok(index) = selector.parse::<usize>() {
            statuses.iter().filter(|s| s.gpu.index == index).collect()
        } else {
            let needle = selector.to_ascii_lowercase();
            statuses
                .iter()
                .filter(|s| {
                    s.gpu.name.to_ascii_lowercase().contains(&needle)
                        || s.gpu.vendor.label().to_ascii_lowercase() == needle
                })
                .collect()
        };

        match matching.len() {
            0 => {
                return Err(AppError::msg(format!(
                    "No GPU matches '{selector}'. Detected GPUs: {}",
                    describe_gpus(statuses)
                )));
            }
            1 => return Ok(matching[0]),
            _ => {
                return Err(AppError::msg(format!(
                    "GPU selector '{selector}' is ambiguous. Matches: {}",
                    matching
                        .iter()
                        .map(|s| format!("#{} {}", s.gpu.index, s.gpu.name))
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
        }
    }

    let candidates: Vec<&GpuStatus> = statuses
        .iter()
        .filter(|s| s.gpu.physical && s.gpu.vendor == Vendor::Nvidia)
        .collect();

    if candidates.is_empty() {
        return Err(AppError::msg(format!(
            "No NVIDIA GPU found. Automatic driver updates are only supported for NVIDIA GPUs. Detected GPUs: {}",
            describe_gpus(statuses)
        )));
    }
    if candidates.len() == 1 {
        return Ok(candidates[0]);
    }

    Ok(candidates
        .iter()
        .find(|s| s.status == UpdateStatus::UpdateAvailable && s.latest.is_some())
        .or_else(|| candidates.iter().find(|s| s.latest.is_some()))
        .copied()
        .unwrap_or(candidates[0]))
}

pub fn describe_gpus(statuses: &[GpuStatus]) -> String {
    statuses
        .iter()
        .map(|s| format!("#{} {}", s.gpu.index, s.gpu.name))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn default_download_dir() -> PathBuf {
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(profile).join("Downloads");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join("Downloads");
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("gpupdate-downloads")
}

pub fn driver_file_name(driver: &DriverInfo) -> String {
    let without_query = driver.download_url.split(['?', '#']).next().unwrap_or("");
    let last = without_query.rsplit('/').next().unwrap_or("");
    let decoded = url_decode(last);
    let sanitized: String = decoded
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let sanitized = sanitized.trim().trim_matches('.').to_string();
    if sanitized.is_empty() || !sanitized.contains('.') {
        let version = if driver.version.is_empty() {
            "latest"
        } else {
            &driver.version
        };
        format!("nvidia-driver-{version}.exe")
    } else {
        sanitized
    }
}

pub fn download_destination(dir: &Path, driver: &DriverInfo) -> PathBuf {
    dir.join(driver_file_name(driver))
}

/// Download a file while reporting progress through `on_progress(downloaded, total)`.
pub fn download_file<F>(
    client: &reqwest::blocking::Client,
    url: &str,
    destination: &Path,
    mut on_progress: F,
) -> AppResult<u64>
where
    F: FnMut(u64, Option<u64>),
{
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(|source| AppError::CreateDir {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    let mut part_os = destination.as_os_str().to_os_string();
    part_os.push(".part");
    let part_path = PathBuf::from(part_os);

    let result = (|| -> AppResult<u64> {
        let mut response = client.get(url).send()?.error_for_status()?;
        let total = response.content_length();
        let mut file = File::create(&part_path)?;
        let mut buffer = vec![0u8; 128 * 1024];
        let mut downloaded: u64 = 0;
        on_progress(0, total);

        loop {
            let read = response.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            file.write_all(&buffer[..read])?;
            downloaded += read as u64;
            on_progress(downloaded, total);
        }
        file.flush()?;
        drop(file);

        if downloaded == 0 {
            return Err(AppError::msg("Downloaded file was empty."));
        }
        if destination.exists() {
            fs::remove_file(destination)?;
        }
        fs::rename(&part_path, destination)?;
        Ok(downloaded)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&part_path);
    }
    result
}

#[derive(Debug, Clone, Default)]
pub struct InstallOptions {
    pub silent: bool,
    pub clean: bool,
}

/// Launch the downloaded installer with elevation.
///
/// Returns `Some(exit_code)` when the command waits for the installer to finish
/// (`silent` mode), or `None` when the interactive installer was launched.
pub fn launch_installer(path: &Path, options: &InstallOptions) -> AppResult<Option<i32>> {
    if !path.exists() {
        return Err(AppError::msg(format!(
            "Installer not found: {}",
            path.display()
        )));
    }

    #[cfg(not(windows))]
    {
        let _ = options;
        Err(AppError::msg(
            "Launching the installer is currently implemented for Windows only.",
        ))
    }

    #[cfg(windows)]
    {
        let path_str = path.display().to_string();
        let dir_str = path
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| ".".to_string());
        let path_ps = escape_powershell_single_quoted(&path_str);
        let dir_ps = escape_powershell_single_quoted(&dir_str);

        let command = if options.silent {
            let mut args = vec!["-s".to_string()];
            if options.clean {
                args.push("-clean".to_string());
            }
            args.push("-noreboot".to_string());
            let args_ps = args
                .iter()
                .map(|a| format!("'{}'", escape_powershell_single_quoted(a)))
                .collect::<Vec<_>>()
                .join(",");
            format!(
                "$ErrorActionPreference='Stop'; $p = Start-Process -FilePath '{path_ps}' -ArgumentList @({args_ps}) -WorkingDirectory '{dir_ps}' -Verb RunAs -Wait -PassThru; if ($null -eq $p) {{ exit 1 }}; exit $p.ExitCode"
            )
        } else {
            format!(
                "$ErrorActionPreference='Stop'; $p = Start-Process -FilePath '{path_ps}' -WorkingDirectory '{dir_ps}' -Verb RunAs -PassThru; if ($p) {{ $p.Id }}"
            )
        };

        let output = hidden_command("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &command])
            .output()?;

        if !output.status.success() {
            let code = output.status.code().unwrap_or(1);
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !stderr.trim().is_empty() {
                return Err(AppError::PowerShell(stderr.trim().to_string()));
            }
            if options.silent {
                return Err(AppError::InstallerFailed(code));
            }
            return Err(AppError::PowerShell(format!(
                "PowerShell exited with code {code}"
            )));
        }

        if options.silent {
            Ok(Some(output.status.code().unwrap_or(0)))
        } else {
            Ok(None)
        }
    }
}

pub fn open_url(url: &str) -> AppResult<()> {
    if url.trim().is_empty() {
        return Err(AppError::msg("No URL is available to open."));
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = url;
        Err(AppError::msg(
            "Opening URLs is supported on Windows and Linux only.",
        ))
    }

    #[cfg(windows)]
    {
        let escaped = escape_powershell_single_quoted(url);
        let command = format!("Start-Process '{escaped}'");
        hidden_command("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &command])
            .spawn()?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    {
        use std::process::{Command, Stdio};
        Command::new("xdg-open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|err| {
                AppError::msg(format!(
                    "Failed to open browser with xdg-open: {err}. Open {url} manually."
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    fn sample_driver(url: &str) -> DriverInfo {
        DriverInfo {
            id: "1".into(),
            name: "GeForce Game Ready Driver".into(),
            version: "621.47".into(),
            release_date: "Tue Dec 01, 2026".into(),
            file_size: "1.04 GB".into(),
            download_url: url.into(),
            details_url: "https://example.com".into(),
            release_notes: String::new(),
            is_beta: false,
            is_whql: true,
            product_family: Some("GeForce RTX 3060".into()),
            os_name: Some("Windows 11".into()),
        }
    }

    #[test]
    fn extracts_installer_file_name_from_url() {
        let driver = sample_driver(
            "https://us.download.nvidia.com/Windows/621.47/621.47-desktop-win10-win11-64bit-international-dch-whql.exe",
        );
        assert_eq!(
            driver_file_name(&driver),
            "621.47-desktop-win10-win11-64bit-international-dch-whql.exe"
        );
        let fallback = sample_driver("https://example.com/download?id=1");
        assert_eq!(driver_file_name(&fallback), "nvidia-driver-621.47.exe");
    }

    #[test]
    fn downloads_and_reports_progress() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let payload = b"fake-driver-installer-bytes-1234567890";
        let payload_len = payload.len();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request_buf = [0u8; 2048];
            let _ = stream.read(&mut request_buf);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
                payload_len
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.write_all(payload);
        });

        let dir = std::env::temp_dir().join(format!("gpupdate-test-{}", std::process::id()));
        let destination = dir.join("download-test.bin");
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap();
        let mut last = (0u64, None);
        let size = download_file(
            &client,
            &format!("http://{addr}/file.bin"),
            &destination,
            |downloaded, total| {
                last = (downloaded, total);
            },
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(size, payload_len as u64);
        assert_eq!(last.0, payload_len as u64);
        assert_eq!(last.1, Some(payload_len as u64));
        assert_eq!(fs::read(&destination).unwrap(), payload);
        let _ = fs::remove_dir_all(&dir);
    }
}
