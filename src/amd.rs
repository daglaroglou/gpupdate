use serde::Deserialize;

use crate::driver::DriverInfo;
use crate::error::{AppError, AppResult};
use crate::gpu::Gpu;
use crate::models::{decode_html_entities, html_attribute, html_document_to_text};
use crate::sysutil::detect_cpu_name;
use crate::version::NumericVersion;

pub const AMD_DRIVERS_PAGE_URL: &str = "https://www.amd.com/en/support/download/drivers.html";
const AMD_BASE_URL: &str = "https://www.amd.com";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmdCatalogEntry {
    pub title: String,
    pub url: String,
}

#[derive(Debug, Deserialize)]
struct CoveoPayload {
    #[serde(default)]
    products: Vec<CoveoProduct>,
}

#[derive(Debug, Deserialize)]
struct CoveoProduct {
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
}

/// Download AMD's drivers page and parse the product catalog embedded in it.
pub fn fetch_catalog(client: &reqwest::blocking::Client) -> AppResult<Vec<AmdCatalogEntry>> {
    let response = client
        .get(AMD_DRIVERS_PAGE_URL)
        .send()?
        .error_for_status()?;
    let html = response.text()?;
    parse_catalog(&html)
}

pub fn parse_catalog(html: &str) -> AppResult<Vec<AmdCatalogEntry>> {
    let marker = "data-component=\"coveo-browse-documentation\"";
    let lower = html.to_ascii_lowercase();
    let marker_rel = lower
        .find(marker)
        .ok_or_else(|| AppError::msg("Could not find AMD product catalog in drivers page."))?;
    let tag_start = html[..marker_rel]
        .rfind('<')
        .ok_or_else(|| AppError::msg("Unexpected AMD catalog markup."))?;
    let tag_end_rel = html[marker_rel..]
        .find('>')
        .ok_or_else(|| AppError::msg("Unexpected AMD catalog markup."))?;
    let tag = &html[tag_start..marker_rel + tag_end_rel + 1];
    let json = html_attribute(tag, "data-json")
        .ok_or_else(|| AppError::msg("AMD product catalog data attribute is missing."))?;
    let payload: CoveoPayload = serde_json::from_str(&json)?;

    let mut entries = Vec::new();
    for product in payload.products {
        let title = clean_text(&decode_html_entities(&product.title));
        let url = product.url.trim().to_string();
        if title.is_empty() || url.is_empty() {
            continue;
        }
        entries.push(AmdCatalogEntry { title, url });
    }

    if entries.is_empty() {
        return Err(AppError::msg(
            "AMD driver catalog was empty; the drivers page layout may have changed.",
        ));
    }
    Ok(entries)
}

