use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use serde::Deserialize;

/// Preferred NVIDIA kernel module flavour on Linux.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NvidiaModulePreference {
    #[default]
    Auto,
    Open,
    Proprietary,
}

impl NvidiaModulePreference {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Open => "open",
            Self::Proprietary => "proprietary",
        }
    }
}

fn default_cache_ttl_minutes() -> u64 {
    30
}

fn default_auto_refresh_minutes() -> u64 {
    15
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ConfigFile {
    download_dir: Option<PathBuf>,
    default_gpu: Option<String>,
    nvidia_module: NvidiaModulePreference,
    self_update: bool,
    cache_ttl_minutes: u64,
    auto_refresh_minutes: u64,
}

impl Default for ConfigFile {
    fn default() -> Self {
        Self {
            download_dir: None,
            default_gpu: None,
            nvidia_module: NvidiaModulePreference::default(),
            self_update: true,
            cache_ttl_minutes: default_cache_ttl_minutes(),
            auto_refresh_minutes: default_auto_refresh_minutes(),
        }
    }
}

/// Commented template written by `gpupdate config --init`.
pub const DEFAULT_CONFIG_TEMPLATE: &str = r#"# gpupdate configuration
# Values shown are defaults; uncomment lines to override them.
#
# Directory where driver installers are downloaded (default: ~/Downloads)
# download_dir = "D:\\Drivers"
#
# Default GPU selector used when --gpu is not passed (index or name substring)
# default_gpu = "RTX 3060"
#
# Preferred Linux NVIDIA kernel module: "auto", "open", or "proprietary"
# "auto" selects the open modules on Turing (RTX 20/GTX 16) and newer GPUs.
# nvidia_module = "auto"
#
# Check GitHub Releases for a newer gpupdate automatically (throttled to 24h)
# self_update = true
#
# Vendor metadata cache lifetime in minutes (0 disables the cache)
# cache_ttl_minutes = 30
#
# TUI automatic refresh interval in minutes (0 disables auto-refresh)
# auto_refresh_minutes = 15
"#;

/// Runtime configuration loaded from `config.toml` and environment overrides.
#[derive(Debug, Clone)]
pub struct Config {
    pub download_dir: Option<PathBuf>,
    pub default_gpu: Option<String>,
    pub nvidia_module: NvidiaModulePreference,
    pub self_update: bool,
    pub cache_ttl_secs: u64,
    pub auto_refresh_secs: u64,
    pub config_path: PathBuf,
    pub load_error: Option<String>,
}

impl Config {
    fn from_file(file: ConfigFile, config_path: PathBuf, load_error: Option<String>) -> Self {
        let cache_ttl_secs =
            env_u64("GPUPDATE_CACHE_TTL_SECS").unwrap_or(file.cache_ttl_minutes.saturating_mul(60));
        let auto_refresh_secs = env_u64("GPUPDATE_AUTO_REFRESH_SECS")
            .unwrap_or(file.auto_refresh_minutes.saturating_mul(60));
        Self {
            download_dir: file
                .download_dir
                .filter(|path| !path.as_os_str().is_empty()),
            default_gpu: file
                .default_gpu
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty()),
            nvidia_module: file.nvidia_module,
            self_update: file.self_update,
            cache_ttl_secs,
            auto_refresh_secs,
            config_path,
            load_error,
        }
    }
}

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.trim().parse().ok()
}

static CONFIG: OnceLock<Config> = OnceLock::new();
static NVIDIA_MODULE_OVERRIDE: AtomicU8 = AtomicU8::new(0);

/// Set a CLI override for the NVIDIA kernel module preference. `None` clears it.
pub fn set_nvidia_module_override(preference: Option<NvidiaModulePreference>) {
    let value = match preference {
        None => 0,
        Some(NvidiaModulePreference::Auto) => 1,
        Some(NvidiaModulePreference::Open) => 2,
        Some(NvidiaModulePreference::Proprietary) => 3,
    };
    NVIDIA_MODULE_OVERRIDE.store(value, Ordering::Relaxed);
}

/// Effective NVIDIA kernel module preference (CLI override or configuration).
pub fn nvidia_module() -> NvidiaModulePreference {
    match NVIDIA_MODULE_OVERRIDE.load(Ordering::Relaxed) {
        1 => NvidiaModulePreference::Auto,
        2 => NvidiaModulePreference::Open,
        3 => NvidiaModulePreference::Proprietary,
        _ => get().nvidia_module,
    }
}

