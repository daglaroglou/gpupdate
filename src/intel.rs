use crate::driver::DriverInfo;
use crate::error::{AppError, AppResult};
use crate::gpu::Gpu;
use crate::models::{decode_html_entities, html_attribute, html_to_text};
use crate::sysutil::detect_cpu_name;
use crate::version::NumericVersion;

const INTEL_DOWNLOAD_BASE: &str = "https://www.intel.com/content/www/us/en/download";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IntelFamily {
    id: &'static str,
    slug: &'static str,
    name: &'static str,
}

const FAMILY_ARC: IntelFamily = IntelFamily {
    id: "785597",
    slug: "intel-arc-graphics-windows",
    name: "Intel Arc Graphics",
};

const FAMILY_11TH_14TH: IntelFamily = IntelFamily {
    id: "864990",
    slug: "intel-11th-14th-gen-processor-graphics-windows",
    name: "Intel 11th-14th Gen Processor Graphics",
};

const FAMILY_7TH_10TH: IntelFamily = IntelFamily {
    id: "776137",
    slug: "intel-7th-10th-gen-processor-graphics-windows",
    name: "Intel 7th-10th Gen Processor Graphics",
};

const FAMILY_6TH: IntelFamily = IntelFamily {
    id: "762755",
    slug: "intel-6th-gen-processor-graphics-windows",
    name: "Intel 6th Gen Processor Graphics",
};

const FAMILY_ARC_PRO: IntelFamily = IntelFamily {
    id: "741626",
    slug: "intel-arc-pro-graphics-windows",
    name: "Intel Arc Pro Graphics",
};

impl IntelFamily {
    fn page_url(self) -> String {
        format!("{INTEL_DOWNLOAD_BASE}/{}/{}.html", self.id, self.slug)
    }
}

/// Look up the latest Intel Windows graphics driver for a GPU.
pub fn lookup_latest_driver(
    client: &reqwest::blocking::Client,
    gpu: &Gpu,
) -> AppResult<DriverInfo> {
    let family = family_for_gpu(&gpu.name)
        .or_else(|| family_from_cpu(&detect_cpu_name().unwrap_or_default()))
        .ok_or_else(|| {
            AppError::msg(format!(
                "Could not match '{}' to an Intel graphics driver family. \
                 The GPU may be unsupported or the Intel download pages changed.",
                gpu.name
            ))
        })?;
    let page_url = family.page_url();
    let html = client.get(&page_url).send()?.error_for_status()?.text()?;
    parse_page(&html, &page_url, family)
}

/// Choose the Intel Download Center product-family page for an adapter name.
fn family_for_gpu(gpu_name: &str) -> Option<IntelFamily> {
    let norm = normalize_name(gpu_name);
    if norm.is_empty() {
        return None;
    }

    if norm.contains("arc pro") {
        return Some(FAMILY_ARC_PRO);
    }
    if norm.contains("arc") {
        return Some(FAMILY_ARC);
    }
    if norm.contains("core ultra") {
        return Some(FAMILY_ARC);
    }
    if norm.contains("iris xe") || norm.contains(" xe ") || norm.ends_with(" xe") {
        return Some(FAMILY_11TH_14TH);
    }

    let generation = generation_from_name(&norm);
    if let Some(generation) = generation {
        return Some(generation);
    }

    let model = model_number(&norm);
    if norm.contains("iris") {
        if norm.contains("plus") {
            return Some(FAMILY_7TH_10TH);
        }
        if let Some(model) = model {
            if model < 600 {
                return Some(FAMILY_6TH);
            }
            return Some(FAMILY_7TH_10TH);
        }
        return Some(FAMILY_7TH_10TH);
    }

    if norm.contains("uhd graphics") {
        if let Some(model) = model {
            if model >= 700 {
                return Some(FAMILY_11TH_14TH);
            }
            return Some(FAMILY_7TH_10TH);
        }
        return Some(FAMILY_11TH_14TH);
    }

    if norm.contains("hd graphics") {
        if let Some(model) = model {
            if model >= 600 {
                return Some(FAMILY_7TH_10TH);
            }
            return Some(FAMILY_6TH);
        }
        return Some(FAMILY_6TH);
    }

    if norm.contains("graphics") {
        // Modern generic "Intel(R) Graphics" adapters are integrated Arc
        // graphics on Core Ultra processors.
        return Some(FAMILY_ARC);
    }

    None
}