/// Look up the latest AMD Windows driver for a GPU from an already-fetched catalog.
pub fn lookup_latest_driver(
    client: &reqwest::blocking::Client,
    catalog: &[AmdCatalogEntry],
    gpu: &Gpu,
) -> AppResult<DriverInfo> {
    let cpu_name = detect_cpu_name();
    let product = select_product(catalog, &gpu.name, cpu_name.as_deref())
        .cloned()
        .ok_or_else(|| {
            AppError::msg(format!(
                "Could not match '{}' to AMD's driver catalog. \
                 The GPU may be too new or the AMD drivers page changed.",
                gpu.name
            ))
        })?;
    let product_url = resolve_url(AMD_BASE_URL, &product.url);

    let page_html = client
        .get(&product_url)
        .send()?
        .error_for_status()?
        .text()?;
    let page = parse_product_page(&page_html, &product_url)?;

    let release_notes_url = page.release_notes_url.clone().ok_or_else(|| {
        AppError::msg(format!(
            "AMD driver page for '{}' did not include a release notes link.",
            product.title
        ))
    })?;
    let notes_html = client
        .get(&release_notes_url)
        .send()?
        .error_for_status()?
        .text()?;
    let notes_text = html_document_to_text(&notes_html);
    let version = parse_release_notes_version(&notes_text).ok_or_else(|| {
        AppError::msg(format!(
            "Could not determine the AMD driver version from release notes page {release_notes_url}."
        ))
    })?;

    let revision_lower = page.revision.to_ascii_lowercase();
    let is_whql = revision_lower.contains("whql")
        || notes_text.to_ascii_lowercase().contains("whql certified");
    let is_beta = revision_lower.contains("beta");
    let release_notes = truncate_chars(notes_text.trim(), 30_000);
    let os_name = page.os_name.clone();
    let slug = product_url
        .rsplit('/')
        .next()
        .unwrap_or("amd-driver")
        .trim_end_matches(".html")
        .to_string();

    Ok(DriverInfo {
        id: slug,
        name: page.title.clone(),
        version,
        release_date: page.release_date.clone(),
        file_size: page.file_size.clone(),
        download_url: page.download_url.clone(),
        details_url: release_notes_url,
        release_notes,
        is_beta,
        is_whql,
        product_family: Some(product.title.clone()),
        os_name: Some(os_name),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmdProductPage {
    pub os_name: String,
    pub title: String,
    pub revision: String,
    pub file_size: String,
    pub release_date: String,
    pub download_url: String,
    pub release_notes_url: Option<String>,
}

/// Parse the Windows driver download section from an AMD product page.
pub fn parse_product_page(html: &str, page_url: &str) -> AppResult<AmdProductPage> {
    let (panel, os_name) = extract_windows_panel(html).ok_or_else(|| {
        AppError::msg("AMD product page did not contain a Windows 64-bit download section.")
    })?;

    for article in find_article_fragments(panel) {
        let Some(page) = parse_article(article, os_name, page_url) else {
            continue;
        };
        return Ok(page);
    }

    Err(AppError::msg(
        "Could not find a Windows driver download article on AMD's product page.",
    ))
}

fn parse_article(article: &str, os_name: &str, page_url: &str) -> Option<AmdProductPage> {
    let title = element_text(article, "<h4", "</h4>")?;
    let title_lower = title.to_ascii_lowercase();
    if title_lower.is_empty()
        || title_lower.contains("auto-detect")
        || title_lower.contains("ryzen master")
    {
        return None;
    }
    if !(title_lower.contains("adrenalin") || title_lower.contains("radeon")) {
        return None;
    }

    let hrefs = extract_links(article);
    let download = hrefs
        .iter()
        .map(|href| resolve_url(page_url, href))
        .find(|url| {
            let lower = url.to_ascii_lowercase();
            lower.contains(".exe") && !lower.contains("minimalsetup")
        })?;
    if download.to_ascii_lowercase().contains("minimalsetup") {
        return None;
    }

    let release_notes_url = hrefs
        .iter()
        .map(|href| resolve_url(page_url, href))
        .find(|url| {
            let lower = url.to_ascii_lowercase();
            lower.contains("release-notes/")
                || lower.contains("release-notes.")
                || lower.contains("/rn-")
        });

    let revision = labeled_value(article, "revision number").unwrap_or_default();
    let file_size = labeled_value(article, "file size").unwrap_or_default();
    let release_date = labeled_value(article, "release date").unwrap_or_default();

    Some(AmdProductPage {
        os_name: os_name.to_string(),
        title,
        revision,
        file_size,
        release_date,
        download_url: download,
        release_notes_url,
    })
}

/// Extract the Windows Driver Store version (preferred) or driver version from
/// release notes text.
pub fn parse_release_notes_version(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let section_start = lower
        .find("packaged contents")
        .or_else(|| lower.find("package contents"))
        .unwrap_or(0);
    let section = &text[section_start..];

    if let Some(version) = version_after_label(section, "windows driver store version") {
        return Some(version);
    }
    if section_start > 0
        && let Some(version) = version_after_label(text, "windows driver store version")
    {
        return Some(version);
    }
    version_after_label(section, "driver version")
}

fn version_after_label(text: &str, label: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let mut search = 0;
    while let Some(rel) = lower[search..].find(label) {
        let after_label = search + rel + label.len();
        let rest = &text[after_label..];
        let token: String = rest
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let token = token.trim_end_matches('.');
        if token.matches('.').count() >= 2
            && let Some(version) = NumericVersion::parse(token)
        {
            return Some(version.to_string());
        }
        search = after_label;
    }
    None
}

fn extract_windows_panel(html: &str) -> Option<(&str, &'static str)> {
    let lower = html.to_ascii_lowercase();

    for (marker, label) in [
        ("windows 11 - 64-bit", "Windows 11 - 64-Bit Edition"),
        ("windows 10 - 64-bit", "Windows 10 - 64-Bit Edition"),
    ] {
        let mut search = 0;
        while let Some(rel) = lower[search..].find(marker) {
            let marker_pos = search + rel;

            // The marker belongs to the button text. The first collapse after
            // the closing button is the matching panel for this accordion item.
            let button_close = lower[marker_pos..]
                .find("</button>")
                .map(|rel| marker_pos + rel + "</button>".len())
                .unwrap_or(marker_pos);
            let Some(collapse_rel) = lower[button_close..].find("accordion-collapse") else {
                search = marker_pos + marker.len();
                continue;
            };
            let collapse_pos = button_close + collapse_rel;

            // Keep text until the next accordion item or the end of the
            // section. HTML's nested divs are irrelevant for article parsing.
            let next_item = lower[collapse_pos..]
                .find("<div class=\"accordion-item\"")
                .map(|rel| collapse_pos + rel);
            let section_end = lower[collapse_pos..]
                .find("</section>")
                .map(|rel| collapse_pos + rel);
            let panel_end = next_item
                .into_iter()
                .chain(section_end)
                .min()
                .unwrap_or(html.len());
            let panel = &html[collapse_pos..panel_end];

            if panel
                .to_ascii_lowercase()
                .contains("driver-download-details")
            {
                return Some((panel, label));
            }
            search = marker_pos + marker.len();
        }
    }
    None
}

fn find_article_fragments(panel: &str) -> Vec<&str> {
    let lower = panel.to_ascii_lowercase();
    let mut articles = Vec::new();
    let mut search = 0;
    while let Some(rel) = lower[search..].find("<article") {
        let start = search + rel;
        let Some(tag_end_rel) = lower[start..].find('>') else {
            break;
        };
        let tag_end = start + tag_end_rel + 1;
        if !lower[start..tag_end].contains("driver-download-details") {
            search = tag_end;
            continue;
        }
        let Some(close_rel) = lower[tag_end..].find("</article>") else {
            break;
        };
        let end = tag_end + close_rel;
        articles.push(&panel[tag_end..end]);
        search = end + "</article>".len();
    }
    articles
}

fn extract_links(fragment: &str) -> Vec<String> {
    let lower = fragment.to_ascii_lowercase();
    let mut links = Vec::new();
    let mut search = 0;
    while let Some(rel) = lower[search..].find("<a") {
        let start = search + rel;
        let after_name = start + 2;
        let boundary = lower[after_name..].chars().next();
        if boundary.is_some_and(|c| !c.is_whitespace() && c != '>') {
            search = after_name;
            continue;
        }
        let Some(tag_end_rel) = lower[start..].find('>') else {
            break;
        };
        let tag_end = start + tag_end_rel + 1;
        if let Some(href) = html_attribute(&fragment[start..tag_end], "href") {
            links.push(href);
        }
        search = tag_end;
    }
    links
}

fn labeled_value(article: &str, label_lower: &str) -> Option<String> {
    let lower = article.to_ascii_lowercase();
    let idx = lower.find(label_lower)?;
    let after_label = idx + label_lower.len();
    let rest = &article[after_label..];
    let rest_lower = &lower[after_label..];
    let p_start = rest_lower.find("<p")?;
    if rest_lower[..p_start].contains("<strong") {
        return None;
    }
    let p_tag_end = p_start + rest[p_start..].find('>')? + 1;
    let after_tag = &rest[p_tag_end..];
    let close_rel = after_tag.find("</p>")?;
    let text = strip_tags_text(&after_tag[..close_rel]);
    if text.is_empty() { None } else { Some(text) }
}

fn element_text(fragment: &str, open: &str, close: &str) -> Option<String> {
    let lower = fragment.to_ascii_lowercase();
    let open_lower = open.to_ascii_lowercase();
    let start = lower.find(&open_lower)?;
    let after_open_name = start + open_lower.len();
    let boundary = lower[after_open_name..].chars().next();
    if boundary.is_some_and(|c| !c.is_whitespace() && c != '>' && c != '/') {
        return None;
    }
    let tag_end = start + lower[start..].find('>')? + 1;
    let close_rel = lower[tag_end..].find(&close.to_ascii_lowercase())?;
    let end = tag_end + close_rel;
    let text = strip_tags_text(&fragment[tag_end..end]);
    if text.is_empty() { None } else { Some(text) }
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

fn resolve_url(base: &str, href: &str) -> String {
    let href = href.trim();
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.to_string();
    }
    if let Some(rest) = href.strip_prefix("//") {
        return format!("https://{rest}");
    }
    if href.starts_with('/') {
        let scheme_and_host: String = base.split('/').take(3).collect::<Vec<_>>().join("/");
        let root = if scheme_and_host.is_empty() {
            AMD_BASE_URL
        } else {
            scheme_and_host.as_str()
        };
        return format!("{root}{href}");
    }
    let base_no_query = base.split(['?', '#']).next().unwrap_or(base);
    let dir = base_no_query
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .unwrap_or(base_no_query);
    format!("{dir}/{href}")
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

fn tokenize_name(value: &str) -> Vec<String> {
    let mut cleaned = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '™' | '®' | '©' | '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}' => {
                cleaned.push(' ')
            }
            c if c.is_ascii_alphanumeric() => cleaned.push(c.to_ascii_lowercase()),
            _ => cleaned.push(' '),
        }
    }
    const NOISE: &[&str] = &[
        "amd", "radeon", "tm", "r", "graphics", "series", "with", "w",
    ];
    cleaned
        .split_whitespace()
        .filter(|token| !NOISE.contains(token))
        .map(str::to_string)
        .collect()
}

fn token_match_score(a: &[String], b: &[String]) -> Option<i32> {
    if a.is_empty() || b.is_empty() {
        return None;
    }
    if a == b {
        return Some(1000);
    }
    let a_in_b = a.iter().all(|token| b.contains(token));
    if a_in_b {
        return Some(800 - (b.len() as i32 - a.len() as i32) * 15);
    }
    let b_in_a = b.iter().all(|token| a.contains(token));
    if b_in_a {
        return Some(600 - (a.len() as i32 - b.len() as i32) * 15);
    }
    None
}

fn is_graphics_entry(entry: &AmdCatalogEntry) -> bool {
    entry.url.contains("/graphics/")
}

fn is_processor_entry(entry: &AmdCatalogEntry) -> bool {
    entry.url.contains("/processors/")
}

fn match_graphics_product<'a>(
    catalog: &'a [AmdCatalogEntry],
    gpu_name: &str,
) -> Option<&'a AmdCatalogEntry> {
    let gpu_tokens = tokenize_name(gpu_name);
    if gpu_tokens.is_empty() {
        return None;
    }
    let mut best: Option<(i32, &AmdCatalogEntry)> = None;
    for entry in catalog.iter().filter(|entry| is_graphics_entry(entry)) {
        let product_tokens = tokenize_name(&entry.title);
        let Some(score) = token_match_score(&gpu_tokens, &product_tokens) else {
            continue;
        };
        if best.is_none_or(|(best_score, _)| score > best_score) {
            best = Some((score, entry));
        }
    }
    best.map(|(_, entry)| entry)
}

