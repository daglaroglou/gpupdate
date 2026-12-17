#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(any(windows, not(target_os = "linux")))]
use crate::error::AppError;
use crate::error::AppResult;
#[cfg(windows)]
use crate::sysutil::hidden_command;
use crate::version::{DriverVersion, NumericVersion};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Vendor {
    Nvidia,
    Amd,
    Intel,
    Unknown,
}

impl Vendor {
    pub fn from_pci_id(vendor_id: Option<&str>) -> Self {
        match vendor_id.map(|v| v.to_ascii_uppercase()).as_deref() {
            Some("10DE") => Vendor::Nvidia,
            Some("1002") => Vendor::Amd,
            Some("8086") => Vendor::Intel,
            _ => Vendor::Unknown,
        }
    }

    pub fn from_name(name: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        if lower.contains("nvidia") {
            Vendor::Nvidia
        } else if lower.contains("amd") || lower.contains("radeon") {
            Vendor::Amd
        } else if lower.contains("intel") {
            Vendor::Intel
        } else {
            Vendor::Unknown
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Vendor::Nvidia => "NVIDIA",
            Vendor::Amd => "AMD",
            Vendor::Intel => "Intel",
            Vendor::Unknown => "Unknown",
        }
    }

    pub fn supports_auto_update(self) -> bool {
        matches!(self, Vendor::Nvidia | Vendor::Amd | Vendor::Intel)
    }

