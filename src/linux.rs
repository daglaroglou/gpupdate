#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use crate::error::{AppError, AppResult};
use crate::gpu::{Gpu, Vendor, reindex};
use crate::version::DriverVersion;

/// A PCI display device discovered through sysfs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PciDevice {
    pub slot: String,
    pub pci_class: u32,
    pub vendor_id: String,
    pub device_id: String,
    pub subsystem_id: Option<String>,
    pub subvendor_id: Option<String>,
    pub driver: Option<String>,
    pub boot_vga: bool,
}

fn read_trimmed(path: &Path) -> Option<String> {
    let content = fs::read_to_string(path).ok()?;
    let trimmed = content.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn parse_hex(value: &str) -> Option<u32> {
    let trimmed = value.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex.is_empty() || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

fn read_hex_id(path: &Path) -> Option<String> {
    let raw = read_trimmed(path)?;
    let value = parse_hex(&raw)?;
    Some(format!("{value:04X}"))
}

fn parse_key_values(content: &str) -> HashMap<String, String> {
    content
        .lines()
        .filter_map(|line| {
            let (key, value) = line.trim().split_once('=')?;
            Some((key.trim().to_string(), value.trim().to_string()))
        })
        .collect()
}

fn parse_pci_id_pair(value: &str) -> Option<(String, String)> {
    let (a, b) = value.trim().split_once(':')?;
    let vendor = parse_hex(a)?;
    let device = parse_hex(b)?;
    Some((format!("{vendor:04X}"), format!("{device:04X}")))
}

fn is_display_class(class_value: u32) -> bool {
    (class_value >> 16) == 0x03
}

/// Scan a sysfs PCI devices directory (normally `/sys/bus/pci/devices`) and
/// return display controllers sorted by PCI slot address.
pub fn scan_pci_devices(pci_root: &Path) -> std::io::Result<Vec<PciDevice>> {
    let mut devices = Vec::new();
    for entry in fs::read_dir(pci_root)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let slot = entry.file_name().to_string_lossy().to_string();

        let uevent = fs::read_to_string(path.join("uevent"))
            .ok()
            .map(|c| parse_key_values(&c))
            .unwrap_or_default();

        let class_value = read_trimmed(&path.join("class"))
            .as_deref()
            .and_then(parse_hex)
            .or_else(|| uevent.get("PCI_CLASS").and_then(|v| parse_hex(v)));
        let Some(class_value) = class_value else {
            continue;
        };
        if !is_display_class(class_value) {
            continue;
        }

        let uevent_ids = uevent.get("PCI_ID").and_then(|v| parse_pci_id_pair(v));
        let vendor_id = read_hex_id(&path.join("vendor"))
            .or_else(|| uevent_ids.as_ref().map(|(v, _)| v.clone()));
        let device_id = read_hex_id(&path.join("device"))
            .or_else(|| uevent_ids.as_ref().map(|(_, d)| d.clone()));
        let (Some(vendor_id), Some(device_id)) = (vendor_id, device_id) else {
            continue;
        };

        let subsystem_pair = uevent
            .get("PCI_SUBSYS_ID")
            .and_then(|v| parse_pci_id_pair(v));
        let subvendor_id = read_hex_id(&path.join("subsystem_vendor"))
            .or_else(|| subsystem_pair.as_ref().map(|(v, _)| v.clone()));
        let subsystem_id = read_hex_id(&path.join("subsystem_device"))
            .or_else(|| subsystem_pair.as_ref().map(|(_, d)| d.clone()));

        let driver = uevent
            .get("DRIVER")
            .cloned()
            .filter(|d| !d.is_empty())
            .or_else(|| {
                fs::read_link(path.join("driver")).ok().and_then(|target| {
                    target
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                })
            });

        let boot_vga = read_trimmed(&path.join("boot_vga")).is_some_and(|v| v == "1");

        devices.push(PciDevice {
            slot,
            pci_class: class_value,
            vendor_id,
            device_id,
            subsystem_id,
            subvendor_id,
            driver,
            boot_vga,
        });
    }

    devices.sort_by(|a, b| a.slot.cmp(&b.slot));
    Ok(devices)
}

/// Returns true for emulated/virtual display adapters that should be hidden by
/// default alongside Windows software adapters.
pub fn is_virtual_device(
    vendor_id: &str,
    device_id: &str,
    name: &str,
    driver: Option<&str>,
) -> bool {
    const VIRTUAL_VENDORS: &[&str] = &["1AF4", "1234", "15AD", "80EE", "1414", "1B36", "1AB8"];
    if VIRTUAL_VENDORS.contains(&vendor_id) {
        return true;
    }
    // QEMU's emulated Cirrus VGA adapter.
    if vendor_id == "1013" && device_id == "00B8" {
        return true;
    }

    if let Some(driver) = driver {
        let lower = driver.to_ascii_lowercase();
        if lower.starts_with("virtio")
            || matches!(
                lower.as_str(),
                "vmwgfx" | "qxl" | "vboxvideo" | "hyperv_drm" | "bochs" | "bochs-drm" | "cirrus"
            )
        {
            return true;
        }
    }

    let lower_name = name.to_ascii_lowercase();
    [
        "virtual",
        "virtio",
        "qxl",
        "vmware",
        "virtualbox",
        "hyper-v",
        "bochs",
        "qemu",
        "parallels",
        "cirrus",
    ]
    .iter()
    .any(|marker| lower_name.contains(marker))
}

/// Parse the quoted vendor/device strings from `lspci -mm` output.
/// Returns `(class, vendor, device)` when present.
pub fn parse_lspci_mm(line: &str) -> Option<(String, String, String)> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut escaped = false;

    for ch in line.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if in_quotes && ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            if in_quotes {
                fields.push(std::mem::take(&mut current));
            }
            in_quotes = !in_quotes;
            continue;
        }
        if in_quotes {
            current.push(ch);
        }
    }

    if fields.len() >= 3 {
        Some((fields[0].clone(), fields[1].clone(), fields[2].clone()))
    } else {
        None
    }
}

