#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::gpu::Vendor;
use crate::sysutil::format_bytes;
use crate::version::{DriverVersion, NumericVersion};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DistroFamily {
    Arch,
    Debian,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Distro {
    pub id: String,
    pub pretty_name: String,
    pub family: DistroFamily,
}

impl Distro {
    pub fn name(&self) -> String {
        if self.pretty_name.trim().is_empty() {
            self.id.clone()
        } else {
            self.pretty_name.clone()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageManager {
    Pacman,
    Apt,
}

impl PackageManager {
    pub fn from_family(family: DistroFamily) -> Option<Self> {
        match family {
            DistroFamily::Arch => Some(Self::Pacman),
            DistroFamily::Debian => Some(Self::Apt),
            DistroFamily::Unsupported => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pacman => "pacman",
            Self::Apt => "apt",
        }
    }

    pub fn driver_guide_url(self, vendor: Vendor) -> &'static str {
        match vendor {
            Vendor::Nvidia => match self {
                Self::Pacman => "https://wiki.archlinux.org/title/NVIDIA",
                Self::Apt => "https://wiki.debian.org/NvidiaGraphicsDrivers",
            },
            Vendor::Amd => match self {
                Self::Pacman => "https://wiki.archlinux.org/title/AMDGPU",
                Self::Apt => "https://wiki.debian.org/AtiHowTo",
            },
            Vendor::Intel => match self {
                Self::Pacman => "https://wiki.archlinux.org/title/Intel_graphics",
                Self::Apt => "https://wiki.debian.org/IntelGraphics",
            },
            Vendor::Unknown => match self {
                Self::Pacman => "https://wiki.archlinux.org/title/Graphics",
                Self::Apt => "https://wiki.debian.org/GraphicsCard",
            },
        }
    }
}

/// A Linux driver package stack selected for installation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverPackage {
    pub manager: PackageManager,
    pub package: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_packages: Vec<String>,
    pub candidate_version: String,
    pub candidate_package_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_package_version: Option<String>,
    pub distro_id: String,
    pub distro_name: String,
}

impl DriverPackage {
    pub fn packages(&self) -> Vec<String> {
        let mut packages = vec![self.package.clone()];
        packages.extend(self.extra_packages.iter().cloned());
        packages
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageCandidate {
    pub target: DriverPackage,
    pub description: String,
    pub size: Option<String>,
    pub release_date: Option<String>,
}

/// Parse the `KEY=VALUE` entries of an `os-release` file.
pub fn parse_os_release(content: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().trim_start_matches("export ").trim();
        if key.is_empty() {
            continue;
        }
        map.insert(key.to_string(), unquote_os_release(value.trim()));
    }
    map
}

fn unquote_os_release(value: &str) -> String {
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        let inner = &value[1..value.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else {
                out.push(ch);
            }
        }
        out
    } else if value.len() >= 2 && value.starts_with('\'') && value.ends_with('\'') {
        value[1..value.len() - 1].to_string()
    } else {
        value.to_string()
    }
}

pub fn classify_distro(id: &str, id_like: &str) -> DistroFamily {
    let id = id.trim().to_ascii_lowercase();
    let like_tokens: Vec<String> = id_like
        .split_whitespace()
        .map(|token| token.to_ascii_lowercase())
        .collect();

    let is_arch = id == "arch" || like_tokens.iter().any(|token| token == "arch");
    let is_debian = matches!(id.as_str(), "debian" | "ubuntu")
        || like_tokens
            .iter()
            .any(|token| token == "debian" || token == "ubuntu");

    if is_arch {
        DistroFamily::Arch
    } else if is_debian {
        DistroFamily::Debian
    } else {
        DistroFamily::Unsupported
    }
}

pub fn distro_from_content(
    os_release: Option<&str>,
    has_arch_release: bool,
    has_debian_version: bool,
) -> Distro {
    let values = os_release.map(parse_os_release).unwrap_or_default();
    let id = values.get("ID").cloned().unwrap_or_default();
    let id_like = values.get("ID_LIKE").cloned().unwrap_or_default();
    let pretty_name = values
        .get("PRETTY_NAME")
        .or_else(|| values.get("NAME"))
        .cloned()
        .unwrap_or_default();

    let mut family = classify_distro(&id, &id_like);
    let mut effective_id = id.clone();
    if family == DistroFamily::Unsupported {
        if has_arch_release {
            family = DistroFamily::Arch;
            if effective_id.is_empty() {
                effective_id = "arch".to_string();
            }
        } else if has_debian_version {
            family = DistroFamily::Debian;
            if effective_id.is_empty() {
                effective_id = "debian".to_string();
            }
        }
    }
    if effective_id.is_empty() {
        effective_id = "linux".to_string();
    }
    let pretty_name = if pretty_name.is_empty() {
        effective_id.clone()
    } else {
        pretty_name
    };

    Distro {
        id: effective_id,
        pretty_name,
        family,
    }
}

pub fn detect_distro() -> Distro {
    let os_release = fs::read_to_string("/etc/os-release")
        .or_else(|_| fs::read_to_string("/usr/lib/os-release"))
        .ok();
    let has_arch_release = Path::new("/etc/arch-release").exists();
    let has_debian_version = Path::new("/etc/debian_version").exists();
    distro_from_content(os_release.as_deref(), has_arch_release, has_debian_version)
}

fn parse_installed_pairs(output: &str) -> Vec<(String, String)> {
    output
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let name = parts.next()?;
            let version = parts.next()?;
            Some((name.to_string(), version.to_string()))
        })
        .collect()
}

