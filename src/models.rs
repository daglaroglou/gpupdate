#![allow(dead_code)]

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NvidiaDriverResponse {
    #[serde(rename = "Success")]
    pub success: String,

    #[serde(rename = "IDS")]
    pub ids: Vec<IdsItem>,

    #[serde(rename = "spcall")]
    pub spcall: Option<String>,

    #[serde(rename = "Request")]
    pub request: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IdsItem {
    #[serde(rename = "downloadInfo")]
    pub download_info: DownloadInfo,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OsInfo {
    #[serde(rename = "OSName")]
    pub os_name: String,

    #[serde(rename = "OsCode")]
    pub os_code: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MessageInfo {
    #[serde(rename = "MessageCode")]
    pub message_code: String,

    #[serde(rename = "MessageValue")]
    pub message_value: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProductInfo {
    #[serde(rename = "productName")]
    pub product_name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SeriesInfo {
    pub seriesname: String,

    #[serde(default)]
    pub products: Vec<ProductInfo>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadInfo {
    #[serde(rename = "Success")]
    pub success: String,

    #[serde(rename = "ID")]
    pub id: String,

    #[serde(rename = "DownloadTypeID")]
    pub download_type_id: String,

    #[serde(rename = "DownloadStatusID")]
    pub download_status_id: String,

    #[serde(rename = "Name")]
    pub name: String,

    #[serde(rename = "NameLocalized")]
    pub name_localized: String,

    #[serde(rename = "ShortDescription")]
    pub short_description: String,

    #[serde(rename = "DeviceToProductFamilyName")]
    pub device_to_product_family_name: String,

    #[serde(rename = "Release")]
    pub release: String,

    #[serde(rename = "Version")]
    pub version: String,

    #[serde(rename = "DisplayVersion")]
    pub display_version: String,

    #[serde(rename = "GFE_DisplayVersion")]
    pub gfe_display_version: String,

    #[serde(rename = "CDKitUSBEmitterDriverVersion")]
    pub cdkit_usb_emitter_driver_version: String,

    #[serde(rename = "CDKitGPUDriverVersion")]
    pub cdkit_gpu_driver_version: String,

    #[serde(rename = "IsBeta")]
    pub is_beta: String,

    #[serde(rename = "IsWHQL")]
    pub is_whql: String,

    #[serde(rename = "IsRecommended")]
    pub is_recommended: String,

    #[serde(rename = "IsFeaturePreview")]
    pub is_feature_preview: String,

    #[serde(rename = "IsNewest")]
    pub is_newest: String,

    #[serde(rename = "IsDC")]
    pub is_dc: String,

    #[serde(rename = "IsCRD")]
    pub is_crd: String,

    #[serde(rename = "HasNetInst")]
    pub has_net_inst: String,

    #[serde(rename = "CudaToolkitVersion")]
    pub cuda_toolkit_version: String,

    #[serde(rename = "IsArchive")]
    pub is_archive: String,

    #[serde(rename = "IsActive")]
    pub is_active: String,

    #[serde(rename = "IsEmailRequired")]
    pub is_email_required: String,

    #[serde(rename = "ReleaseDateTime")]
    pub release_date_time: String,

    #[serde(rename = "DetailsURL")]
    pub details_url: String,

    #[serde(rename = "DownloadURL")]
    pub download_url: String,

    #[serde(rename = "EMAN_REVRES_BD")]
    pub eman_revres_bd: String,

    #[serde(rename = "EMITR_BD")]
    pub emitr_bd: String,

    #[serde(rename = "DownloadURLFileSize")]
    pub download_url_file_size: String,

    #[serde(rename = "BannerURL")]
    pub banner_url: String,

    #[serde(rename = "BannerURLGfe")]
    pub banner_url_gfe: String,

    #[serde(rename = "ReleaseNotes")]
    pub release_notes: String,

    #[serde(rename = "OtherNotes")]
    pub other_notes: String,

    #[serde(rename = "InstallationNotes")]
    pub installation_notes: String,

    #[serde(rename = "Overview")]
    pub overview: String,

    #[serde(rename = "LanguageName")]
    pub language_name: String,

    #[serde(rename = "OSName")]
    pub os_name: String,

    #[serde(rename = "OsCode")]
    pub os_code: String,

    #[serde(rename = "OSList")]
    pub os_list: Vec<OsInfo>,

    #[serde(rename = "Is64Bit")]
    pub is_64_bit: String,

    #[serde(rename = "Messaging")]
    pub messaging: Vec<MessageInfo>,

    #[serde(rename = "series")]
    pub series: Vec<SeriesInfo>,
}

impl DownloadInfo {
    /// Decodes percent-encoded fields like Name, ReleaseNotes, etc.
    pub fn name_decoded(&self) -> String {
        url_decode(&self.name)
    }

    pub fn localized_name_decoded(&self) -> String {
        url_decode(&self.name_localized)
    }

    pub fn short_description_decoded(&self) -> String {
        url_decode(&self.short_description)
    }

    pub fn release_notes_decoded(&self) -> String {
        url_decode(&self.release_notes)
    }

    pub fn release_notes_text(&self) -> String {
        html_to_text(&self.release_notes_decoded())
    }

    pub fn other_notes_decoded(&self) -> String {
        url_decode(&self.other_notes)
    }

    pub fn installation_notes_decoded(&self) -> String {
        url_decode(&self.installation_notes)
    }

    pub fn overview_decoded(&self) -> String {
        url_decode(&self.overview)
    }

    pub fn is_success(&self) -> bool {
        self.success == "1"
    }

    pub fn error_message(&self) -> String {
        let messages: Vec<String> = self
            .messaging
            .iter()
            .map(|m| url_decode(&m.message_value))
            .filter(|m| !m.trim().is_empty())
            .collect();
        if messages.is_empty() {
            "NVIDIA did not return any driver information.".to_string()
        } else {
            messages.join("; ")
        }
    }
}

pub fn url_decode(input: &str) -> String {
    let mut result = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(val) =
                u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16)
            {
                result.push(val);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            result.push(b' ');
            i += 1;
            continue;
        }
        result.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&result).to_string()
}

/// Convert the small HTML fragments returned by NVIDIA into readable plain text.
pub fn html_to_text(input: &str) -> String {
    let mut text = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '<' {
            let mut tag = String::new();
            for next in chars.by_ref() {
                if next == '>' {
                    break;
                }
                tag.push(next);
            }
            let tag_lower = tag.trim().to_ascii_lowercase();
            let is_closing = tag_lower.starts_with('/');
            let tag_name = tag_lower
                .trim_start_matches('/')
                .split(|c: char| c.is_whitespace() || c == '/')
                .next()
                .unwrap_or("");
            match tag_name {
                "br" => text.push('\n'),
                "li" if !is_closing => {
                    text.push('\n');
                    text.push_str("- ");
                }
                "p" | "div" | "h1" | "h2" | "h3" | "h4" | "ul" | "ol" if is_closing => {
                    text.push('\n');
                }
                _ => {}
            }
        } else {
            text.push(ch);
        }
    }

    let text = decode_html_entities(&text);
    let mut lines: Vec<String> = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            if lines.last().is_some_and(|l| !l.is_empty()) {
                lines.push(String::new());
            }
        } else {
            lines.push(line);
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn decode_html_entities(input: &str) -> String {
    input
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&ndash;", "-")
        .replace("&mdash;", "-")
        .replace("&rsquo;", "'")
        .replace("&lsquo;", "'")
        .replace("&ldquo;", "\"")
        .replace("&rdquo;", "\"")
        .replace("&trade;", "TM")
        .replace("&reg;", "(R)")
        .replace("&hellip;", "...")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_percent_encoding() {
        assert_eq!(
            url_decode("GeForce%20Game%20Ready%20Driver"),
            "GeForce Game Ready Driver"
        );
        assert_eq!(url_decode("A+B%2C+C"), "A B, C");
    }

    #[test]
    fn converts_release_notes_html_to_text() {
        let html = "<b>Game Ready</b><br />Fixes:<ul><li>Bug A &amp; B</li><li>Bug C</li></ul>";
        let text = html_to_text(html);
        assert_eq!(text, "Game Ready\nFixes:\n- Bug A & B\n- Bug C");
    }
}