fn match_processor_product<'a>(
    catalog: &'a [AmdCatalogEntry],
    cpu_name: &str,
) -> Option<&'a AmdCatalogEntry> {
    let cpu_tokens = tokenize_name(cpu_name);
    if cpu_tokens.len() < 2 {
        return None;
    }
    let mut best: Option<(i32, &AmdCatalogEntry)> = None;
    for entry in catalog.iter().filter(|entry| is_processor_entry(entry)) {
        let product_tokens = tokenize_name(&entry.title);
        if product_tokens.len() < 3 {
            continue;
        }
        let Some(score) = token_match_score(&cpu_tokens, &product_tokens) else {
            continue;
        };
        if best.is_none_or(|(best_score, _)| score > best_score) {
            best = Some((score, entry));
        }
    }
    best.map(|(_, entry)| entry)
}

fn fallback_processor_product<'a>(
    catalog: &'a [AmdCatalogEntry],
    gpu_name: &str,
) -> Option<&'a AmdCatalogEntry> {
    let lower = gpu_name.to_ascii_lowercase();
    const FALLBACKS: &[(&str, &str)] = &[
        ("890m", "AMD Ryzen AI 9 HX 370"),
        ("880m", "AMD Ryzen 7 8845HS"),
        ("860m", "AMD Ryzen 5 8645HS"),
        ("780m", "AMD Ryzen 7 7840HS"),
        ("760m", "AMD Ryzen 5 7640HS"),
        ("740m", "AMD Ryzen 5 7540U"),
        ("680m", "AMD Ryzen 7 6800H"),
        ("660m", "AMD Ryzen 5 6600H"),
        ("610m", "AMD Ryzen 5 7540U"),
    ];
    let target_title = FALLBACKS
        .iter()
        .find(|(model, _)| lower.contains(model))
        .map(|(_, title)| *title)?;
    let target_tokens = tokenize_name(target_title);
    catalog
        .iter()
        .filter(|entry| is_processor_entry(entry))
        .find(|entry| tokenize_name(&entry.title) == target_tokens)
}

