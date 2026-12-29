use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

use serde::{Deserialize, Serialize};

use crate::amd::{self, AmdCatalogEntry};
use crate::driver::DriverInfo;
use crate::error::{AppError, AppResult};
use crate::gpu::{Gpu, Vendor, detect_gpus, reindex};
use crate::http::make_api_client;
use crate::intel;
use crate::models::url_decode;
use crate::nvidia::{
    NvidiaCatalogEntry, fetch_catalog as fetch_nvidia_catalog,
    lookup_latest_driver as lookup_nvidia_driver,
};
use crate::package::{
    DriverPackage, PackageCandidate, PackageManager, detect_distro, normalize_package_version,
    query_package_candidate,
};
#[cfg(windows)]
use crate::sysutil::{escape_powershell_single_quoted, hidden_command};
use crate::version::{DriverVersion, NumericVersion};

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

#[derive(Debug, Clone, PartialEq, Eq)]
enum VersionKey {
    Nvidia(DriverVersion),
    Numeric(NumericVersion),
}

impl VersionKey {
    fn parse(vendor: Vendor, raw: &str) -> Option<Self> {
        match vendor {
            Vendor::Nvidia => DriverVersion::parse(raw).map(Self::Nvidia),
            Vendor::Amd | Vendor::Intel => NumericVersion::parse_loose(raw).map(Self::Numeric),
            Vendor::Unknown => None,
        }
    }

    fn is_newer_than(&self, other: &Self) -> bool {
        self > other
    }
}

impl fmt::Display for VersionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nvidia(version) => write!(f, "{version}"),
            Self::Numeric(version) => write!(f, "{version}"),
        }
    }
}

impl Ord for VersionKey {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Nvidia(a), Self::Nvidia(b)) => a.cmp(b),
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            _ => Ordering::Equal,
        }
    }
}