pub fn config_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("GPUPDATE_CONFIG_DIR")
        && !path.is_empty()
    {
        return PathBuf::from(path);
    }
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("gpupdate");
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            return PathBuf::from(profile).join(".config").join("gpupdate");
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return PathBuf::from(xdg).join("gpupdate");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(".config").join("gpupdate");
        }
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".gpupdate")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn cache_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("GPUPDATE_CACHE_DIR")
        && !path.is_empty()
    {
        return PathBuf::from(path);
    }
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(local).join("gpupdate").join("cache");
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME")
            && !xdg.is_empty()
        {
            return PathBuf::from(xdg).join("gpupdate");
        }
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home).join(".cache").join("gpupdate");
        }
    }
    config_dir().join("cache")
}

pub fn history_path() -> PathBuf {
    if let Some(path) = std::env::var_os("GPUPDATE_HISTORY_FILE")
        && !path.is_empty()
    {
        return PathBuf::from(path);
    }
    config_dir().join("history.jsonl")
}

pub fn parse_config(content: &str) -> Result<ConfigFile, String> {
    toml::from_str::<ConfigFile>(content).map_err(|err| err.to_string())
}

fn load_from_path(path: &Path) -> Config {
    match fs::read_to_string(path) {
        Ok(content) => match parse_config(&content) {
            Ok(file) => Config::from_file(file, path.to_path_buf(), None),
            Err(err) => Config::from_file(ConfigFile::default(), path.to_path_buf(), Some(err)),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Config::from_file(ConfigFile::default(), path.to_path_buf(), None)
        }
        Err(err) => Config::from_file(
            ConfigFile::default(),
            path.to_path_buf(),
            Some(err.to_string()),
        ),
    }
}

/// Load (once) the configuration from the default location.
pub fn init() -> &'static Config {
    CONFIG.get_or_init(|| load_from_path(&config_path()))
}

/// Access the loaded configuration, initializing defaults if necessary.
pub fn get() -> &'static Config {
    CONFIG.get_or_init(|| load_from_path(&config_path()))
}

/// Resolve the download directory from a CLI override, configuration, or the
/// platform default.
pub fn download_dir(cli_override: Option<PathBuf>) -> PathBuf {
    cli_override
        .or_else(|| get().download_dir.clone())
        .unwrap_or_else(crate::updater::default_download_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_config_values() {
        let parsed = parse_config(
            r#"
download_dir = "D:\\Drivers"
default_gpu = "RTX 3060"
nvidia_module = "open"
self_update = false
cache_ttl_minutes = 5
auto_refresh_minutes = 10
"#,
        )
        .unwrap();
        assert_eq!(
            parsed.download_dir.as_deref(),
            Some(Path::new("D:\\Drivers"))
        );
        assert_eq!(parsed.default_gpu.as_deref(), Some("RTX 3060"));
        assert_eq!(parsed.nvidia_module, NvidiaModulePreference::Open);
        assert!(!parsed.self_update);
        assert_eq!(parsed.cache_ttl_minutes, 5);
        assert_eq!(parsed.auto_refresh_minutes, 10);
    }

    #[test]
    fn uses_config_defaults() {
        let parsed = parse_config("").unwrap();
        assert_eq!(parsed.nvidia_module, NvidiaModulePreference::Auto);
        assert!(parsed.self_update);
        assert_eq!(parsed.cache_ttl_minutes, 30);
        assert_eq!(parsed.auto_refresh_minutes, 15);
    }

    #[test]
    fn rejects_invalid_config() {
        let err = parse_config("nvidia_module = \"nightly\"").unwrap_err();
        assert!(!err.is_empty());
    }

    #[test]
    fn default_template_parses_with_default_values() {
        let parsed = parse_config(DEFAULT_CONFIG_TEMPLATE).unwrap();
        assert_eq!(parsed.nvidia_module, NvidiaModulePreference::Auto);
        assert!(parsed.self_update);
        assert_eq!(parsed.cache_ttl_minutes, 30);
        assert_eq!(parsed.auto_refresh_minutes, 15);
        assert!(parsed.download_dir.is_none());
        assert!(parsed.default_gpu.is_none());
    }

    #[test]
    fn reports_missing_file_as_default_without_error() {
        let dir = std::env::temp_dir().join(format!("gpupdate-config-test-{}", std::process::id()));
        let config = load_from_path(&dir.join("does-not-exist.toml"));
        assert!(config.load_error.is_none());
        assert!(config.self_update);
    }
}
