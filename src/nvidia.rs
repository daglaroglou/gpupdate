use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::gpu::Gpu;
use crate::models::{NvidiaDriverResponse, url_decode};

pub const NVIDIA_AJAX_URL: &str =
    "https://gfwsl.geforce.com/services_toolkit/services/com/nvidia/services/AjaxDriverService.php";
pub const NVIDIA_DRIVERS_PAGE_URL: &str = "https://www.nvidia.com/en-us/drivers/";
/// NVIDIA OS id for 64-bit Windows 10 / Windows 11 ("Windows 11" in their API).
const WINDOWS_64_OS_ID: &str = "57";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriverInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub release_date: String,
    pub file_size: String,
    pub download_url: String,
    pub details_url: String,
    pub release_notes: String,
    #[serde(default)]
    pub is_beta: bool,
    #[serde(default)]
    pub is_whql: bool,
    #[serde(default)]
    pub product_family: Option<String>,
    #[serde(default)]
    pub os_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NvidiaCatalogEntry {
    pub product_type: String,
    pub product_series: String,
    pub product: String,
    pub psid: String,
    pub pfid: String,
    pub os_id: String,
}

#[derive(Debug, Clone, Deserialize)]
struct FeatureLookupResponse {
    #[serde(rename = "Success", default)]
    success: String,
    #[serde(default)]
    series: String,
    #[serde(default)]
    productfamily: String,
    #[serde(default)]
    platform: String,
}

#[derive(Debug, Clone)]
struct FeatureInfo {
    platform: String,
    series: String,
    product_family: String,
}

#[derive(Debug, Deserialize)]
struct RawCatalogEntry {
    #[serde(rename = "pt")]
    _pt: String,
    pst: String,
    d2: String,
    #[serde(default)]
    d4: String,
}

pub fn make_api_client() -> AppResult<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .user_agent(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
             (KHTML, like Gecko) Chrome/126.0 Safari/537.36 gpupdate/0.1",
        )
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(45))
        .build()?)
}

/// Client for large downloads: no overall timeout, only a connect timeout.
pub fn make_download_client() -> AppResult<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .user_agent(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
             (KHTML, like Gecko) Chrome/126.0 Safari/537.36 gpupdate/0.1",
        )
        .connect_timeout(Duration::from_secs(20))
        .build()?)
}

/// Download NVIDIA's product catalog page and parse the product -> lookup id
/// mapping that powers the manual driver lookup.
pub fn fetch_catalog(client: &reqwest::blocking::Client) -> AppResult<Vec<NvidiaCatalogEntry>> {
    let response = client
        .get(NVIDIA_DRIVERS_PAGE_URL)
        .send()?
        .error_for_status()?;
    let html = response.text()?;
    parse_catalog(&html)
}

pub fn parse_catalog(html: &str) -> AppResult<Vec<NvidiaCatalogEntry>> {
    let products_raw = extract_js_array(html, "var nvProducts = [")
        .ok_or_else(|| AppError::msg("Could not find NVIDIA product list in lookup page."))?;
    let products: Vec<String> = serde_json::from_str(&products_raw)?;

    let json_raw = extract_js_array(html, "var nvProductsJson = [")
        .ok_or_else(|| AppError::msg("Could not find NVIDIA product metadata in lookup page."))?;
    let entries = parse_single_quoted_array(&json_raw)?;

    let mut catalog = Vec::with_capacity(products.len().min(entries.len()));
    for (product, raw) in products.iter().zip(entries) {
        let parsed: RawCatalogEntry = serde_json::from_str(&raw)?;
        let mut parts = product.split('|').map(|s| s.trim().to_string());
        let product_type = parts.next().unwrap_or_default();
        let product_series = parts.next().unwrap_or_default();
        let product_name = parts.next().unwrap_or(product.clone());
        let os_id = if parsed.d4.trim().is_empty() {
            WINDOWS_64_OS_ID.to_string()
        } else {
            parsed.d4.trim().to_string()
        };
        catalog.push(NvidiaCatalogEntry {
            product_type,
            product_series,
            product: product_name,
            psid: parsed.pst,
            pfid: parsed.d2,
            os_id,
        });
    }

    if catalog.is_empty() {
        return Err(AppError::msg(
            "NVIDIA driver catalog was empty; the lookup page layout may have changed.",
        ));
    }
    Ok(catalog)
}

fn extract_js_array(source: &str, marker: &str) -> Option<String> {
    let marker_start = source.find(marker)?;
    let array_start = marker_start + marker.len() - 1;
    let rest = &source[array_start..];
    let end = rest.find("];")?;
    Some(rest[..=end].to_string())
}