    pub fn download_url(self) -> Option<&'static str> {
        match self {
            Vendor::Nvidia => Some("https://www.nvidia.com/en-us/drivers/"),
            Vendor::Amd => Some("https://www.amd.com/en/support/download/drivers.html"),
            Vendor::Intel => {
                Some("https://www.intel.com/content/www/us/en/download-center/home.html")
            }
            Vendor::Unknown => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Gpu {
    /// 1-based index in the detected GPU list.
    pub index: usize,
    pub name: String,
    pub vendor: Vendor,
    pub vendor_id: Option<String>,
    pub device_id: Option<String>,
    pub subsystem_id: Option<String>,
    pub subvendor_id: Option<String>,
    pub pnp_id: String,
    pub adapter_compatibility: String,
    pub driver_version: String,
    pub driver_date: Option<String>,
    pub physical: bool,
}

impl Gpu {
    pub fn is_nvidia(&self) -> bool {
        self.vendor == Vendor::Nvidia
    }

    /// Normalised NVIDIA marketing version (e.g. `621.47`) from the Windows
    /// driver version `32.0.16.2147`.
    pub fn normalized_nvidia_version(&self) -> Option<String> {
        if self.is_nvidia() {
            DriverVersion::normalize(&self.driver_version)
        } else {
            None
        }
    }

    /// Normalised installed driver version for display and comparison.
    ///
    /// NVIDIA marketing versions are converted from Windows driver versions,
    /// while AMD and Intel report multi-part numeric versions as-is.
    pub fn normalized_driver_version(&self) -> Option<String> {
        match self.vendor {
            Vendor::Nvidia => self.normalized_nvidia_version(),
            Vendor::Amd | Vendor::Intel => {
                NumericVersion::parse(self.driver_version.trim()).map(|version| version.to_string())
            }
            Vendor::Unknown => None,
        }
    }

    pub fn vendor_support_message(&self) -> String {
        if !self.physical {
            return "Virtual display adapter - driver updates are managed by its host software."
                .to_string();
        }
        match self.vendor.download_url() {
            Some(url) if self.vendor.supports_auto_update() => format!(
                "Automatic driver updates are not available for {} GPUs in this environment. Download drivers from {url}",
                self.vendor.label()
            ),
            Some(url) => format!(
                "Automatic driver lookup is not available for {} GPUs. Download drivers from {url}",
                self.vendor.label()
            ),
            None => "Automatic driver lookup is not available for this GPU vendor.".to_string(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawGpu {
    #[serde(rename = "Name")]
    name: Option<String>,
    #[serde(rename = "DriverVersion")]
    driver_version: Option<String>,
    #[serde(rename = "DriverDate")]
    driver_date: Option<String>,
    #[serde(rename = "AdapterCompatibility")]
    adapter_compatibility: Option<String>,
    #[serde(rename = "PNPDeviceID")]
    pnp_device_id: Option<String>,
}

const DETECT_SCRIPT: &str = r#"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8;
$ErrorActionPreference = 'Stop';
$gpus = @(Get-CimInstance Win32_VideoController | ForEach-Object {
    [pscustomobject]@{
        Name = $_.Name
        DriverVersion = $_.DriverVersion
        DriverDate = if ($_.DriverDate) { $_.DriverDate.ToString('yyyy-MM-dd') } else { '' }
        AdapterCompatibility = $_.AdapterCompatibility
        PNPDeviceID = $_.PNPDeviceID
    }
});
ConvertTo-Json -InputObject $gpus -Compress -Depth 3
"#;

/// Detect display adapters. Virtual/software adapters are included in the raw
/// result with `physical = false`.
pub fn detect_gpus() -> AppResult<Vec<Gpu>> {
    #[cfg(windows)]
    {
        let output = hidden_command("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                DETECT_SCRIPT,
            ])
            .output()
            .map_err(|e| {
                AppError::msg(format!("Failed to run PowerShell for GPU detection: {e}"))
            })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(AppError::PowerShell(stderr.trim().to_string()));
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        parse_gpu_json(stdout.trim())
    }

    #[cfg(target_os = "linux")]
    {
        crate::linux::detect_linux_gpus()
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Err(AppError::msg(
            "GPU detection is implemented for Windows and Linux only.",
        ))
    }
}

fn parse_gpu_json(json: &str) -> AppResult<Vec<Gpu>> {
    if json.trim().is_empty() {
        return Ok(Vec::new());
    }

    let value: serde_json::Value = serde_json::from_str(json)?;
    let raw_gpus: Vec<RawGpu> = match value {
        serde_json::Value::Array(_) => serde_json::from_value(value)?,
        serde_json::Value::Object(_) => vec![serde_json::from_value(value)?],
        serde_json::Value::Null => Vec::new(),
        _ => Vec::new(),
    };

    let mut gpus = Vec::new();
    for raw in raw_gpus {
        let name = raw.name.unwrap_or_default().trim().to_string();
        let pnp_id = raw.pnp_device_id.unwrap_or_default().trim().to_string();
        if name.is_empty() && pnp_id.is_empty() {
            continue;
        }

        let (vendor_id, device_id, subsystem_id, subvendor_id) = parse_pnp_id(&pnp_id);
        let vendor = {
            let from_id = Vendor::from_pci_id(vendor_id.as_deref());
            if from_id == Vendor::Unknown {
                Vendor::from_name(&format!(
                    "{} {}",
                    name,
                    raw.adapter_compatibility.as_deref().unwrap_or("")
                ))
            } else {
                from_id
            }
        };
        let physical = pnp_id.to_ascii_uppercase().starts_with("PCI\\");

        gpus.push(Gpu {
            index: 0,
            name,
            vendor,
            vendor_id,
            device_id,
            subsystem_id,
            subvendor_id,
            pnp_id,
            adapter_compatibility: raw
                .adapter_compatibility
                .unwrap_or_default()
                .trim()
                .to_string(),
            driver_version: raw.driver_version.unwrap_or_default().trim().to_string(),
            driver_date: raw
                .driver_date
                .map(|d| d.trim().to_string())
                .filter(|d| !d.is_empty()),
            physical,
        });
    }

    reindex(&mut gpus);
    Ok(gpus)
}

pub fn reindex(gpus: &mut [Gpu]) {
    for (i, gpu) in gpus.iter_mut().enumerate() {
        gpu.index = i + 1;
    }
}

/// Returns `(vendor_id, device_id, subsystem_id, subvendor_id)` parsed from a
/// PNP device id such as
/// `PCI\VEN_10DE&DEV_2504&SUBSYS_263019DA&REV_A1\4&...`.
fn parse_pnp_id(
    pnp_id: &str,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    let upper = pnp_id.to_ascii_uppercase();
    let vendor_id = extract_hex_after(&upper, "VEN_");
    let device_id = extract_hex_after(&upper, "DEV_");
    let subsys = extract_hex_after(&upper, "SUBSYS_");
    let (subsystem_id, subvendor_id) = match subsys {
        Some(s) if s.len() == 8 => (Some(s[0..4].to_string()), Some(s[4..8].to_string())),
        _ => (None, None),
    };
    (vendor_id, device_id, subsystem_id, subvendor_id)
}

fn extract_hex_after(input: &str, marker: &str) -> Option<String> {
    let start = input.find(marker)? + marker.len();
    let rest = &input[start..];
    let value: String = rest.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
    if value.is_empty() { None } else { Some(value) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pnp_device_ids() {
        let pnp = r"PCI\VEN_10DE&DEV_2504&SUBSYS_263019DA&REV_A1\4&212EBC66&0&0008";
        let (ven, dev, subsys, subven) = parse_pnp_id(pnp);
        assert_eq!(ven.as_deref(), Some("10DE"));
        assert_eq!(dev.as_deref(), Some("2504"));
        assert_eq!(subsys.as_deref(), Some("2630"));
        assert_eq!(subven.as_deref(), Some("19DA"));
        assert_eq!(Vendor::from_pci_id(ven.as_deref()), Vendor::Nvidia);
    }

    #[test]
    fn parses_gpu_json_and_filters_flags() {
        let json = r#"[
            {"Name":"MuMuPlayer Virtual Display Adapter","DriverVersion":"22.3.52.447","DriverDate":"2026-08-19","AdapterCompatibility":"MuMuPlayer","PNPDeviceID":"ROOT\\DISPLAY\\0000"},
            {"Name":"NVIDIA GeForce RTX 3060","DriverVersion":"32.0.16.2147","DriverDate":"2026-11-28","AdapterCompatibility":"NVIDIA","PNPDeviceID":"PCI\\VEN_10DE&DEV_2504&SUBSYS_263019DA&REV_A1\\4&212EBC66&0&0008"}
        ]"#;
        let gpus = parse_gpu_json(json).unwrap();
        assert_eq!(gpus.len(), 2);
        assert!(!gpus[0].physical);
        assert_eq!(gpus[0].vendor, Vendor::Unknown);
        assert!(gpus[1].physical);
        assert_eq!(gpus[1].vendor, Vendor::Nvidia);
        assert_eq!(gpus[1].device_id.as_deref(), Some("2504"));
        assert_eq!(
            gpus[1].normalized_nvidia_version().as_deref(),
            Some("621.47")
        );
        assert_eq!(gpus[1].index, 2);
    }
}