fn is_arch_driver_package(name: &str) -> bool {
    if matches!(
        name,
        "nvidia"
            | "nvidia-lts"
            | "nvidia-dkms"
            | "nvidia-open"
            | "nvidia-open-dkms"
            | "nvidia-open-lts"
    ) {
        return true;
    }
    // Legacy branches such as nvidia-470xx-dkms.
    if let Some(rest) = name.strip_prefix("nvidia-")
        && let Some(branch) = rest.strip_suffix("-dkms")
    {
        return branch.ends_with("xx")
            && branch.len() > 2
            && branch[..branch.len() - 2]
                .chars()
                .all(|c| c.is_ascii_digit());
    }
    false
}

pub fn arch_headers_package(kernel_release: &str) -> Option<&'static str> {
    let release = kernel_release.trim();
    if release.ends_with("-lts") {
        Some("linux-lts-headers")
    } else if release.ends_with("-zen") {
        Some("linux-zen-headers")
    } else if release.ends_with("-hardened") {
        Some("linux-hardened-headers")
    } else if release.ends_with("-rt") {
        Some("linux-rt-headers")
    } else if release.contains("-arch") {
        Some("linux-headers")
    } else {
        None
    }
}

fn installed_has(installed: &[(String, String)], name: &str) -> bool {
    installed
        .iter()
        .any(|(installed_name, _)| installed_name == name)
}

fn installed_version_for(
    installed: &[(String, String)],
    primary: &str,
    fallbacks: &[&str],
) -> Option<String> {
    if let Some((_, version)) = installed.iter().find(|(name, _)| name == primary) {
        return Some(version.clone());
    }
    for fallback in fallbacks {
        if let Some((_, version)) = installed.iter().find(|(name, _)| name == fallback) {
            return Some(version.clone());
        }
    }
    None
}

/// Choose the Arch driver package stack for the given vendor.
///
/// NVIDIA keeps the kernel-flavour-aware selection, while AMD and Intel use
/// the Mesa userspace graphics stack.
pub fn choose_arch_driver_packages(
    kernel_release: &str,
    installed: &[(String, String)],
    vendor: Vendor,
) -> (String, Vec<String>) {
    match vendor {
        Vendor::Nvidia | Vendor::Unknown => choose_arch_packages(kernel_release, installed),
        Vendor::Amd => (
            "mesa".to_string(),
            vec!["vulkan-radeon".to_string(), "libva-mesa-driver".to_string()],
        ),
        Vendor::Intel => {
            let mut extras = vec!["vulkan-intel".to_string()];
            let va_driver = if installed_has(installed, "intel-media-driver-non-free") {
                "intel-media-driver-non-free"
            } else if installed_has(installed, "libva-mesa-driver")
                && !installed_has(installed, "intel-media-driver")
            {
                "libva-mesa-driver"
            } else {
                "intel-media-driver"
            };
            extras.push(va_driver.to_string());
            ("mesa".to_string(), extras)
        }
    }
}

/// Choose the Arch NVIDIA driver package, preferring an already installed
/// driver package and otherwise matching the running kernel flavour.
pub fn choose_arch_packages(
    kernel_release: &str,
    installed: &[(String, String)],
) -> (String, Vec<String>) {
    const PREFERRED: &[&str] = &[
        "nvidia-open-dkms",
        "nvidia-open-lts",
        "nvidia-open",
        "nvidia-dkms",
        "nvidia-lts",
        "nvidia",
    ];

    let mut selected = PREFERRED
        .iter()
        .find(|candidate| {
            installed
                .iter()
                .any(|(name, _)| name == **candidate && is_arch_driver_package(name))
        })
        .map(|name| name.to_string());

    if selected.is_none() {
        let mut legacy: Vec<&String> = installed
            .iter()
            .map(|(name, _)| name)
            .filter(|name| is_arch_driver_package(name) && !PREFERRED.contains(&name.as_str()))
            .collect();
        legacy.sort();
        selected = legacy.first().map(|name| (*name).clone());
    }

    let package = selected.unwrap_or_else(|| {
        let release = kernel_release.trim();
        if release.ends_with("-lts") {
            "nvidia-lts".to_string()
        } else if release.ends_with("-zen")
            || release.ends_with("-hardened")
            || release.ends_with("-rt")
            || release.ends_with("-custom")
        {
            "nvidia-dkms".to_string()
        } else {
            "nvidia".to_string()
        }
    });

    let mut extra_packages = Vec::new();
    if package.ends_with("-dkms")
        && let Some(headers) = arch_headers_package(kernel_release)
        && !installed.iter().any(|(name, _)| name == headers)
    {
        extra_packages.push(headers.to_string());
    }

    (package, extra_packages)
}

fn is_apt_installed_driver_package(name: &str) -> bool {
    if name == "nvidia-driver" {
        return true;
    }
    let Some(rest) = name.strip_prefix("nvidia-driver-") else {
        return false;
    };
    let mut tokens = rest.split('-');
    let Some(branch) = tokens.next() else {
        return false;
    };
    if branch.is_empty() || !branch.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    tokens.all(|token| token == "server" || token == "open")
}

