use serde::{Deserialize, Serialize};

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