/// Parses `['{"a":"b"}','{"c":"d"}']` into a vector of raw JSON strings.
fn parse_single_quoted_array(raw: &str) -> AppResult<Vec<String>> {
    let inner = raw
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .ok_or_else(|| AppError::msg("Unexpected NVIDIA catalog format."))?;
    let mut items = Vec::new();
    let mut chars = inner.chars().peekable();

    while let Some(&ch) = chars.peek() {
        if ch == '\'' {
            chars.next();
            let mut item = String::new();
            let mut closed = false;
            while let Some(next) = chars.next() {
                if next == '\'' {
                    closed = true;
                    break;
                }
                if next == '\\' {
                    if let Some(escaped) = chars.next() {
                        item.push(escaped);
                    }
                } else {
                    item.push(next);
                }
            }
            if !closed {
                return Err(AppError::msg("Unterminated entry in NVIDIA catalog."));
            }
            items.push(item);
        } else {
            chars.next();
        }
    }
    Ok(items)
}

fn fetch_feature_info(client: &reqwest::blocking::Client, device_id: &str) -> Option<FeatureInfo> {
    let url = format!(
        "{NVIDIA_AJAX_URL}?func=FeatureLookup&deviceID={}&nc=b&lang=1033",
        url_encode(device_id)
    );
    let response = client.get(url).send().ok()?.error_for_status().ok()?;
    let parsed: FeatureLookupResponse = response.json().ok()?;
    if parsed.success != "1" || parsed.productfamily.is_empty() {
        return None;
    }
    Some(FeatureInfo {
        platform: parsed.platform,
        series: parsed.series,
        product_family: parsed.productfamily,
    })
}

fn find_catalog_entry(
    catalog: &[NvidiaCatalogEntry],
    gpu: &Gpu,
    feature: Option<&FeatureInfo>,
) -> Option<NvidiaCatalogEntry> {
    let gpu_norm = normalize_name(&gpu.name);
    let gpu_no_brand = strip_nvidia(&gpu_norm).to_string();
    let wants_notebook = gpu_norm.contains("laptop") || gpu_norm.contains("notebook");

    let mut best: Option<(i32, &NvidiaCatalogEntry)> = None;
    for entry in catalog {
        let product_type = normalize_name(&entry.product_type);
        let series = normalize_name(&entry.product_series);
        let product = normalize_name(&entry.product);
        let product_no_brand = strip_nvidia(&product).to_string();
        let is_notebook = series.contains("notebook") || product.contains("laptop");

        let mut score = 0i32;
        let mut product_matched = false;

        if let Some(feature) = feature {
            let f_platform = normalize_name(&feature.platform);
            let f_series = normalize_name(&feature.series);
            let f_product = normalize_name(&feature.product_family);
            let f_product_no_brand = strip_nvidia(&f_product).to_string();

            let same_product = product_no_brand == f_product_no_brand || product == f_product;
            let same_series = series == f_series;
            if same_product && same_series {
                score += 120;
                product_matched = true;
            } else if same_product {
                score += 70;
                product_matched = true;
            } else if same_series {
                score += 10;
            }
            if !f_platform.is_empty() && product_type == f_platform {
                score += 5;
            }
        }

        if !gpu_no_brand.is_empty() && (product_no_brand == gpu_no_brand || product == gpu_norm) {
            score += 90;
            product_matched = true;
        } else if product_no_brand.len() > 3
            && !gpu_no_brand.is_empty()
            && (gpu_no_brand.contains(&product_no_brand)
                || product_no_brand.contains(&gpu_no_brand))
        {
            score += 30;
            product_matched = true;
        }

        if !product_matched {
            continue;
        }

        if is_notebook == wants_notebook {
            score += 4;
        } else if is_notebook {
            score -= 25;
        }

        if score > 0 && best.is_none_or(|(best_score, _)| score > best_score) {
            best = Some((score, entry));
        }
    }

    best.map(|(_, entry)| entry.clone())
}