fn lspci_lookup(slot: &str) -> Option<(String, String)> {
    let output = Command::new("lspci")
        .args(["-s", slot, "-mm"])
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().find(|line| !line.trim().is_empty())?;
    let (_, vendor, device) = parse_lspci_mm(line)?;
    Some((vendor, device))
}

/// Extract an NVIDIA driver version from `/proc/driver/nvidia/version` or
/// `/sys/module/nvidia/version`.
pub fn parse_nvidia_driver_version(content: &str) -> Option<String> {
    let candidate_lines: Vec<&str> = content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let preferred: Vec<&str> = candidate_lines
        .iter()
        .copied()
        .filter(|line| line.contains("NVRM version"))
        .chain(candidate_lines.iter().copied())
        .collect();

    for line in preferred {
        for token in line.split_whitespace() {
            let trimmed = token.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.');
            let parts: Vec<&str> = trimmed.split('.').collect();
            if (2..=3).contains(&parts.len())
                && parts
                    .iter()
                    .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
                && DriverVersion::parse(trimmed).is_some()
                && parts[0].len() >= 3
            {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

pub fn kernel_release() -> Option<String> {
    read_trimmed(Path::new("/proc/sys/kernel/osrelease"))
}

fn read_sys_module_version(driver: &str) -> Option<String> {
    if driver.is_empty()
        || !driver
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
    let path = Path::new("/sys/module").join(driver).join("version");
    read_trimmed(&path)
}

fn parse_nvidia_smi_output(output: &str) -> Option<String> {
    let line = output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    let version = line.split_whitespace().next()?;
    DriverVersion::parse(version)?;
    Some(version.to_string())
}

fn nvidia_smi_version() -> Option<String> {
    let output = Command::new("nvidia-smi")
        .args(["--query-gpu=driver_version", "--format=csv,noheader"])
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_nvidia_smi_output(&String::from_utf8_lossy(&output.stdout))
}

fn resolve_driver_version(vendor: Vendor, driver: Option<&str>) -> String {
    if vendor == Vendor::Nvidia || driver == Some("nvidia") {
        if let Some(content) = fs::read_to_string("/proc/driver/nvidia/version").ok()
            && let Some(version) = parse_nvidia_driver_version(&content)
        {
            return version;
        }
        if let Some(version) = read_sys_module_version("nvidia")
            && let Some(parsed) = parse_nvidia_driver_version(&version)
        {
            return parsed;
        }
        if let Some(version) = nvidia_smi_version() {
            return version;
        }
        if driver == Some("nouveau") {
            return "nouveau".to_string();
        }
        if let Some(driver) = driver {
            return driver.to_string();
        }
        return String::new();
    }

    // AMD and Intel drivers are userspace Mesa/VA stacks; their installed
    // version is tracked by the distribution package manager, not by the
    // kernel module or kernel release.
    crate::package::installed_graphics_version(vendor).unwrap_or_default()
}

fn build_pnp_id(device: &PciDevice) -> String {
    let mut id = format!(r"PCI\VEN_{}&DEV_{}", device.vendor_id, device.device_id);
    if let (Some(subsystem), Some(subvendor)) = (&device.subsystem_id, &device.subvendor_id) {
        id.push_str(&format!("&SUBSYS_{subsystem}{subvendor}"));
    }
    id
}

fn fallback_name(vendor: Vendor, vendor_id: &str, device_id: &str) -> String {
    if vendor == Vendor::Unknown {
        format!("Display adapter ({vendor_id}:{device_id})")
    } else {
        format!("{} GPU ({vendor_id}:{device_id})", vendor.label())
    }
}

/// Detect GPUs on Linux using sysfs PCI information and optional `lspci`
/// friendly names.
pub fn detect_linux_gpus() -> AppResult<Vec<Gpu>> {
    let root = Path::new("/sys/bus/pci/devices");
    let devices = scan_pci_devices(root).map_err(|err| {
        AppError::msg(format!(
            "Failed to read PCI devices from {}: {err}",
            root.display()
        ))
    })?;

    let mut gpus = Vec::with_capacity(devices.len());
    for device in devices {
        let vendor = Vendor::from_pci_id(Some(&device.vendor_id));
        let (name, adapter_compatibility) = match lspci_lookup(&device.slot) {
            Some((vendor_name, device_name)) => {
                let name = if device_name
                    .to_ascii_lowercase()
                    .contains(&vendor_name.to_ascii_lowercase())
                {
                    device_name.clone()
                } else {
                    format!("{vendor_name} {device_name}")
                };
                (name, vendor_name)
            }
            None => (
                fallback_name(vendor, &device.vendor_id, &device.device_id),
                vendor.label().to_string(),
            ),
        };

        let physical = !is_virtual_device(
            &device.vendor_id,
            &device.device_id,
            &name,
            device.driver.as_deref(),
        );
        let driver_version = resolve_driver_version(vendor, device.driver.as_deref());

        gpus.push(Gpu {
            index: 0,
            name,
            vendor,
            vendor_id: Some(device.vendor_id.clone()),
            device_id: Some(device.device_id.clone()),
            subsystem_id: device.subsystem_id.clone(),
            subvendor_id: device.subvendor_id.clone(),
            pnp_id: build_pnp_id(&device),
            adapter_compatibility,
            driver_version,
            driver_date: None,
            physical,
        });
    }

    reindex(&mut gpus);
    Ok(gpus)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "gpupdate-linux-test-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    #[test]
    fn scans_sysfs_pci_devices_and_filters_non_display() {
        let root = temp_dir("sysfs");
        // Windows filenames cannot contain ':', so use a portable stand-in
        // there. The scanner simply records each entry name as the slot.
        let slot = |real: &str| {
            if cfg!(windows) {
                real.replace(':', "_")
            } else {
                real.to_string()
            }
        };
        let nvidia_slot = slot("0000:01:00.0");
        let nvidia = root.join(&nvidia_slot);
        write(&nvidia.join("class"), "0x030000\n");
        write(&nvidia.join("vendor"), "0x10de\n");
        write(&nvidia.join("device"), "0x2504\n");
        write(&nvidia.join("subsystem_vendor"), "0x19da\n");
        write(&nvidia.join("subsystem_device"), "0x2630\n");
        write(
            &nvidia.join("uevent"),
            "DRIVER=nvidia\nPCI_CLASS=30000\nPCI_ID=10DE:2504\nPCI_SUBSYS_ID=19DA:2630\n",
        );

        let virtual_slot = slot("0000:00:02.0");
        let virtual_gpu = root.join(&virtual_slot);
        write(&virtual_gpu.join("class"), "0x030000\n");
        write(&virtual_gpu.join("vendor"), "0x1234\n");
        write(&virtual_gpu.join("device"), "0x1111\n");
        write(
            &virtual_gpu.join("uevent"),
            "DRIVER=bochs-drm\nPCI_ID=1234:1111\n",
        );

        let audio = root.join(slot("0000:01:00.1"));
        write(&audio.join("class"), "0x040300\n");
        write(&audio.join("vendor"), "0x10de\n");
        write(&audio.join("device"), "0x228e\n");

        // IDs can also be recovered from uevent alone.
        let uevent_only_slot = slot("0000:02:00.0");
        let uevent_only = root.join(&uevent_only_slot);
        write(
            &uevent_only.join("uevent"),
            "DRIVER=amdgpu\nPCI_CLASS=30000\nPCI_ID=1002:73DF\nPCI_SUBSYS_ID=1DA2:E445\n",
        );

        let devices = scan_pci_devices(&root).unwrap();
        assert_eq!(devices.len(), 3);
        assert_eq!(devices[0].slot, virtual_slot);
        assert_eq!(devices[1].slot, nvidia_slot);
        assert_eq!(devices[1].vendor_id, "10DE");
        assert_eq!(devices[1].device_id, "2504");
        assert_eq!(devices[1].subsystem_id.as_deref(), Some("2630"));
        assert_eq!(devices[1].subvendor_id.as_deref(), Some("19DA"));
        assert_eq!(devices[1].driver.as_deref(), Some("nvidia"));
        let amd = devices.iter().find(|d| d.slot == uevent_only_slot).unwrap();
        assert_eq!(amd.vendor_id, "1002");
        assert_eq!(amd.device_id, "73DF");
        assert_eq!(amd.subvendor_id.as_deref(), Some("1DA2"));
        assert_eq!(amd.subsystem_id.as_deref(), Some("E445"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_lspci_machine_output() {
        let line = r#"0000:01:00.0 "VGA compatible controller" "NVIDIA Corporation" "GA106 [GeForce RTX 3060 Lite Hash Rate]" -r2 -p1"#;
        let (class, vendor, device) = parse_lspci_mm(line).unwrap();
        assert_eq!(class, "VGA compatible controller");
        assert_eq!(vendor, "NVIDIA Corporation");
        assert_eq!(device, "GA106 [GeForce RTX 3060 Lite Hash Rate]");
    }

    #[test]
    fn parses_nvidia_proc_version_formats() {
        let proc = "NVRM version: NVIDIA UNIX x86_64 Kernel Module  570.86.16  Tue Feb 25 09:00:00 UTC 2025\nGCC version:  gcc version 14.2.1\n";
        assert_eq!(
            parse_nvidia_driver_version(proc).as_deref(),
            Some("570.86.16")
        );
        let open = "NVRM version: NVIDIA UNIX Open Kernel Module for x86_64  570.86.16  Release Build  (builder@host)  Fri Jan 31 05:48:00 UTC 2025\n";
        assert_eq!(
            parse_nvidia_driver_version(open).as_deref(),
            Some("570.86.16")
        );
        assert_eq!(
            parse_nvidia_driver_version("570.124.04\n").as_deref(),
            Some("570.124.04")
        );
        assert_eq!(parse_nvidia_driver_version("nvidia\n"), None);
        assert_eq!(
            parse_nvidia_smi_output("570.86.16\n570.86.16\n").as_deref(),
            Some("570.86.16")
        );
        assert_eq!(parse_nvidia_smi_output("N/A\n"), None);
        assert_eq!(parse_nvidia_smi_output(""), None);
    }

    #[test]
    fn detects_virtual_adapters() {
        assert!(is_virtual_device(
            "1234",
            "1111",
            "QEMU stdvga",
            Some("bochs-drm")
        ));
        assert!(is_virtual_device(
            "1AF4",
            "1050",
            "Red Hat Virtio 1.0 GPU",
            Some("virtio-pci")
        ));
        assert!(is_virtual_device(
            "15AD",
            "0405",
            "VMware SVGA II Adapter",
            Some("vmwgfx")
        ));
        assert!(!is_virtual_device(
            "10DE",
            "2504",
            "NVIDIA Corporation GA106 [GeForce RTX 3060]",
            Some("nvidia")
        ));
        assert!(!is_virtual_device(
            "1002",
            "73DF",
            "AMD Radeon RX 6700 XT",
            Some("amdgpu")
        ));
    }

    #[test]
    fn builds_pnp_id_from_pci_ids() {
        let device = PciDevice {
            slot: "0000:01:00.0".into(),
            pci_class: 0x030000,
            vendor_id: "10DE".into(),
            device_id: "2504".into(),
            subsystem_id: Some("2630".into()),
            subvendor_id: Some("19DA".into()),
            driver: Some("nvidia".into()),
            boot_vga: true,
        };
        assert_eq!(
            build_pnp_id(&device),
            r"PCI\VEN_10DE&DEV_2504&SUBSYS_263019DA"
        );
    }

    #[test]
    fn non_nvidia_driver_version_never_returns_kernel_release() {
        // On non-Linux hosts no package manager detection is available, so the
        // lookup must yield an empty string rather than a kernel/module version.
        if !cfg!(target_os = "linux") {
            assert_eq!(resolve_driver_version(Vendor::Amd, Some("amdgpu")), "");
            assert_eq!(resolve_driver_version(Vendor::Intel, Some("i915")), "");
        }
    }
}