fn family_from_cpu(cpu_name: &str) -> Option<IntelFamily> {
    let norm = normalize_name(cpu_name);
    if norm.contains("core ultra") {
        Some(FAMILY_ARC)
    } else {
        None
    }
}

fn generation_from_name(norm: &str) -> Option<IntelFamily> {
    for generation in ["11th gen", "12th gen", "13th gen", "14th gen"] {
        if norm.contains(generation) {
            return Some(FAMILY_11TH_14TH);
        }
    }
    for generation in ["7th gen", "8th gen", "9th gen", "10th gen"] {
        if norm.contains(generation) {
            return Some(FAMILY_7TH_10TH);
        }
    }
    if norm.contains("6th gen") {
        return Some(FAMILY_6TH);
    }
    None
}

fn normalize_name(value: &str) -> String {
    let lower = value.to_ascii_lowercase();
    let without_marks = lower.replace("(tm)", " ").replace("(r)", " ");
    let mut out = String::with_capacity(without_marks.len());
    for ch in without_marks.chars() {
        match ch {
            '™' | '®' | '©' | '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}' => {
                out.push(' ')
            }
            c if c.is_ascii_alphanumeric() => out.push(c),
            _ => out.push(' '),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn model_number(norm: &str) -> Option<u32> {
    for token in norm.split_whitespace() {
        let digits = token.strip_prefix('p').unwrap_or(token);
        if (3..=4).contains(&digits.len())
            && digits.chars().all(|c| c.is_ascii_digit())
            && let Ok(value) = digits.parse::<u32>()
        {
            return Some(value);
        }
    }
    None
}

fn page_meta_content(html: &str, name: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut search = 0;
    while let Some(rel) = lower[search..].find("<meta") {
        let start = search + rel;
        let Some(gt_rel) = lower[start..].find('>') else {
            break;
        };
        let tag_end = start + gt_rel + 1;
        let tag = &html[start..tag_end];
        let matches_name = html_attribute(tag, "name")
            .or_else(|| html_attribute(tag, "property"))
            .is_some_and(|value| value.eq_ignore_ascii_case(name));
        if matches_name
            && let Some(content) = html_attribute(tag, "content")
            && !content.trim().is_empty()
        {
            return Some(content);
        }
        search = tag_end;
    }
    None
}

fn extract_spans_with_class(html: &str, class_marker: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let marker = class_marker.to_ascii_lowercase();
    let mut values = Vec::new();
    let mut search = 0;
    while let Some(rel) = lower[search..].find(&marker) {
        let pos = search + rel;
        let next_search = pos + marker.len();
        let Some(open_rel) = lower[..pos].rfind("<span") else {
            search = next_search;
            continue;
        };
        let Some(open_end_rel) = lower[open_rel..].find('>') else {
            search = next_search;
            continue;
        };
        let open_end = open_rel + open_end_rel;
        // The class marker must belong to the opening tag, not to text or a
        // script/style mention of the class name earlier in the document.
        if open_end < pos || !lower[open_rel..=open_end].contains(&marker) {
            search = next_search;
            continue;
        }
        let content_start = open_end + 1;
        let Some(close_rel) = lower[content_start..].find("</span>") else {
            search = next_search;
            continue;
        };
        let text = strip_tags_text(&html[content_start..content_start + close_rel]);
        if !text.is_empty() {
            values.push(text);
        }
        search = content_start + close_rel + "</span>".len();
    }
    values
}

fn first_element_text(html: &str, tag: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut search = 0;
    while let Some(rel) = lower[search..].find(&open) {
        let start = search + rel;
        let after_name = start + open.len();
        if let Some(boundary) = lower[after_name..].chars().next()
            && !boundary.is_whitespace()
            && boundary != '>'
        {
            search = after_name;
            continue;
        }
        let Some(tag_end_rel) = lower[start..].find('>') else {
            break;
        };
        let content_start = start + tag_end_rel + 1;
        let Some(close_rel) = lower[content_start..].find(&close) else {
            break;
        };
        let text = strip_tags_text(&html[content_start..content_start + close_rel]);
        if !text.is_empty() {
            return Some(text);
        }
        search = content_start + close_rel + close.len();
    }
    None
}

fn extract_html_block(html: &str, marker: &str, end_markers: &[&str]) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let marker_lower = marker.to_ascii_lowercase();
    let pos = lower.find(&marker_lower)?;
    let start = lower[..pos].rfind('<').unwrap_or(pos);
    let search_from = pos + marker_lower.len();
    let mut end = html.len();
    for end_marker in end_markers {
        let end_lower = end_marker.to_ascii_lowercase();
        if let Some(rel) = lower[search_from..].find(&end_lower) {
            end = end.min(search_from + rel);
        }
    }
    let block = &html[start..end];
    let text = html_to_text(block);
    if text.trim().is_empty() {
        None
    } else {
        Some(text.trim().to_string())
    }
}

fn extract_short_description(html: &str) -> Option<String> {
    extract_html_block(
        html,
        "cmp-download-center-short-description__text",
        &["</section>", "<div data-bundle-id="],
    )
}

fn extract_details(html: &str) -> Option<String> {
    extract_html_block(
        html,
        "cmp-download-center-detailed-description__text",
        &["</section>"],
    )
    .or_else(|| {
        extract_html_block(
            html,
            "dc-page-detailed-description",
            &["<div data-bundle-id=", "</section>"],
        )
    })
}

fn element_by_id_attr(html: &str, id: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut search = 0;
    let needle = format!("id=\"{}\"", id.to_ascii_lowercase());
    let needle_single = format!("id='{}'", id.to_ascii_lowercase());
    while let Some(rel) = lower[search..]
        .find(&needle)
        .or_else(|| lower[search..].find(&needle_single))
    {
        let pos = search + rel;
        let Some(tag_start) = lower[..pos].rfind('<') else {
            break;
        };
        let Some(tag_end_rel) = lower[pos..].find('>') else {
            break;
        };
        let tag_end = pos + tag_end_rel + 1;
        let tag = &html[tag_start..tag_end];
        if let Some(url) = html_attribute(tag, "href").or_else(|| html_attribute(tag, "data-href"))
        {
            let url = url.trim().to_string();
            if !url.is_empty() {
                return Some(url);
            }
        }
        search = tag_end;
    }
    None
}

fn find_download_url(html: &str) -> Option<String> {
    if let Some(url) = page_meta_content(html, "RecommendedDownloadUrl")
        && !url.trim().is_empty()
    {
        return Some(url.trim().to_string());
    }
    if let Some(url) = element_by_id_attr(html, "button-download-0") {
        return Some(url);
    }

    let lower = html.to_ascii_lowercase();
    let mut search = 0;
    while let Some(rel) = lower[search..].find('<') {
        let tag_start = search + rel;
        let Some(tag_end_rel) = lower[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + tag_end_rel + 1;
        let tag = &html[tag_start..tag_end];
        let is_button = tag
            .to_ascii_lowercase()
            .contains("available-download-button");
        if is_button
            && let Some(url) =
                html_attribute(tag, "data-href").or_else(|| html_attribute(tag, "href"))
        {
            let url = url.trim().to_string();
            if !url.is_empty() {
                return Some(url);
            }
        }
        search = tag_end;
    }

    // Last resort: find an Intel download-mirror executable URL anywhere.
    for attr in ["data-href=\"", "href=\""] {
        let mut search = 0;
        while let Some(rel) = html[search..].find(attr) {
            let start = search + rel + attr.len();
            let rest = &html[start..];
            let end = rest.find('"').unwrap_or(rest.len());
            let candidate = decode_html_entities(&rest[..end]);
            if candidate.contains("downloadmirror.intel.com")
                && candidate.to_ascii_lowercase().contains(".exe")
            {
                return Some(candidate);
            }
            search = start + end;
        }
    }
    None
}

fn extract_new_size(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let pos = lower.find("cmp-button-list__meta")?;
    let rest = &html[pos..];
    let rest_lower = rest.to_ascii_lowercase();
    let close_span = rest_lower.find("</span>")?;
    let after_span = &rest[close_span + "</span>".len()..];
    let value = after_span.split('<').next().unwrap_or("");
    let value = clean_text(&decode_html_entities(value));
    if value.is_empty() { None } else { Some(value) }
}

fn extract_old_size(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let marker = "dc-page-available-downloads-hero-details-list__detail";
    let mut search = 0;
    while let Some(rel) = lower[search..].find(marker) {
        let pos = search + rel;
        let Some(item_start) = lower[..pos].rfind("<li") else {
            search = pos + marker.len();
            continue;
        };
        let Some(open_end_rel) = lower[item_start..].find('>') else {
            break;
        };
        let content_start = item_start + open_end_rel + 1;
        let Some(close_rel) = lower[content_start..].find("</li>") else {
            break;
        };
        let text = strip_tags_text(&html[content_start..content_start + close_rel]);
        let lower_text = text.to_ascii_lowercase();
        if lower_text.starts_with("size:") {
            let value = text[5..].trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
        search = content_start + close_rel + "</li>".len();
    }
    None
}

fn strip_tags_text(fragment: &str) -> String {
    let mut out = String::with_capacity(fragment.len());
    let mut in_tag = false;
    for ch in fragment.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    clean_text(&decode_html_entities(&out))
}

fn clean_text(value: &str) -> String {
    value
        .chars()
        .filter(|c| !matches!(c, '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}'))
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn normalize_version(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(version) = NumericVersion::parse_loose(trimmed) {
        return Some(version.to_string());
    }
    Some(trimmed.to_string())
}

fn month_number(name: &str) -> Option<u32> {
    match name
        .trim()
        .trim_end_matches(',')
        .to_ascii_lowercase()
        .as_str()
    {
        "january" | "jan" => Some(1),
        "february" | "feb" => Some(2),
        "march" | "mar" => Some(3),
        "april" | "apr" => Some(4),
        "may" => Some(5),
        "june" | "jun" => Some(6),
        "july" | "jul" => Some(7),
        "august" | "aug" => Some(8),
        "september" | "sep" | "sept" => Some(9),
        "october" | "oct" => Some(10),
        "november" | "nov" => Some(11),
        "december" | "dec" => Some(12),
        _ => None,
    }
}

fn normalize_date(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // ISO date or timestamp, e.g. 2026-10-30T05:43:45.375Z.
    if trimmed.len() >= 10 {
        let prefix = &trimmed[..10];
        let bytes = prefix.as_bytes();
        if bytes[4] == b'-'
            && bytes[7] == b'-'
            && prefix[0..4].chars().all(|c| c.is_ascii_digit())
            && prefix[5..7].chars().all(|c| c.is_ascii_digit())
            && prefix[8..10].chars().all(|c| c.is_ascii_digit())
        {
            return Some(prefix.to_string());
        }
    }
    // US date from meta tags, e.g. 09/22/2026 00:00:00.
    if let Some(date_part) = trimmed.split_whitespace().next()
        && date_part.contains('/')
    {
        let parts: Vec<&str> = date_part.split('/').collect();
        if parts.len() == 3
            && let (Ok(month), Ok(day), Ok(year)) = (
                parts[0].parse::<u32>(),
                parts[1].parse::<u32>(),
                parts[2].parse::<u32>(),
            )
            && (1..=12).contains(&month)
            && (1..=31).contains(&day)
        {
            return Some(format!("{year:04}-{month:02}-{day:02}"));
        }
    }
    // Long date from hero sections, e.g. December 11, 2026.
    let parts: Vec<&str> = trimmed
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() >= 3
        && let (Some(month), Ok(day), Ok(year)) = (
            month_number(parts[0]),
            parts[1].parse::<u32>(),
            parts[2].parse::<u32>(),
        )
        && (1..=31).contains(&day)
    {
        return Some(format!("{year:04}-{month:02}-{day:02}"));
    }
    None
}

fn parse_page(html: &str, page_url: &str, family: IntelFamily) -> AppResult<DriverInfo> {
    let hero_info = extract_spans_with_class(html, "cmp-teaser__required-info");
    let mut hero_version: Option<(String, bool)> = None;
    let mut hero_date: Option<String> = None;
    for info in &hero_info {
        let lower = info.to_ascii_lowercase();
        if lower.contains("version") {
            if let Some(version) = normalize_version(info) {
                hero_version = Some((version, lower.contains("whql")));
            }
        } else if lower.contains("id #") {
            continue;
        } else if normalize_date(info).is_some() {
            hero_date = Some(info.clone());
        }
    }

    let meta_version = page_meta_content(html, "DownloadVersion");
    let meta_description = page_meta_content(html, "description");
    let short_description = extract_short_description(html);
    let details = extract_details(html);

    let version = hero_version
        .as_ref()
        .map(|(version, _)| version.clone())
        .or_else(|| meta_version.as_deref().and_then(normalize_version))
        .ok_or_else(|| {
            AppError::msg(format!(
                "Could not determine the Intel driver version from {page_url}."
            ))
        })?;

    let download_url = find_download_url(html).ok_or_else(|| {
        AppError::msg(format!(
            "Intel download page {page_url} did not include an installer download link."
        ))
    })?;

    let release_date = hero_date
        .as_deref()
        .and_then(normalize_date)
        .or_else(|| {
            page_meta_content(html, "LastUpdate")
                .as_deref()
                .and_then(normalize_date)
        })
        .or_else(|| {
            page_meta_content(html, "lastModifieddate")
                .as_deref()
                .and_then(normalize_date)
        })
        .unwrap_or_default();

    let file_size = extract_new_size(html)
        .or_else(|| extract_old_size(html))
        .unwrap_or_default();

    let title = first_element_text(html, "h1")
        .or_else(|| page_meta_content(html, "title"))
        .unwrap_or_else(|| family.name.to_string());

    let release_notes = details
        .clone()
        .or_else(|| short_description.clone())
        .or_else(|| meta_description.clone())
        .unwrap_or_default();
    let release_notes = truncate_chars(release_notes.trim(), 30_000);

    let is_whql = hero_version.as_ref().is_some_and(|(_, whql)| *whql)
        || short_description
            .as_deref()
            .is_some_and(|text| text.to_ascii_lowercase().contains("whql"))
        || title.to_ascii_lowercase().contains("whql");
    let is_beta = short_description
        .as_deref()
        .is_some_and(|text| text.to_ascii_lowercase().contains("beta"))
        || title.to_ascii_lowercase().contains("beta");

    Ok(DriverInfo {
        id: family.id.to_string(),
        name: title,
        version,
        release_date,
        file_size,
        download_url,
        details_url: page_url.to_string(),
        release_notes,
        is_beta,
        is_whql,
        product_family: Some(family.name.to_string()),
        os_name: Some("Windows 11 / Windows 10 (64-bit)".to_string()),
    })
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let mut truncated: String = value.chars().take(max_chars).collect();
    truncated.push_str("\n...");
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::Vendor;

    fn test_gpu(name: &str) -> Gpu {
        Gpu {
            index: 1,
            name: name.to_string(),
            vendor: Vendor::Intel,
            vendor_id: Some("8086".into()),
            device_id: Some("56A0".into()),
            subsystem_id: None,
            subvendor_id: None,
            pnp_id: r"PCI\VEN_8086&DEV_56A0".into(),
            adapter_compatibility: "Intel Corporation".into(),
            driver_version: "32.0.101.9261".into(),
            driver_date: None,
            physical: true,
        }
    }

    #[test]
    fn maps_adapter_names_to_download_center_families() {
        let cases = [
            ("Intel(R) Arc(TM) A770 Graphics", "785597"),
            ("Intel(R) Arc(TM) B580 Graphics", "785597"),
            ("Intel(R) Arc(TM) Graphics", "785597"),
            ("Intel(R) Arc(TM) Pro A40 Graphics", "741626"),
            ("Intel(R) Arc(TM) Pro B70 Graphics", "741626"),
            ("Intel(R) UHD Graphics 770", "864990"),
            ("Intel(R) UHD Graphics P750", "864990"),
            ("Intel(R) Iris(R) Xe Graphics", "864990"),
            ("Intel(R) Iris(R) Xe MAX Graphics", "864990"),
            (
                "Intel(R) UHD Graphics for 12th Gen Intel(R) Processors",
                "864990",
            ),
            ("Intel(R) UHD Graphics 620", "776137"),
            ("Intel(R) HD Graphics 620", "776137"),
            ("Intel(R) HD Graphics 630", "776137"),
            ("Intel(R) Iris(R) Plus Graphics 640", "776137"),
            ("Intel(R) UHD Graphics 600", "776137"),
            ("Intel(R) HD Graphics 520", "762755"),
            ("Intel(R) HD Graphics 530", "762755"),
            ("Intel(R) Iris(R) Pro Graphics 580", "762755"),
            ("Intel(R) HD Graphics", "762755"),
            ("Intel(R) Graphics", "785597"),
        ];
        for (name, expected) in cases {
            let family = family_for_gpu(name).unwrap_or_else(|| panic!("no family for {name}"));
            assert_eq!(family.id, expected, "family mismatch for {name}");
        }
        assert!(family_for_gpu("Some unknown adapter").is_none());
        assert_eq!(
            family_from_cpu("Intel(R) Core(TM) Ultra 7 155H").map(|f| f.id),
            Some("785597")
        );
    }

    const NEW_PAGE: &str = r#"
        <html>
        <head>
          <title>Intel® Arc™ Graphics - Windows*</title>
          <meta name="description">
        </head>
        <body>
          <h1>Intel® Arc™ Graphics - Windows*</h1>
          <div class="cmp-teaser__info-section">
            <span class="cmp-teaser__required-info"> Version 32.0.101.9261 WHQL Certified </span>
            <span class="cmp-teaser__required-info"> December 11, 2026 </span>
            <span class="cmp-teaser__required-info"> ID #785597 </span>
          </div>
          <div class="cmp-download-center-short-description__text">
            This download installs Intel® Graphics Driver 32.0.101.9261 WHQL Certified for Intel® Arc™ Graphics.
          </div>
          <div class="cmp-button-list__meta">
            <div class="cmp-text"><p><span class="cmp-button-list__meta-type">EXE</span> 859.5 MB</p></div>
            <a id="button-download-0" class="available-download-button__cta" href="https://downloadmirror.intel.com/934965/gfx_win_101.9261.exe">Download</a>
          </div>
          <section id="details" class="cmp-download-center-detailed-description">
            <h2>Details</h2>
            <div class="cmp-download-center-detailed-description__text">
              <p>This driver improves gaming performance.</p>
              <ul><li>Fixed a crash</li></ul>
            </div>
          </section>
        </body>
        </html>
    "#;

    #[test]
    fn parses_new_style_download_page() {
        let family = family_for_gpu("Intel(R) Arc(TM) B580 Graphics").unwrap();
        let driver = parse_page(
            NEW_PAGE,
            "https://www.intel.com/content/www/us/en/download/785597/intel-arc-graphics-windows.html",
            family,
        )
        .unwrap();
        assert_eq!(driver.id, "785597");
        assert_eq!(driver.version, "32.0.101.9261");
        assert_eq!(driver.release_date, "2026-12-11");
        assert_eq!(driver.file_size, "859.5 MB");
        assert_eq!(
            driver.download_url,
            "https://downloadmirror.intel.com/934965/gfx_win_101.9261.exe"
        );
        assert!(driver.name.contains("Arc"));
        assert!(driver.is_whql);
        assert!(!driver.is_beta);
        assert!(driver.release_notes.contains("improves gaming performance"));
        assert_eq!(driver.product_family.as_deref(), Some("Intel Arc Graphics"));
    }

    const OLD_PAGE: &str = r#"
        <html>
        <head>
          <meta name="description" content="This download installs Intel® Graphics Driver 31.0.101.2145 for 7th-10th Gen Intel® Core™ Processor Graphics."/>
          <meta name="title" content="Intel® 7th-10th Gen Processor Graphics - Windows*"/>
          <meta name="DownloadVersion" content="31.0.101.2145"/>
          <meta name="LastUpdate" content="09/22/2026 00:00:00"/>
          <meta name="RecommendedDownloadUrl" content="https://downloadmirror.intel.com/929187/gfx_win_101.2145.exe"/>
        </head>
        <body>
          <h1>Intel® 7th-10th Gen Processor Graphics - Windows*</h1>
          <div class="dc-page-available-downloads-hero">
            <button class="available-download-button__cta" data-href="https://downloadmirror.intel.com/929187/gfx_win_101.2145.exe">
              <span>Download</span><span>gfx_win_101.2145.exe</span>
            </button>
            <ul class="dc-page-available-downloads-hero-details-list">
              <li class="dc-page-available-downloads-hero-details-list__detail">Windows 11 Family*, Windows 10* (22H2)</li>
              <li class="dc-page-available-downloads-hero-details-list__detail">Size: 278.1 MB</li>
            </ul>
          </div>
          <div data-bundle-id="downloadcenter.components.content.dcPageDetailedDescription" class="dc-page-detailed-description">
            <h2 class="dc-page-detailed-description__title">Detailed Description</h2>
            <div><p>Legacy graphics driver for 7th-10th Gen processors.</p></div>
          </div>
          <div data-bundle-id="downloadcenter.components.content.dcPageValidProducts">
            <h2>This download is valid for the product(s) listed below.</h2>
          </div>
        </body>
        </html>
    "#;

    #[test]
    fn parses_old_style_placeholder_page() {
        let family = family_for_gpu("Intel(R) UHD Graphics 620").unwrap();
        let driver = parse_page(OLD_PAGE, "https://example.com/776137", family).unwrap();
        assert_eq!(driver.id, "776137");
        assert_eq!(driver.version, "31.0.101.2145");
        assert_eq!(driver.release_date, "2026-09-22");
        assert_eq!(driver.file_size, "278.1 MB");
        assert_eq!(
            driver.download_url,
            "https://downloadmirror.intel.com/929187/gfx_win_101.2145.exe"
        );
        assert_eq!(
            driver.name,
            "Intel® 7th-10th Gen Processor Graphics - Windows*"
        );
        assert!(!driver.is_whql);
        assert!(driver.release_notes.contains("Legacy graphics driver"));
        assert!(!driver.release_notes.contains("valid for the product"));
    }

    #[test]
    fn strips_version_suffixes_and_normalizes_dates() {
        assert_eq!(
            normalize_version("32.0.101.8976 - Q3.26").as_deref(),
            Some("32.0.101.8976")
        );
        assert_eq!(
            normalize_version("Version 32.0.101.9261 WHQL Certified").as_deref(),
            Some("32.0.101.9261")
        );
        assert_eq!(
            normalize_date("December 11, 2026").as_deref(),
            Some("2026-12-11")
        );
        assert_eq!(
            normalize_date("09/22/2026 00:00:00").as_deref(),
            Some("2026-09-22")
        );
        assert_eq!(
            normalize_date("2026-10-30T05:43:45.375Z").as_deref(),
            Some("2026-10-30")
        );
        assert_eq!(normalize_date("not a date"), None);
    }

    #[test]
    fn parses_arc_pro_page_with_version_suffix() {
        let page = OLD_PAGE
            .replace("31.0.101.2145", "32.0.101.8976 - Q3.26")
            .replace("09/22/2026", "09/25/2026")
            .replace("Size: 278.1 MB", "Size: 855 MB");
        let family = family_for_gpu("Intel(R) Arc(TM) Pro A40 Graphics").unwrap();
        let driver = parse_page(&page, "https://example.com/741626", family).unwrap();
        assert_eq!(driver.id, "741626");
        assert_eq!(driver.version, "32.0.101.8976");
        assert_eq!(driver.release_date, "2026-09-25");
        assert_eq!(driver.file_size, "855 MB");
    }

    #[test]
    fn rejects_placeholder_without_version_or_download() {
        let family = family_for_gpu("Intel(R) Arc(TM) Graphics").unwrap();
        let err = parse_page(
            "<html><body>placeholder</body></html>",
            "https://example.com",
            family,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("Could not determine the Intel driver version"));
    }

    #[test]
    fn parses_download_url_from_button_id() {
        assert_eq!(
            find_download_url(NEW_PAGE).as_deref(),
            Some("https://downloadmirror.intel.com/934965/gfx_win_101.9261.exe")
        );
        let _ = test_gpu("Intel(R) Arc(TM) A770 Graphics");
    }
}