impl PartialOrd for VersionKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_driver_versions(
    vendor: Vendor,
    installed_raw: &str,
    latest_raw: &str,
) -> (UpdateStatus, Option<String>) {
    match (
        VersionKey::parse(vendor, installed_raw),
        VersionKey::parse(vendor, latest_raw),
    ) {
        (Some(installed), Some(latest)) => {
            if latest.is_newer_than(&installed) {
                (
                    UpdateStatus::UpdateAvailable,
                    Some(format!("Update available: {installed} -> {latest}")),
                )
            } else {
                (UpdateStatus::UpToDate, None)
            }
        }
        (None, _) => (
            UpdateStatus::Unknown,
            Some(format!(
                "Could not parse installed driver version '{installed_raw}'."
            )),
        ),
        (_, None) => (
            UpdateStatus::Unknown,
            Some(format!(
                "Could not parse latest driver version '{latest_raw}'."
            )),
        ),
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
    let mut nvidia_catalog: Option<Result<Vec<NvidiaCatalogEntry>, String>> = None;
    let mut amd_catalog: Option<Result<Vec<AmdCatalogEntry>, String>> = None;
    let mut results = Vec::with_capacity(gpus.len());

    for gpu in gpus {
        let normalized = gpu.normalized_driver_version();
        let installed_version = normalized
            .clone()
            .unwrap_or_else(|| gpu.driver_version.clone());

        if !gpu.physical || !gpu.vendor.supports_auto_update() {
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

        let lookup_result: Result<DriverInfo, String> = match gpu.vendor {
            Vendor::Nvidia => {
                let catalog_result = nvidia_catalog.get_or_insert_with(|| {
                    fetch_nvidia_catalog(&client).map_err(|e| e.to_string())
                });
                match catalog_result {
                    Ok(entries) => {
                        lookup_nvidia_driver(&client, entries, &gpu).map_err(|e| e.to_string())
                    }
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
                }
            }
            Vendor::Amd => {
                let catalog_result = amd_catalog
                    .get_or_insert_with(|| amd::fetch_catalog(&client).map_err(|e| e.to_string()));
                match catalog_result {
                    Ok(entries) => {
                        amd::lookup_latest_driver(&client, entries, &gpu).map_err(|e| e.to_string())
                    }
                    Err(err) => {
                        results.push(GpuStatus {
                            message: Some(format!("Failed to fetch AMD driver catalog: {err}")),
                            gpu,
                            normalized_version: normalized,
                            installed_version,
                            latest: None,
                            status: UpdateStatus::Error,
                            package: None,
                        });
                        continue;
                    }
                }
            }
            Vendor::Intel => intel::lookup_latest_driver(&client, &gpu).map_err(|e| e.to_string()),
            Vendor::Unknown => unreachable!("unsupported vendors are filtered above"),
        };

        match lookup_result {
            Ok(driver) => {
                let (status, message) =
                    compare_driver_versions(gpu.vendor, &gpu.driver_version, &driver.version);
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
                    message: Some(err),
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

fn linux_driver_info(candidate: &PackageCandidate, vendor: Vendor) -> DriverInfo {
    let target = &candidate.target;
    DriverInfo {
        id: target.package.clone(),
        name: format!("{} driver package ({})", vendor.label(), target.package),
        version: target.candidate_version.clone(),
        release_date: candidate.release_date.clone().unwrap_or_default(),
        file_size: candidate.size.clone().unwrap_or_default(),
        download_url: String::new(),
        details_url: target.manager.driver_guide_url(vendor).to_string(),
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
    let preference = crate::config::nvidia_module();
    let mut candidates: HashMap<(Vendor, bool), Result<PackageCandidate, String>> = HashMap::new();
    let mut results = Vec::with_capacity(gpus.len());

    for gpu in gpus {
        let normalized = gpu.normalized_driver_version();
        let installed_version = normalized.clone().unwrap_or_else(|| {
            if gpu.driver_version.trim().is_empty() {
                "Not installed".to_string()
            } else {
                gpu.driver_version.clone()
            }
        });

        if !gpu.physical || !gpu.vendor.supports_auto_update() {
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
                    "Automatic driver updates on Linux are supported on Arch, Debian/Ubuntu, Fedora/RHEL, and openSUSE/SLES based distributions; detected '{}'.",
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

        let open_key = gpu.vendor == Vendor::Nvidia
            && crate::package::nvidia_open_supported(&gpu.name, gpu.device_id.as_deref());
        let candidate_result = candidates.entry((gpu.vendor, open_key)).or_insert_with(|| {
            query_package_candidate(&distro, &kernel_release, &gpu, preference)
                .map_err(|e| e.to_string())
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

        let driver = linux_driver_info(&candidate, gpu.vendor);
        let loaded_key = if gpu.vendor == Vendor::Nvidia {
            VersionKey::parse(Vendor::Nvidia, &gpu.driver_version)
        } else {
            None
        };
        let package_key = candidate
            .target
            .installed_package_version
            .as_deref()
            .and_then(|raw| normalize_package_version(raw, gpu.vendor))
            .and_then(|version| VersionKey::parse(gpu.vendor, &version));
        let candidate_key = VersionKey::parse(gpu.vendor, &candidate.target.candidate_version);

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

        let effective_installed = match (&loaded_key, &package_key) {
            (Some(loaded), Some(package)) => Some(if loaded >= package {
                loaded.clone()
            } else {
                package.clone()
            }),
            (Some(loaded), None) => Some(loaded.clone()),
            (None, Some(package)) => Some(package.clone()),
            (None, None) => None,
        };
        let display_installed = loaded_key.clone().or(package_key.clone());
        let normalized_version = display_installed
            .as_ref()
            .map(|version| version.to_string());
        let installed_version = normalized_version.clone().unwrap_or(installed_version);

        let (status, message) = match effective_installed {
            None => (
                UpdateStatus::UpdateAvailable,
                Some(format!(
                    "{} driver is not installed; package {} {} is available.",
                    gpu.vendor.label(),
                    candidate.target.package,
                    candidate.target.candidate_version
                )),
            ),
            Some(installed) if candidate_key.is_newer_than(&installed) => (
                UpdateStatus::UpdateAvailable,
                Some(format!(
                    "Update available: {installed} -> {candidate_key} (package {})",
                    candidate.target.package
                )),
            ),
            Some(_) => {
                let reboot_message = if gpu.vendor == Vendor::Nvidia
                    && package_key.is_some()
                    && loaded_key
                        .as_ref()
                        .is_none_or(|loaded| loaded < &candidate_key)
                {
                    Some(format!(
                        "Driver package {} {} is installed; reboot to load the new driver.",
                        candidate.target.package, candidate.target.candidate_version
                    ))
                } else {
                    None
                };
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

    let nvidia: Vec<&GpuStatus> = statuses
        .iter()
        .filter(|s| s.gpu.physical && s.gpu.vendor == Vendor::Nvidia)
        .collect();
    let candidates: Vec<&GpuStatus> = if nvidia.is_empty() {
        statuses
            .iter()
            .filter(|s| s.gpu.physical && s.gpu.vendor.supports_auto_update())
            .collect()
    } else {
        nvidia
    };

    if candidates.is_empty() {
        return Err(AppError::msg(format!(
            "No supported GPU found. Automatic driver updates are supported for NVIDIA, AMD, and Intel GPUs. Detected GPUs: {}",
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

pub fn driver_file_name(driver: &DriverInfo, vendor: Vendor) -> String {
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
        let prefix = match vendor {
            Vendor::Nvidia => "nvidia",
            Vendor::Amd => "amd",
            Vendor::Intel => "intel",
            Vendor::Unknown => "driver",
        };
        format!("{prefix}-driver-{version}.exe")
    } else {
        sanitized
    }
}

pub fn download_destination(dir: &Path, driver: &DriverInfo, vendor: Vendor) -> PathBuf {
    dir.join(driver_file_name(driver, vendor))
}

/// Error message returned when a download is cancelled through the flag passed
/// to [`download_file_cancellable`].
pub const DOWNLOAD_CANCELLED_MESSAGE: &str = "Download cancelled.";

/// Download a file while reporting progress through `on_progress(downloaded, total)`.
pub fn download_file<F>(
    client: &reqwest::blocking::Client,
    url: &str,
    destination: &Path,
    on_progress: F,
) -> AppResult<u64>
where
    F: FnMut(u64, Option<u64>),
{
    let cancel = AtomicBool::new(false);
    download_file_cancellable(client, url, destination, &cancel, on_progress)
}

/// Download a file while allowing another thread to cancel the transfer by
/// setting `cancel` to `true`. A cancelled download removes its `.part` file
/// and returns an error whose message is [`DOWNLOAD_CANCELLED_MESSAGE`].
pub fn download_file_cancellable<F>(
    client: &reqwest::blocking::Client,
    url: &str,
    destination: &Path,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> AppResult<u64>
where
    F: FnMut(u64, Option<u64>),
{
    let cancelled = || cancel.load(AtomicOrdering::Relaxed);
    if cancelled() {
        return Err(AppError::msg(DOWNLOAD_CANCELLED_MESSAGE));
    }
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
        if cancelled() {
            return Err(AppError::msg(DOWNLOAD_CANCELLED_MESSAGE));
        }

        loop {
            if cancelled() {
                return Err(AppError::msg(DOWNLOAD_CANCELLED_MESSAGE));
            }
            let read = response.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            file.write_all(&buffer[..read])?;
            downloaded += read as u64;
            on_progress(downloaded, total);
        }
        if cancelled() {
            return Err(AppError::msg(DOWNLOAD_CANCELLED_MESSAGE));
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

/// Return the silent-mode arguments for the given vendor's installer.
pub fn installer_silent_args(vendor: Vendor, options: &InstallOptions) -> Vec<String> {
    match vendor {
        Vendor::Nvidia => {
            let mut args = vec!["-s".to_string()];
            if options.clean {
                args.push("-clean".to_string());
            }
            args.push("-noreboot".to_string());
            args
        }
        Vendor::Amd => vec!["-install".to_string()],
        Vendor::Intel => vec!["--overwrite".to_string(), "-s".to_string()],
        Vendor::Unknown => {
            let mut args = vec!["-s".to_string()];
            if options.clean {
                args.push("-clean".to_string());
            }
            args
        }
    }
}

/// Launch the downloaded installer with elevation.
///
/// Returns `Some(exit_code)` when the command waits for the installer to finish
/// (`silent` mode), or `None` when the interactive installer was launched.
pub fn launch_installer(
    path: &Path,
    options: &InstallOptions,
    vendor: Vendor,
) -> AppResult<Option<i32>> {
    if !path.exists() {
        return Err(AppError::msg(format!(
            "Installer not found: {}",
            path.display()
        )));
    }

    #[cfg(not(windows))]
    {
        let _ = (options, vendor);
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
            let args = installer_silent_args(vendor, options);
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
            driver_file_name(&driver, Vendor::Nvidia),
            "621.47-desktop-win10-win11-64bit-international-dch-whql.exe"
        );
        let fallback = sample_driver("https://example.com/download?id=1");
        assert_eq!(
            driver_file_name(&fallback, Vendor::Nvidia),
            "nvidia-driver-621.47.exe"
        );
        assert_eq!(
            driver_file_name(&fallback, Vendor::Amd),
            "amd-driver-621.47.exe"
        );
        assert_eq!(
            driver_file_name(&fallback, Vendor::Intel),
            "intel-driver-621.47.exe"
        );
        let mut amd = sample_driver("https://example.com/download?id=1");
        amd.version = "32.0.32031.5009".into();
        amd.download_url =
            "https://drivers.amd.com/drivers/whql-amd-software-adrenalin-edition-26.12.1-win11-a.exe"
                .into();
        assert_eq!(
            driver_file_name(&amd, Vendor::Amd),
            "whql-amd-software-adrenalin-edition-26.12.1-win11-a.exe"
        );
    }

    #[test]
    fn builds_vendor_specific_silent_installer_arguments() {
        let silent = InstallOptions {
            silent: true,
            clean: false,
        };
        assert_eq!(
            installer_silent_args(Vendor::Nvidia, &silent),
            vec!["-s", "-noreboot"]
        );
        let clean = InstallOptions {
            silent: true,
            clean: true,
        };
        assert_eq!(
            installer_silent_args(Vendor::Nvidia, &clean),
            vec!["-s", "-clean", "-noreboot"]
        );
        assert_eq!(
            installer_silent_args(Vendor::Amd, &silent),
            vec!["-install"]
        );
        assert_eq!(
            installer_silent_args(Vendor::Intel, &silent),
            vec!["--overwrite", "-s"]
        );
    }

    #[test]
    fn compares_versions_by_vendor() {
        let (status, message) =
            compare_driver_versions(Vendor::Amd, "32.0.32031.5009", "32.0.32031.5009");
        assert_eq!(status, UpdateStatus::UpToDate);
        assert_eq!(message, None);

        let (status, message) =
            compare_driver_versions(Vendor::Amd, "32.0.31000.1000", "32.0.32031.5009");
        assert_eq!(status, UpdateStatus::UpdateAvailable);
        assert_eq!(
            message.as_deref(),
            Some("Update available: 32.0.31000.1000 -> 32.0.32031.5009")
        );

        let (status, _) = compare_driver_versions(Vendor::Intel, "32.0.101.7095", "32.0.101.9261");
        assert_eq!(status, UpdateStatus::UpdateAvailable);

        let (status, message) = compare_driver_versions(Vendor::Nvidia, "32.0.16.2147", "621.47");
        assert_eq!(status, UpdateStatus::UpToDate);
        assert_eq!(message, None);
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

    #[test]
    fn cancels_download_and_cleans_up_partial_file() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let payload = b"partial-driver-bytes".repeat(64);
        let payload_len = payload.len();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request_buf = [0u8; 2048];
            let _ = stream.read(&mut request_buf);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload_len
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.write_all(&payload);
        });

        let dir = std::env::temp_dir().join(format!("gpupdate-cancel-test-{}", std::process::id()));
        let destination = dir.join("cancelled.bin");
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap();
        let cancel = AtomicBool::new(false);
        let err = download_file_cancellable(
            &client,
            &format!("http://{addr}/file.bin"),
            &destination,
            &cancel,
            |downloaded, _| {
                if downloaded > 0 {
                    cancel.store(true, AtomicOrdering::Relaxed);
                }
            },
        )
        .unwrap_err();
        server.join().unwrap();
        assert_eq!(err.to_string(), DOWNLOAD_CANCELLED_MESSAGE);
        assert!(!destination.exists());
        assert!(!dir.join("cancelled.bin.part").exists());

        let pre_cancelled = AtomicBool::new(true);
        let err = download_file_cancellable(
            &client,
            "http://127.0.0.1:1/unused",
            &destination,
            &pre_cancelled,
            |_, _| {},
        )
        .unwrap_err();
        assert_eq!(err.to_string(), DOWNLOAD_CANCELLED_MESSAGE);
        let _ = fs::remove_dir_all(&dir);
    }
}