fn apt_branch_number(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("nvidia-driver-")?;
    if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

/// Choose the Debian/Ubuntu NVIDIA driver package, preferring an installed
/// package and otherwise selecting `nvidia-driver` or the newest available
/// versioned branch package.
pub fn choose_apt_package(installed: &[(String, String)], available: &[String]) -> String {
    let installed_names: Vec<&String> = installed
        .iter()
        .map(|(name, _)| name)
        .filter(|name| is_apt_installed_driver_package(name))
        .collect();

    if !installed_names.is_empty() {
        let meta = installed_names
            .iter()
            .find(|name| name.as_str() == "nvidia-driver");
        if let Some(meta) = meta {
            return (*meta).clone();
        }
        let mut sorted = installed_names.clone();
        sorted.sort_by(|a, b| {
            let branch_a = a
                .strip_prefix("nvidia-driver-")
                .and_then(|r| r.split('-').next())
                .and_then(|n| n.parse::<u32>().ok())
                .unwrap_or(0);
            let branch_b = b
                .strip_prefix("nvidia-driver-")
                .and_then(|r| r.split('-').next())
                .and_then(|n| n.parse::<u32>().ok())
                .unwrap_or(0);
            branch_b.cmp(&branch_a).then_with(|| a.cmp(b))
        });
        return sorted[0].clone();
    }

    if available.iter().any(|name| name == "nvidia-driver") {
        return "nvidia-driver".to_string();
    }

    let mut branches: Vec<(u32, &String)> = available
        .iter()
        .filter_map(|name| apt_branch_number(name).map(|branch| (branch, name)))
        .collect();
    branches.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    branches
        .first()
        .map(|(_, name)| (*name).clone())
        .unwrap_or_else(|| "nvidia-driver".to_string())
}

fn choose_apt_driver_packages_for_vendor(
    installed: &[(String, String)],
    available: &[String],
    vendor: Vendor,
) -> (String, Vec<String>) {
    let available_has = |name: &str| available.iter().any(|candidate| candidate == name);
    match vendor {
        Vendor::Nvidia | Vendor::Unknown => (choose_apt_package(installed, available), Vec::new()),
        Vendor::Amd => {
            let mut extras = Vec::new();
            for name in ["mesa-vulkan-drivers", "mesa-va-drivers"] {
                if available_has(name) {
                    extras.push(name.to_string());
                }
            }
            ("libgl1-mesa-dri".to_string(), extras)
        }
        Vendor::Intel => {
            let mut extras = Vec::new();
            for name in ["mesa-vulkan-drivers", "mesa-va-drivers"] {
                if available_has(name) {
                    extras.push(name.to_string());
                }
            }

            let mut add_driver = |name: &str| {
                if available_has(name) && !extras.iter().any(|existing| existing == name) {
                    extras.push(name.to_string());
                }
            };

            if installed_has(installed, "intel-media-va-driver-non-free")
                && available_has("intel-media-va-driver-non-free")
            {
                add_driver("intel-media-va-driver-non-free");
            } else if available_has("intel-media-va-driver") {
                add_driver("intel-media-va-driver");
            } else if available_has("i965-va-driver") {
                add_driver("i965-va-driver");
            }

            if installed_has(installed, "intel-media-va-driver-non-free") {
                add_driver("intel-media-va-driver-non-free");
            }
            if installed_has(installed, "i965-va-driver") {
                add_driver("i965-va-driver");
            }
            if installed_has(installed, "intel-gpu-tools") {
                add_driver("intel-gpu-tools");
            }
            ("libgl1-mesa-dri".to_string(), extras)
        }
    }
}

#[cfg(test)]
pub fn choose_apt_driver_packages(
    installed: &[(String, String)],
    available: &[String],
    vendor: Vendor,
) -> (String, Vec<String>) {
    choose_apt_driver_packages_for_vendor(installed, available, vendor)
}

/// Normalise a distro package version such as `570.124.04-1`,
/// `1:535.183.01-1~deb12u1`, or Mesa `26.3.5+dfsg1-1` into a comparable
/// driver version for the given vendor.
pub fn normalize_package_version(raw: &str, vendor: Vendor) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_epoch = match trimmed.split_once(':') {
        Some((epoch, rest)) if !epoch.is_empty() && epoch.chars().all(|c| c.is_ascii_digit()) => {
            rest
        }
        _ => trimmed,
    };
    let upstream = match without_epoch.rsplit_once('-') {
        Some((upstream, revision))
            if !upstream.is_empty()
                && revision.chars().next().is_some_and(|c| c.is_ascii_digit()) =>
        {
            upstream
        }
        _ => without_epoch,
    };
    match vendor {
        Vendor::Nvidia => DriverVersion::normalize(upstream),
        Vendor::Amd | Vendor::Intel => {
            NumericVersion::parse_loose(upstream).map(|version| version.to_string())
        }
        Vendor::Unknown => DriverVersion::normalize(upstream)
            .or_else(|| NumericVersion::parse_loose(upstream).map(|version| version.to_string())),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PacmanInfo {
    version: String,
    description: String,
    download_size: Option<String>,
    build_date: Option<String>,
}

fn parse_pacman_info(output: &str) -> Option<PacmanInfo> {
    let mut version = None;
    let mut description = String::new();
    let mut download_size = None;
    let mut build_date = None;

    for line in output.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "Version" => version = Some(value.to_string()),
            "Description" => {
                if !value.is_empty() {
                    description = value.to_string();
                }
            }
            "Download Size" if !value.is_empty() => download_size = Some(value.to_string()),
            "Build Date" if !value.is_empty() => build_date = Some(value.to_string()),
            _ => {}
        }
    }

    let version = version?;
    if version.is_empty() {
        return None;
    }
    Some(PacmanInfo {
        version,
        description,
        download_size,
        build_date,
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct AptPolicy {
    candidate: Option<String>,
}

fn parse_apt_policy(output: &str) -> AptPolicy {
    let mut candidate = None;
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(value) = trimmed.strip_prefix("Candidate:") {
            let value = value.trim();
            if !value.is_empty() && value != "(none)" {
                candidate = Some(value.to_string());
            }
        }
    }
    AptPolicy { candidate }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct AptShow {
    version: Option<String>,
    description: String,
    size: Option<u64>,
}

fn parse_apt_show(output: &str, wanted_version: Option<&str>) -> Option<AptShow> {
    let mut stanzas: Vec<AptShow> = Vec::new();
    let mut current = AptShow::default();
    let mut has_fields = false;

    let push = |current: &mut AptShow, stanzas: &mut Vec<AptShow>, has_fields: &mut bool| {
        if *has_fields {
            stanzas.push(std::mem::take(current));
            *has_fields = false;
        }
    };

    for line in output.lines() {
        if line.trim().is_empty() {
            push(&mut current, &mut stanzas, &mut has_fields);
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            // Continuation line (e.g. long description).
            if current.description.is_empty() {
                let text = line.trim();
                if !text.is_empty() {
                    current.description = text.to_string();
                }
            }
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        has_fields = true;
        let value = value.trim();
        match key.trim() {
            "Version" => current.version = Some(value.to_string()),
            "Description" => current.description = value.to_string(),
            "Size" => current.size = value.parse::<u64>().ok(),
            _ => {}
        }
    }
    push(&mut current, &mut stanzas, &mut has_fields);

    if let Some(wanted) = wanted_version
        && let Some(found) = stanzas
            .iter()
            .find(|stanza| stanza.version.as_deref() == Some(wanted))
    {
        return Some(found.clone());
    }
    stanzas.into_iter().next()
}

fn parse_dpkg_installed(output: &str) -> Vec<(String, String)> {
    output
        .lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            let status = parts.next()?.trim();
            if status != "install ok installed" {
                return None;
            }
            let name = parts.next()?.trim();
            let version = parts.next()?.trim();
            if name.is_empty() || version.is_empty() {
                return None;
            }
            Some((name.to_string(), version.to_string()))
        })
        .collect()
}

fn run_capture(program: &str, args: &[&str]) -> AppResult<String> {
    let output = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .map_err(|err| {
            AppError::msg(format!(
                "Failed to run {program}: {err}. Make sure your system package manager is available."
            ))
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = if !stderr.trim().is_empty() {
            stderr.trim().to_string()
        } else {
            stdout.trim().to_string()
        };
        return Err(AppError::msg(format!(
            "{program} {} failed: {}",
            args.join(" "),
            if detail.is_empty() {
                format!("exit code {}", output.status.code().unwrap_or(1))
            } else {
                detail
            }
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

fn query_pacman(
    distro: &Distro,
    kernel_release: &str,
    vendor: Vendor,
) -> AppResult<PackageCandidate> {
    let installed_output = run_capture("pacman", &["-Q"])?;
    let installed = parse_installed_pairs(&installed_output);
    let (package, extra_packages) = choose_arch_driver_packages(kernel_release, &installed, vendor);

    let info_output = run_capture("pacman", &["-Si", &package]).map_err(|err| {
        AppError::msg(format!(
            "{err}. Run `sudo pacman -Syu` to refresh package databases and try again."
        ))
    })?;
    let info = parse_pacman_info(&info_output)
        .ok_or_else(|| AppError::msg(format!("Could not parse `pacman -Si {package}` output.")))?;
    let candidate_version = normalize_package_version(&info.version, vendor).ok_or_else(|| {
        AppError::msg(format!(
            "Could not parse driver version from package version '{}'.",
            info.version
        ))
    })?;
    let mesa_fallbacks: &[&str] = match vendor {
        Vendor::Amd | Vendor::Intel => &["mesa", "vulkan-radeon", "vulkan-intel"],
        Vendor::Nvidia | Vendor::Unknown => &[],
    };
    let installed_package_version = installed_version_for(&installed, &package, mesa_fallbacks);

    Ok(PackageCandidate {
        target: DriverPackage {
            manager: PackageManager::Pacman,
            package,
            extra_packages,
            candidate_version,
            candidate_package_version: info.version,
            installed_package_version,
            distro_id: distro.id.clone(),
            distro_name: distro.name(),
        },
        description: info.description,
        size: info.download_size,
        release_date: info.build_date,
    })
}

fn apt_policy_candidate(package: &str) -> Option<String> {
    let output = run_capture("apt-cache", &["policy", package]).ok()?;
    parse_apt_policy(&output).candidate
}

fn query_apt(distro: &Distro, vendor: Vendor) -> AppResult<PackageCandidate> {
    let installed = Command::new("dpkg-query")
        .args(["-W", "-f=${Status}\t${Package}\t${Version}\n"])
        .env("LC_ALL", "C")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| parse_dpkg_installed(&String::from_utf8_lossy(&output.stdout)))
        .unwrap_or_default();

    let (package, extra_packages, candidate_raw) = match vendor {
        Vendor::Nvidia | Vendor::Unknown => {
            let names_output = run_capture("apt-cache", &["pkgnames", "nvidia-driver"])?;
            let available: Vec<String> = names_output
                .lines()
                .map(|line| line.trim().to_string())
                .filter(|line| !line.is_empty())
                .collect();
            let package = choose_apt_package(&installed, &available);

            let policy_output = run_capture("apt-cache", &["policy", &package])?;
            let policy = parse_apt_policy(&policy_output);
            let candidate_raw = policy.candidate.ok_or_else(|| {
                AppError::msg(format!(
                    "apt has no installation candidate for package '{package}'. \
                     Enable the non-free/restricted repository or run `sudo apt-get update`."
                ))
            })?;
            (package, Vec::new(), candidate_raw)
        }
        Vendor::Amd | Vendor::Intel => {
            const AMD_PACKAGES: &[&str] =
                &["libgl1-mesa-dri", "mesa-vulkan-drivers", "mesa-va-drivers"];
            const INTEL_PACKAGES: &[&str] = &[
                "libgl1-mesa-dri",
                "mesa-vulkan-drivers",
                "mesa-va-drivers",
                "intel-media-va-driver-non-free",
                "intel-media-va-driver",
                "i965-va-driver",
                "intel-gpu-tools",
            ];
            let candidate_packages = if vendor == Vendor::Amd {
                AMD_PACKAGES
            } else {
                INTEL_PACKAGES
            };
            let mut candidates: HashMap<&'static str, String> = HashMap::new();
            for name in candidate_packages {
                if let Some(candidate) = apt_policy_candidate(name) {
                    candidates.insert(*name, candidate);
                }
            }
            let available: Vec<String> =
                candidates.keys().map(|name| (*name).to_string()).collect();
            let (package, extra_packages) =
                choose_apt_driver_packages_for_vendor(&installed, &available, vendor);
            let candidate_raw = candidates.get(package.as_str()).cloned().ok_or_else(|| {
                AppError::msg(format!(
                    "apt has no installation candidate for package '{package}'. \
                     Run `sudo apt-get update` or enable the required graphics repositories."
                ))
            })?;
            (package, extra_packages, candidate_raw)
        }
    };

    let candidate_version = normalize_package_version(&candidate_raw, vendor).ok_or_else(|| {
        AppError::msg(format!(
            "Could not parse driver version from package version '{candidate_raw}'."
        ))
    })?;

    let show = Command::new("apt-cache")
        .args(["show", &package])
        .env("LC_ALL", "C")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| {
            let text = String::from_utf8_lossy(&output.stdout).to_string();
            parse_apt_show(&text, Some(&candidate_raw))
        });
    let (description, size) = match show {
        Some(show) => (
            show.description,
            show.size.filter(|size| *size > 0).map(format_bytes),
        ),
        None => (String::new(), None),
    };
    let mesa_fallbacks: &[&str] = match vendor {
        Vendor::Amd | Vendor::Intel => {
            &["libgl1-mesa-dri", "mesa-vulkan-drivers", "mesa-va-drivers"]
        }
        Vendor::Nvidia | Vendor::Unknown => &[],
    };
    let installed_package_version = installed_version_for(&installed, &package, mesa_fallbacks);

    Ok(PackageCandidate {
        target: DriverPackage {
            manager: PackageManager::Apt,
            package,
            extra_packages,
            candidate_version,
            candidate_package_version: candidate_raw,
            installed_package_version,
            distro_id: distro.id.clone(),
            distro_name: distro.name(),
        },
        description,
        size,
        release_date: None,
    })
}

/// Query the distribution package manager for the driver package stack
/// appropriate for the given vendor on this system.
pub fn query_package_candidate(
    distro: &Distro,
    kernel_release: &str,
    vendor: Vendor,
) -> AppResult<PackageCandidate> {
    match PackageManager::from_family(distro.family) {
        Some(PackageManager::Pacman) => query_pacman(distro, kernel_release, vendor),
        Some(PackageManager::Apt) => query_apt(distro, vendor),
        None => Err(AppError::msg(format!(
            "Linux package installation is supported on Arch-based and Debian-based distributions; detected '{}'.",
            distro.name()
        ))),
    }
}

/// Build the command lines used for a package install. When `prefix` is set
/// (for example `sudo`) it is prepended to every command.
pub fn package_commands(
    manager: PackageManager,
    packages: &[String],
    prefix: Option<&str>,
) -> Vec<Vec<String>> {
    let mut base: Vec<String> = Vec::new();
    if let Some(prefix) = prefix {
        base.push(prefix.to_string());
    }

    match manager {
        PackageManager::Pacman => {
            let mut command = base;
            command.push("pacman".to_string());
            command.push("-S".to_string());
            command.push("--needed".to_string());
            command.push("--noconfirm".to_string());
            command.extend(packages.iter().cloned());
            vec![command]
        }
        PackageManager::Apt => {
            let mut refresh = base.clone();
            refresh.push("apt-get".to_string());
            refresh.push("update".to_string());

            let mut install = base;
            install.push("apt-get".to_string());
            install.push("install".to_string());
            install.push("-y".to_string());
            install.extend(packages.iter().cloned());

            vec![refresh, install]
        }
    }
}

fn parse_effective_uid(status_content: &str) -> Option<u32> {
    for line in status_content.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            return rest.split_whitespace().next()?.parse().ok();
        }
    }
    None
}

fn current_uid() -> Option<u32> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    parse_effective_uid(&status)
}

pub fn is_root() -> bool {
    current_uid() == Some(0)
}

fn command_on_path(name: &str) -> bool {
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate: PathBuf = dir.join(name);
            if candidate.is_file() {
                return true;
            }
        }
    }
    false
}

fn elevation_prefix() -> AppResult<Option<&'static str>> {
    if is_root() {
        return Ok(None);
    }
    if command_on_path("sudo") {
        return Ok(Some("sudo"));
    }
    if command_on_path("doas") {
        return Ok(Some("doas"));
    }
    Err(AppError::msg(
        "Administrator privileges are required to install packages. \
         Run gpupdate as root or install sudo/doas.",
    ))
}