fn select_product<'a>(
    catalog: &'a [AmdCatalogEntry],
    gpu_name: &str,
    cpu_name: Option<&str>,
) -> Option<&'a AmdCatalogEntry> {
    if let Some(entry) = match_graphics_product(catalog, gpu_name) {
        return Some(entry);
    }
    if let Some(cpu_name) = cpu_name
        && let Some(entry) = match_processor_product(catalog, cpu_name)
    {
        return Some(entry);
    }
    fallback_processor_product(catalog, gpu_name)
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
            vendor: Vendor::Amd,
            vendor_id: Some("1002".into()),
            device_id: Some("73DF".into()),
            subsystem_id: None,
            subvendor_id: None,
            pnp_id: r"PCI\VEN_1002&DEV_73DF".into(),
            adapter_compatibility: "Advanced Micro Devices, Inc.".into(),
            driver_version: "32.0.32031.5009".into(),
            driver_date: None,
            physical: true,
        }
    }

    fn catalog() -> Vec<AmdCatalogEntry> {
        vec![
            AmdCatalogEntry {
                title: "AMD Radeon™ RX 5700".into(),
                url: "https://www.amd.com/en/support/downloads/drivers.html/graphics/radeon-rx/radeon-rx-5000-series/amd-radeon-rx-5700.html".into(),
            },
            AmdCatalogEntry {
                title: "AMD Radeon™ RX 5700 XT".into(),
                url: "https://www.amd.com/en/support/downloads/drivers.html/graphics/radeon-rx/radeon-rx-5000-series/amd-radeon-rx-5700-xt.html".into(),
            },
            AmdCatalogEntry {
                title: "Radeon™ RX 580X".into(),
                url: "https://www.amd.com/en/support/downloads/drivers.html/graphics/radeon-600-500-400/radeon-rx-500x-series/radeon-rx-580x.html".into(),
            },
            AmdCatalogEntry {
                title: "Radeon™ RX 580".into(),
                url: "https://www.amd.com/en/support/downloads/drivers.html/graphics/radeon-600-500-400/radeon-rx-500-series/radeon-rx-580.html".into(),
            },
            AmdCatalogEntry {
                title: "AMD Radeon™ PRO W6800".into(),
                url: "https://www.amd.com/en/support/downloads/drivers.html/graphics/radeon-pro/radeon-pro-w6000-series/amd-radeon-pro-w6800.html".into(),
            },
            AmdCatalogEntry {
                title: "AMD Ryzen™ 7 5700G".into(),
                url: "https://www.amd.com/en/support/downloads/drivers.html/processors/ryzen/ryzen-5000-series/amd-ryzen-7-5700g.html".into(),
            },
            AmdCatalogEntry {
                title: "AMD Ryzen™ 7 7840HS".into(),
                url: "https://www.amd.com/en/support/downloads/drivers.html/processors/ryzen/ryzen-7000-series/amd-ryzen-7-7840hs.html".into(),
            },
            AmdCatalogEntry {
                title: "AMD Ryzen™ AI 9 HX 370".into(),
                url: "https://www.amd.com/en/support/downloads/drivers.html/processors/ryzen/ryzen-ai-300-series/amd-ryzen-ai-9-hx-370.html".into(),
            },
        ]
    }

    #[test]
    fn parses_catalog_from_coveo_attribute() {
        let payload = r#"{"products":[{"title":"AMD Radeon\u2122 RX 6700 XT","url":"https://www.amd.com/en/support/downloads/drivers.html/graphics/radeon-rx/radeon-rx-6000-series/amd-radeon-rx-6700-xt.html"},{"title":"AMD Ryzen\u2122 7 5700G\u200b","url":"https://www.amd.com/en/support/downloads/drivers.html/processors/ryzen/ryzen-5000-series/amd-ryzen-7-5700g.html"}]}"#;
        let escaped = payload
            .replace('&', "&amp;")
            .replace('"', "&#34;")
            .replace('<', "&lt;");
        let html = format!(
            r#"<html><div data-component="coveo-browse-documentation" data-json="{escaped}"></div></html>"#
        );
        let entries = parse_catalog(&html).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title, "AMD Radeon™ RX 6700 XT");
        assert!(entries[1].url.ends_with("amd-ryzen-7-5700g.html"));
        assert!(!entries[1].title.contains('\u{200b}'));
    }

    #[test]
    fn matches_exact_and_tokens_without_prefix_confusion() {
        let catalog = catalog();
        let rx5700 = match_graphics_product(&catalog, "AMD Radeon RX 5700").unwrap();
        assert!(rx5700.url.ends_with("amd-radeon-rx-5700.html"));
        let rx5700xt = match_graphics_product(&catalog, "AMD Radeon(TM) RX 5700 XT").unwrap();
        assert!(rx5700xt.url.ends_with("amd-radeon-rx-5700-xt.html"));
        let rx580 = match_graphics_product(&catalog, "AMD Radeon RX 580 Series").unwrap();
        assert!(rx580.url.ends_with("radeon-rx-580.html"));
        let rx580x = match_graphics_product(&catalog, "AMD Radeon(TM) RX 580X").unwrap();
        assert!(rx580x.url.ends_with("radeon-rx-580x.html"));
        let pro = match_graphics_product(&catalog, "AMD Radeon PRO W6800").unwrap();
        assert!(pro.url.ends_with("amd-radeon-pro-w6800.html"));
    }

    #[test]
    fn matches_integrated_gpus_by_cpu_or_model_fallback() {
        let catalog = catalog();
        let generic = test_gpu("AMD Radeon(TM) Graphics");
        assert!(match_graphics_product(&catalog, &generic.name).is_none());
        let matched = select_product(
            &catalog,
            &generic.name,
            Some("AMD Ryzen 7 5700G with Radeon Graphics"),
        )
        .unwrap();
        assert!(matched.url.ends_with("amd-ryzen-7-5700g.html"));

        let radeon_780m = test_gpu("AMD Radeon(TM) 780M Graphics");
        let matched = select_product(&catalog, &radeon_780m.name, None).unwrap();
        assert!(matched.url.ends_with("amd-ryzen-7-7840hs.html"));
        let radeon_890m = test_gpu("AMD Radeon(TM) 890M Graphics");
        let matched = select_product(&catalog, &radeon_890m.name, None).unwrap();
        assert!(matched.url.ends_with("amd-ryzen-ai-9-hx-370.html"));
    }

    const PRODUCT_PAGE: &str = r#"
        <section class="download-accordion">
          <div class="accordion-item">
            <h2 class="accordion-header">
              <button class="accordion-button" type="button">Windows 11 - 64-Bit Edition</button>
            </h2>
            <div id="panel-0" class="accordion-collapse collapse">
              <div class="accordion-body">
                <div class="category">
                  <article class="container-fluid driver-download-details" style="background-color: rgb(241, 241, 242);">
                    <h4>Auto-Detect and Install</h4>
                    <strong>File Size</strong><p>46 MB</p>
                    <strong>Release Date</strong><p>2026-12-16</p>
                    <a href="https://drivers.amd.com/drivers/installer/26.20/whql/amd-software-adrenalin-edition-26.12.1-minimalsetup-261214_web.exe">Download</a>
                  </article>
                  <article class="container-fluid driver-download-details">
                    <h4>AMD Software: Adrenalin Edition</h4>
                    <strong>Revision Number</strong><p>Adrenalin 26.12.1 WHQL (Recommended)</p>
                    <strong>File Size</strong><p>
                      956 MB
                    </p>
                    <strong>Release Date</strong><p>
                      2026-12-16
                    </p>
                    <a href="https://drivers.amd.com/drivers/whql-amd-software-adrenalin-edition-26.12.1-win11-a.exe">Download</a>
                    <a href="/en/resources/support-articles/release-notes/RN-RAD-WIN-26-12-1.html">Release Notes</a>
                  </article>
                </div>
              </div>
            </div>
          </div>
          <div class="accordion-item">
            <h2 class="accordion-header">
              <button class="accordion-button" type="button">Windows 10 - 64-Bit Edition</button>
            </h2>
            <div class="accordion-collapse collapse">
              <article class="container-fluid driver-download-details">
                <h4>AMD Software: Adrenalin Edition</h4>
                <strong>Revision Number</strong><p>Adrenalin 22.6.1</p>
                <strong>Release Date</strong><p>2022-06-21</p>
                <a href="https://drivers.amd.com/drivers/old-win10.exe">Download</a>
              </article>
            </div>
          </div>
        </section>
    "#;

    #[test]
    fn parses_windows_product_page_and_skips_minimal_setup() {
        let page = parse_product_page(
            PRODUCT_PAGE,
            "https://www.amd.com/en/support/downloads/drivers.html/graphics/radeon-rx/radeon-rx-6000-series/amd-radeon-rx-6700-xt.html",
        )
        .unwrap();
        assert_eq!(page.os_name, "Windows 11 - 64-Bit Edition");
        assert_eq!(page.title, "AMD Software: Adrenalin Edition");
        assert_eq!(page.revision, "Adrenalin 26.12.1 WHQL (Recommended)");
        assert_eq!(page.file_size, "956 MB");
        assert_eq!(page.release_date, "2026-12-16");
        assert!(
            page.download_url
                .ends_with("whql-amd-software-adrenalin-edition-26.12.1-win11-a.exe")
        );
        assert_eq!(
            page.release_notes_url.as_deref(),
            Some(
                "https://www.amd.com/en/resources/support-articles/release-notes/RN-RAD-WIN-26-12-1.html"
            )
        );
    }

    #[test]
    fn parses_polaris_vega_article_and_ignores_ryzen_master() {
        let page_html = PRODUCT_PAGE
            .replace(
                "whql-amd-software-adrenalin-edition-26.12.1-win11-a.exe",
                "whql-amd-software-adrenalin-edition-26.12.1-win11-dec-vega-polaris.exe",
            )
            .replace(
                "RN-RAD-WIN-26-12-1.html",
                "RN-RAD-WIN-26-12-1-POLARIS-VEGA.html",
            )
            .replace(
                "<article class=\"container-fluid driver-download-details\">\n                    <h4>AMD Software: Adrenalin Edition</h4>",
                "<article class=\"container-fluid driver-download-details\">\n                    <h4>AMD Ryzen Master</h4>\n                    <a href=\"https://download.amd.com/Desktop/amd_ryzen_master.exe\">Download</a>\n                  </article>\n                  <article class=\"container-fluid driver-download-details\">\n                    <h4>AMD Software: Adrenalin Edition</h4>",
            );
        let page = parse_product_page(&page_html, "https://www.amd.com/product.html").unwrap();
        assert!(page.download_url.ends_with("-vega-polaris.exe"));
        assert!(
            page.release_notes_url
                .unwrap()
                .ends_with("-POLARIS-VEGA.html")
        );
        assert_eq!(page.title, "AMD Software: Adrenalin Edition");
    }

    #[test]
    fn parses_release_notes_driver_store_version() {
        let packaged = r#"
            AMD Software: Adrenalin Edition 26.12.1 Driver Release Notes
            Highlights
            Packaged Contents
            - AMD Software: Adrenalin Edition 26.12.1 Driver Version 26.20.31.05 for Windows 10 and Windows 11 (Windows Driver Store Version 32.0.32031.5009).
            - AMD Software: Adrenalin Edition 26.12.1 Driver Version 25.10.45.35 for Windows 10 and Windows 11 (Windows Driver Store Version 32.0.21045.35002).
            - Ryzen AI NPU MCDM Driver version 32.00.20102.4480 (Date: 2026-10-03).
        "#;
        assert_eq!(
            parse_release_notes_version(packaged).as_deref(),
            Some("32.0.32031.5009")
        );
        let polaris_vega = r#"
            AMD Software: Adrenalin Edition 26.12.1 Driver Release Notes
            Highlights
            Package Contents
            - AMD Software: Adrenalin Edition 26.12.1 Driver Version 23.19.27.06 for Windows 10 and Windows 11 (Windows Driver Store Version 31.0.21927.6001).
        "#;
        assert_eq!(
            parse_release_notes_version(polaris_vega).as_deref(),
            Some("31.0.21927.6001")
        );
        assert_eq!(parse_release_notes_version("no contents here"), None);
    }

    #[test]
    fn resolves_links_and_extracts_html_text() {
        use crate::models::{html_to_text, url_decode};

        assert_eq!(
            resolve_url("https://www.amd.com/product/page.html", "/en/RN.html"),
            "https://www.amd.com/en/RN.html"
        );
        assert_eq!(
            resolve_url("https://www.amd.com/product/page.html", "files/RN.html"),
            "https://www.amd.com/product/files/RN.html"
        );
        assert_eq!(
            resolve_url(
                "https://www.amd.com/product/page.html",
                "https://other.example/RN.html"
            ),
            "https://other.example/RN.html"
        );
        assert_eq!(
            html_to_text("<strong>File Size</strong><p>956 MB</p>"),
            "File Size\n956 MB"
        );
        let _ = url_decode("A%20B");
    }
}