pub fn lookup_latest_driver(
    client: &reqwest::blocking::Client,
    catalog: &[NvidiaCatalogEntry],
    gpu: &Gpu,
) -> AppResult<DriverInfo> {
    let feature = gpu
        .device_id
        .as_deref()
        .and_then(|device_id| fetch_feature_info(client, device_id));
    let entry = find_catalog_entry(catalog, gpu, feature.as_ref()).ok_or_else(|| {
        AppError::msg(format!(
            "Could not match '{}' to NVIDIA's driver lookup catalog. \
             The GPU may be too new or the NVIDIA lookup page changed.",
            gpu.name
        ))
    })?;

    let os_id = if entry.os_id.is_empty() {
        WINDOWS_64_OS_ID
    } else {
        &entry.os_id
    };
    let url = format!(
        "{NVIDIA_AJAX_URL}?func=DriverManualLookup&psid={}&pfid={}&osID={}&languageCode=1033&beta=0&isWHQL=1&dltype=-1&dch=1&upCRD=0&numberOfResults=1",
        url_encode(&entry.psid),
        url_encode(&entry.pfid),
        url_encode(os_id)
    );

    let parsed: NvidiaDriverResponse = client.get(url).send()?.error_for_status()?.json()?;
    let first = parsed
        .ids
        .first()
        .ok_or_else(|| AppError::msg("NVIDIA driver lookup returned no results for this GPU."))?;
    let info = &first.download_info;
    if !info.is_success() || info.version.trim().is_empty() {
        return Err(AppError::msg(format!(
            "NVIDIA driver lookup failed: {}",
            info.error_message()
        )));
    }
    if info.download_url.trim().is_empty() {
        return Err(AppError::msg(
            "NVIDIA driver lookup succeeded but returned no download URL.",
        ));
    }

    let name = {
        let localized = info.localized_name_decoded();
        let decoded = info.name_decoded();
        if !decoded.trim().is_empty() {
            decoded
        } else if !localized.trim().is_empty() {
            localized
        } else {
            "NVIDIA Driver".to_string()
        }
    };
    let release_notes = {
        let notes = info.release_notes_text();
        if notes.trim().is_empty() {
            info.overview_decoded()
        } else {
            notes
        }
    };
    let product_family = {
        let family = url_decode(&info.device_to_product_family_name);
        if family.trim().is_empty() {
            Some(entry.product.clone())
        } else {
            Some(family)
        }
    };
    let os_name = {
        let os = url_decode(&info.os_name);
        if os.trim().is_empty() { None } else { Some(os) }
    };

    Ok(DriverInfo {
        id: info.id.clone(),
        name,
        version: info.version.trim().to_string(),
        release_date: info.release_date_time.trim().to_string(),
        file_size: info.download_url_file_size.trim().to_string(),
        download_url: info.download_url.trim().to_string(),
        details_url: info.details_url.trim().to_string(),
        release_notes,
        is_beta: info.is_beta == "1",
        is_whql: info.is_whql == "1",
        product_family,
        os_name,
    })
}

fn normalize_name(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn strip_nvidia(value: &str) -> &str {
    let trimmed = value.trim();
    if let Some(rest) = trimmed.strip_prefix("nvidia ") {
        rest.trim()
    } else {
        trimmed
    }
}

fn url_encode(value: &str) -> String {
    // Lookup ids are numeric in practice; encode anything unexpected safely.
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::Vendor;

    fn test_gpu(name: &str) -> Gpu {
        Gpu {
            index: 1,
            name: name.to_string(),
            vendor: Vendor::Nvidia,
            vendor_id: Some("10DE".into()),
            device_id: Some("2504".into()),
            subsystem_id: None,
            subvendor_id: None,
            pnp_id: "PCI\\VEN_10DE&DEV_2504".into(),
            adapter_compatibility: "NVIDIA".into(),
            driver_version: "32.0.16.2147".into(),
            driver_date: None,
            physical: true,
        }
    }

    #[test]
    fn parses_single_quoted_entries() {
        let raw = r#"['{"pt":"1","pst":"120","d2":"942","d4": "57"}','{"pt":"1","pst":"112","d2":"910","d4": "57"}']"#;
        let entries = parse_single_quoted_array(raw).unwrap();
        assert_eq!(entries.len(), 2);
        let first: RawCatalogEntry = serde_json::from_str(&entries[0]).unwrap();
        assert_eq!(first.pst, "120");
        assert_eq!(first.d2, "942");
    }

    #[test]
    fn matches_catalog_entry_by_name_and_feature() {
        let catalog = vec![
            NvidiaCatalogEntry {
                product_type: "GeForce".into(),
                product_series: "GeForce RTX 30 Series (Notebooks)".into(),
                product: "GeForce RTX 3060 Laptop GPU".into(),
                psid: "123".into(),
                pfid: "940".into(),
                os_id: "57".into(),
            },
            NvidiaCatalogEntry {
                product_type: "GeForce".into(),
                product_series: "GeForce RTX 30 Series".into(),
                product: "GeForce RTX 3060".into(),
                psid: "120".into(),
                pfid: "942".into(),
                os_id: "57".into(),
            },
            NvidiaCatalogEntry {
                product_type: "GeForce".into(),
                product_series: "GeForce RTX 30 Series".into(),
                product: "GeForce RTX 3060 Ti".into(),
                psid: "120".into(),
                pfid: "934".into(),
                os_id: "57".into(),
            },
        ];

        let gpu = test_gpu("NVIDIA GeForce RTX 3060");
        let found = find_catalog_entry(&catalog, &gpu, None).unwrap();
        assert_eq!(found.pfid, "942");

        let gpu_ti = test_gpu("NVIDIA GeForce RTX 3060 Ti");
        assert_eq!(
            find_catalog_entry(&catalog, &gpu_ti, None).unwrap().pfid,
            "934"
        );

        let fleet = FeatureInfo {
            platform: "GeForce".into(),
            series: "GeForce RTX 30 Series".into(),
            product_family: "GeForce RTX 3060".into(),
        };
        assert_eq!(
            find_catalog_entry(&catalog, &gpu, Some(&fleet))
                .unwrap()
                .psid,
            "120"
        );
    }
}