pub fn command_preview(target: &DriverPackage) -> Vec<String> {
    let prefix = elevation_prefix().ok().flatten();
    package_commands(target.manager, &target.packages(), prefix)
        .into_iter()
        .map(|command| command.join(" "))
        .collect()
}

/// Install a driver package using the system package manager. Output is
/// inherited from the terminal so authentication and package progress remain
/// visible.
pub fn install_package(
    target: &DriverPackage,
    options: &crate::updater::InstallOptions,
) -> AppResult<()> {
    if !cfg!(target_os = "linux") {
        return Err(AppError::msg(
            "Linux package installation is only available on Linux.",
        ));
    }
    let prefix = elevation_prefix()?;
    let commands = package_commands(target.manager, &target.packages(), prefix);
    for command in commands {
        let Some((program, args)) = command.split_first() else {
            continue;
        };
        let mut child = Command::new(program);
        child.args(args);
        if target.manager == PackageManager::Apt && options.silent {
            child.env("DEBIAN_FRONTEND", "noninteractive");
        }
        let status = child.status().map_err(|err| {
            AppError::msg(format!("Failed to run '{}': {err}", command.join(" ")))
        })?;
        if !status.success() {
            return Err(AppError::PackageManagerFailed {
                command: command.join(" "),
                code: status.code().unwrap_or(1),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quoted_os_release_values() {
        let content = r#"
PRETTY_NAME="EndeavourOS Linux"
NAME='EndeavourOS'
ID=endeavouros
ID_LIKE="arch"
VERSION="24.06 \"Gemini\""
"#;
        let map = parse_os_release(content);
        assert_eq!(map.get("ID").map(String::as_str), Some("endeavouros"));
        assert_eq!(map.get("ID_LIKE").map(String::as_str), Some("arch"));
        assert_eq!(map.get("NAME").map(String::as_str), Some("EndeavourOS"));
        assert_eq!(
            map.get("VERSION").map(String::as_str),
            Some("24.06 \"Gemini\"")
        );
    }

    #[test]
    fn classifies_arch_and_debian_families() {
        assert_eq!(classify_distro("arch", ""), DistroFamily::Arch);
        assert_eq!(classify_distro("manjaro", "arch"), DistroFamily::Arch);
        assert_eq!(classify_distro("debian", ""), DistroFamily::Debian);
        assert_eq!(classify_distro("ubuntu", "debian"), DistroFamily::Debian);
        assert_eq!(
            classify_distro("linuxmint", "ubuntu debian"),
            DistroFamily::Debian
        );
        assert_eq!(classify_distro("pop", "ubuntu"), DistroFamily::Debian);
        assert_eq!(classify_distro("fedora", "rhel"), DistroFamily::Unsupported);
    }

    #[test]
    fn detects_family_with_version_marker_fallback() {
        let arch = distro_from_content(
            Some("ID=cachyos\nID_LIKE=arch\nPRETTY_NAME=\"CachyOS Linux\"\n"),
            false,
            false,
        );
        assert_eq!(arch.family, DistroFamily::Arch);
        assert_eq!(arch.pretty_name, "CachyOS Linux");

        let fallback = distro_from_content(None, false, true);
        assert_eq!(fallback.family, DistroFamily::Debian);
        assert_eq!(fallback.id, "debian");

        let unsupported =
            distro_from_content(Some("ID=fedora\nPRETTY_NAME=\"Fedora\"\n"), false, false);
        assert_eq!(unsupported.family, DistroFamily::Unsupported);
    }

    #[test]
    fn chooses_arch_package_by_installed_package_and_kernel() {
        let installed_nvidia = vec![("nvidia".to_string(), "570.86.16-1".to_string())];
        assert_eq!(
            choose_arch_packages("6.12.1-arch1-1", &installed_nvidia),
            ("nvidia".to_string(), Vec::new())
        );

        let installed_open_dkms = vec![("nvidia-open-dkms".to_string(), "570.86.16-1".to_string())];
        let (package, extra) = choose_arch_packages("6.12.1-zen1-1-zen", &installed_open_dkms);
        assert_eq!(package, "nvidia-open-dkms");
        assert_eq!(extra, vec!["linux-zen-headers".to_string()]);

        assert_eq!(
            choose_arch_packages("6.6.64-1-lts", &[]),
            ("nvidia-lts".to_string(), Vec::new())
        );
        assert_eq!(
            choose_arch_packages("6.12.1-zen1-1-zen", &[]),
            (
                "nvidia-dkms".to_string(),
                vec!["linux-zen-headers".to_string()]
            )
        );
        assert_eq!(
            choose_arch_packages("6.12.1-arch1-1", &[]),
            ("nvidia".to_string(), Vec::new())
        );

        let headers_installed = vec![("linux-zen-headers".to_string(), "6.12.1-1".to_string())];
        assert_eq!(
            choose_arch_packages("6.12.1-zen1-1-zen", &headers_installed),
            ("nvidia-dkms".to_string(), Vec::new())
        );
        let legacy = vec![("nvidia-470xx-dkms".to_string(), "470.256.02-1".to_string())];
        let (package, extra) = choose_arch_packages("6.12.1-arch1-1", &legacy);
        assert_eq!(package, "nvidia-470xx-dkms");
        assert_eq!(extra, vec!["linux-headers".to_string()]);
    }

    #[test]
    fn chooses_apt_package_from_installed_or_available() {
        let available = vec![
            "nvidia-driver-bin".to_string(),
            "nvidia-driver".to_string(),
            "nvidia-driver-535".to_string(),
            "nvidia-driver-550".to_string(),
            "nvidia-driver-550-server".to_string(),
        ];
        assert_eq!(choose_apt_package(&[], &available), "nvidia-driver");

        let no_meta: Vec<String> = available
            .iter()
            .filter(|name| name.as_str() != "nvidia-driver")
            .cloned()
            .collect();
        assert_eq!(choose_apt_package(&[], &no_meta), "nvidia-driver-550");

        let installed = vec![("nvidia-driver-535".to_string(), "535.183.01-1".to_string())];
        assert_eq!(
            choose_apt_package(&installed, &available),
            "nvidia-driver-535"
        );
        let installed_open = vec![(
            "nvidia-driver-550-open".to_string(),
            "550.90.07-0ubuntu1".to_string(),
        )];
        assert_eq!(
            choose_apt_package(&installed_open, &available),
            "nvidia-driver-550-open"
        );
    }

    #[test]
    fn normalizes_package_versions() {
        assert_eq!(
            normalize_package_version("570.124.04-1", Vendor::Nvidia).as_deref(),
            Some("570.124.04")
        );
        assert_eq!(
            normalize_package_version("535.183.01-1~deb12u1", Vendor::Nvidia).as_deref(),
            Some("535.183.01")
        );
        assert_eq!(
            normalize_package_version("1:535.183.01-1~deb12u1", Vendor::Nvidia).as_deref(),
            Some("535.183.01")
        );
        assert_eq!(
            normalize_package_version("550.90.07-0ubuntu1", Vendor::Nvidia).as_deref(),
            Some("550.90.07")
        );
        assert_eq!(
            normalize_package_version("not-a-version", Vendor::Nvidia),
            None
        );
        assert_eq!(
            normalize_package_version("26.3.2-2", Vendor::Amd).as_deref(),
            Some("26.3.2")
        );
        assert_eq!(
            normalize_package_version("1:26.3.5+dfsg1-1", Vendor::Intel).as_deref(),
            Some("26.3.5")
        );
        assert_eq!(
            normalize_package_version("2.4.1+dfsg1-2", Vendor::Intel).as_deref(),
            Some("2.4.1")
        );
    }

    #[test]
    fn chooses_arch_amd_and_intel_packages() {
        assert_eq!(
            choose_arch_driver_packages("6.12.1-arch1-1", &[], Vendor::Amd),
            (
                "mesa".to_string(),
                vec!["vulkan-radeon".to_string(), "libva-mesa-driver".to_string()]
            )
        );
        let intel = choose_arch_driver_packages("6.12.1-arch1-1", &[], Vendor::Intel);
        assert_eq!(
            intel,
            (
                "mesa".to_string(),
                vec!["vulkan-intel".to_string(), "intel-media-driver".to_string()]
            )
        );
        let intel_nonfree_installed = vec![(
            "intel-media-driver-non-free".to_string(),
            "25.1.0-1".to_string(),
        )];
        let intel =
            choose_arch_driver_packages("6.12.1-arch1-1", &intel_nonfree_installed, Vendor::Intel);
        assert_eq!(intel.1, vec!["vulkan-intel", "intel-media-driver-non-free"]);
        let intel_va_mesa = vec![("libva-mesa-driver".to_string(), "26.3.2-1".to_string())];
        let intel = choose_arch_driver_packages("6.12.1-arch1-1", &intel_va_mesa, Vendor::Intel);
        assert_eq!(intel.1, vec!["vulkan-intel", "libva-mesa-driver"]);
    }

    #[test]
    fn chooses_apt_amd_and_intel_packages() {
        let available = |names: &[&str]| -> Vec<String> {
            names.iter().map(|name| (*name).to_string()).collect()
        };
        let amd_available =
            available(&["libgl1-mesa-dri", "mesa-vulkan-drivers", "mesa-va-drivers"]);
        assert_eq!(
            choose_apt_driver_packages(&[], &amd_available, Vendor::Amd),
            (
                "libgl1-mesa-dri".to_string(),
                vec![
                    "mesa-vulkan-drivers".to_string(),
                    "mesa-va-drivers".to_string()
                ]
            )
        );

        let intel_available = available(&[
            "libgl1-mesa-dri",
            "mesa-vulkan-drivers",
            "mesa-va-drivers",
            "intel-media-va-driver",
            "i965-va-driver",
            "intel-gpu-tools",
        ]);
        let (package, extras) = choose_apt_driver_packages(&[], &intel_available, Vendor::Intel);
        assert_eq!(package, "libgl1-mesa-dri");
        assert_eq!(
            extras,
            vec![
                "mesa-vulkan-drivers".to_string(),
                "mesa-va-drivers".to_string(),
                "intel-media-va-driver".to_string()
            ]
        );

        let installed_nonfree = vec![(
            "intel-media-va-driver-non-free".to_string(),
            "26.3.5+dfsg1-1".to_string(),
        )];
        let nonfree_available = available(&[
            "libgl1-mesa-dri",
            "intel-media-va-driver-non-free",
            "intel-media-va-driver",
        ]);
        let (_, extras) =
            choose_apt_driver_packages(&installed_nonfree, &nonfree_available, Vendor::Intel);
        assert_eq!(extras, vec!["intel-media-va-driver-non-free"]);
    }

    #[test]
    fn parses_pacman_metadata() {
        let output = "\
Repository      : extra
Name            : nvidia
Version         : 570.124.04-1
Description     : NVIDIA drivers for linux
Architecture    : x86_64
Download Size   : 45.12 MiB
Installed Size  : 180.00 MiB
Build Date      : Mon 17 Feb 2025 10:00:00 AM UTC
";
        let info = parse_pacman_info(output).unwrap();
        assert_eq!(info.version, "570.124.04-1");
        assert_eq!(info.description, "NVIDIA drivers for linux");
        assert_eq!(info.download_size.as_deref(), Some("45.12 MiB"));
        assert_eq!(
            info.build_date.as_deref(),
            Some("Mon 17 Feb 2025 10:00:00 AM UTC")
        );
    }

    #[test]
    fn parses_apt_policy_and_show() {
        let policy = "\
nvidia-driver:
  Installed: (none)
  Candidate: 535.183.01-1~deb12u1
  Version table:
     535.183.01-1~deb12u1 500
        500 https://deb.debian.org/debian bookworm/non-free amd64 Packages
";
        let parsed = parse_apt_policy(policy);
        assert_eq!(parsed.candidate.as_deref(), Some("535.183.01-1~deb12u1"));

        let none = "nvidia-driver:\n  Installed: (none)\n  Candidate: (none)\n";
        assert_eq!(parse_apt_policy(none).candidate, None);

        let show = "\
Package: nvidia-driver
Version: 535.183.01-1~deb12u1
Priority: optional
Size: 524288
Description: NVIDIA metapackage
 This metapackage depends on the NVIDIA driver.
";
        let info = parse_apt_show(show, Some("535.183.01-1~deb12u1")).unwrap();
        assert_eq!(info.version.as_deref(), Some("535.183.01-1~deb12u1"));
        assert_eq!(info.description, "NVIDIA metapackage");
        assert_eq!(info.size, Some(524288));
    }

    #[test]
    fn parses_dpkg_installed_packages() {
        let output = "\
install ok installed\tnvidia-driver-550\t550.90.07-0ubuntu1
deinstall ok config-files\tnvidia-driver-535\t535.183.01-1
install ok installed\tbash\t5.2-2
";
        let installed = parse_dpkg_installed(output);
        assert_eq!(
            installed,
            vec![
                (
                    "nvidia-driver-550".to_string(),
                    "550.90.07-0ubuntu1".to_string()
                ),
                ("bash".to_string(), "5.2-2".to_string())
            ]
        );
    }

    #[test]
    fn builds_package_manager_commands() {
        let packages = vec!["nvidia".to_string(), "linux-headers".to_string()];
        let pacman = package_commands(PackageManager::Pacman, &packages, Some("sudo"));
        assert_eq!(
            pacman,
            vec![vec![
                "sudo",
                "pacman",
                "-S",
                "--needed",
                "--noconfirm",
                "nvidia",
                "linux-headers"
            ]]
        );

        let apt = package_commands(PackageManager::Apt, &packages, None);
        assert_eq!(
            apt,
            vec![
                vec!["apt-get", "update"],
                vec!["apt-get", "install", "-y", "nvidia", "linux-headers"]
            ]
        );
    }

    #[test]
    fn parses_uid_from_proc_status() {
        let status =
            "Name:\tgpupdate\nUid:\t1000\t1000\t1000\t1000\nGid:\t1000\t1000\t1000\t1000\n";
        assert_eq!(parse_effective_uid(status), Some(1000));
        let root = "Uid:\t0\t0\t0\t0\n";
        assert_eq!(parse_effective_uid(root), Some(0));
        assert_eq!(parse_effective_uid("Name:\tgpupdate\n"), None);
    }
}
