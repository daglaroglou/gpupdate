#![cfg_attr(target_os = "windows", windows_subsystem = "console")]

mod amd;
mod cache;
mod config;
mod driver;
mod error;
mod gpu;
mod history;
mod http;
mod intel;
mod linux;
mod models;
mod nvidia;
mod package;
mod safety;
mod self_update;
mod sysutil;
mod tui;
mod updater;
mod version;

use std::collections::BTreeMap;
use std::fs;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
#[cfg(not(windows))]
use std::process::Command;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand};
use serde::Serialize;

use crate::config::NvidiaModulePreference;
use crate::error::{AppError, AppResult};
use crate::gpu::{Vendor, detect_gpus};
use crate::history::HistoryEvent;
use crate::http::make_download_client;
use crate::sysutil::format_bytes;
use crate::updater::{
    GpuStatus, InstallOptions, UpdateStatus, check_gpus, download_destination, download_file,
    launch_installer, select_gpu,
};

const ABOUT: &str = "Check for, download, and install GPU driver updates";
const LONG_ABOUT: &str = "GPU Driver Updater

Detects installed display adapters, looks up the latest NVIDIA, AMD, or Intel
driver, compares it with the installed version, downloads the installer, and
can launch it with administrator rights on Windows.

On Linux, GPUs are detected through sysfs/PCI and NVIDIA, AMD, and Intel
drivers are installed with the distribution package manager (pacman on Arch,
apt on Debian/Ubuntu, dnf on Fedora/RHEL, and zypper on openSUSE/SLES).

Run without a command to check for updates, or use `gpupdate ui` for an
interactive terminal interface.";

const AFTER_HELP: &str = "Examples:
  gpupdate                          Check all GPUs for driver updates
  gpupdate ui                       Launch the interactive terminal UI
  gpupdate gpus                     List detected GPUs
  gpupdate check --json             Machine-readable status output
  gpupdate check --quiet --exit-code  CI-friendly check (exit 100 if updates)
  gpupdate download --gpu 1         Download the latest driver (Windows)
  gpupdate install --gpu 1 --yes    Download (if needed) and launch installer
  gpupdate install --silent --yes   Silent install with UAC elevation (Windows)
  gpupdate install --dry-run        Preview the distro package command (Linux)
  gpupdate self-update --check      Check for a newer gpupdate release
  gpupdate history                  Show recent check/install history
  gpupdate doctor                   Inspect configuration and detected tools
  gpupdate schedule install         Schedule a daily update check
  gpupdate config --init            Create a commented config.toml template";

#[derive(Parser, Debug)]
#[command(
    name = "gpupdate",
    version,
    about = ABOUT,
    long_about = LONG_ABOUT,
    after_help = AFTER_HELP
)]
struct Cli {
    /// Disable colored output
    #[arg(long, global = true)]
    no_color: bool,

    /// Skip checking GitHub Releases for a newer gpupdate version
    #[arg(long, global = true)]
    no_self_update: bool,

    /// Prefer NVIDIA open kernel modules on Linux (overrides config)
    #[arg(long, global = true, conflicts_with = "nvidia_proprietary")]
    nvidia_open: bool,

    /// Prefer NVIDIA proprietary kernel modules on Linux (overrides config)
    #[arg(long, global = true)]
    nvidia_proprietary: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Check installed GPUs for driver updates (default)
    Check(CheckArgs),
    /// List detected display adapters
    #[command(alias = "list")]
    Gpus(GpusArgs),
    /// Download and launch the latest driver installer (Windows)
    Download(DownloadArgs),
    /// Install the latest driver for a GPU (Linux package or Windows installer)
    Install(InstallArgs),
    /// Launch the interactive terminal UI
    #[command(alias = "tui")]
    Ui,
    /// Check for and install a newer gpupdate release
    SelfUpdate(SelfUpdateArgs),
    /// Show recent check, download, install, and self-update history
    History(HistoryArgs),
    /// Diagnose configuration, tools, cache, and GPU detection
    Doctor(DoctorArgs),
    /// Schedule or inspect automatic driver checks
    Schedule(ScheduleArgs),
    /// Show effective configuration or create a config.toml template
    Config(ConfigArgs),
}

#[derive(Args, Debug, Clone, Default)]
struct CheckArgs {
    /// Only check the GPU matching this 1-based index or name
    #[arg(long)]
    gpu: Option<String>,

    /// Print results as JSON
    #[arg(long)]
    json: bool,

    /// Include virtual display adapters
    #[arg(long)]
    all: bool,

    /// Exit with code 100 when updates are available (1 on errors)
    #[arg(long)]
    exit_code: bool,

    /// Suppress normal output (use with --exit-code or --notify)
    #[arg(long, short = 'q')]
    quiet: bool,

    /// Send a desktop notification with the result
    #[arg(long)]
    notify: bool,
}

#[derive(Args, Debug, Clone, Default)]
struct GpusArgs {
    /// Print results as JSON
    #[arg(long)]
    json: bool,

    /// Include virtual display adapters
    #[arg(long)]
    all: bool,
}

#[derive(Args, Debug, Clone, Default)]
struct DownloadArgs {
    /// GPU index or name (defaults to the first supported GPU with an update)
    #[arg(long)]
    gpu: Option<String>,

    /// Directory to save the installer in [default: Downloads] (Windows only)
    #[arg(long, short = 'o')]
    output: Option<PathBuf>,

    /// Download again even if the installer already exists (Windows only)
    #[arg(long, short = 'f')]
    force: bool,

    /// Preview what would be downloaded (Linux: installed) without doing it
    #[arg(long)]
    dry_run: bool,
}

#[derive(Args, Debug, Clone, Default)]
struct InstallArgs {
    /// GPU index or name (defaults to the first supported GPU with an update)
    #[arg(long)]
    gpu: Option<String>,

    /// Directory to save the installer in [default: Downloads] (Windows only)
    #[arg(long, short = 'o')]
    output: Option<PathBuf>,

    /// Download the installer again even if it already exists (Windows only)
    #[arg(long, short = 'f')]
    force: bool,

    /// Run non-interactively (Windows: vendor-specific silent flags; Linux: noninteractive package install)
    #[arg(long)]
    silent: bool,

    /// Perform a clean installation (NVIDIA silent mode only; Windows only)
    #[arg(long)]
    clean: bool,

    /// Skip the confirmation prompt
    #[arg(long, short = 'y')]
    yes: bool,

    /// Preview what would be downloaded, installed, or launched without doing it
    #[arg(long)]
    dry_run: bool,

    /// Skip Authenticode signature verification of the installer (Windows only)
    #[arg(long)]
    skip_verify: bool,

    /// Create a Windows System Restore point before launching the installer
    #[arg(long)]
    restore_point: bool,
}

#[derive(Args, Debug, Clone, Default)]
struct SelfUpdateArgs {
    /// Only report whether an update is available (exit code 100 when available)
    #[arg(long)]
    check: bool,
}

#[derive(Args, Debug, Clone)]
struct HistoryArgs {
    /// Maximum number of events to show
    #[arg(long, default_value_t = 20)]
    limit: usize,

    /// Print events as JSON
    #[arg(long)]
    json: bool,

    /// Delete the history file
    #[arg(long)]
    clear: bool,
}

impl Default for HistoryArgs {
    fn default() -> Self {
        Self {
            limit: 20,
            json: false,
            clear: false,
        }
    }
}

#[derive(Args, Debug, Clone, Default)]
struct DoctorArgs {
    /// Print diagnostics as JSON
    #[arg(long)]
    json: bool,
}

#[derive(Args, Debug, Clone)]
struct ScheduleArgs {
    #[command(subcommand)]
    command: ScheduleCommand,
}

#[derive(Subcommand, Debug, Clone)]
enum ScheduleCommand {
    /// Install a daily task/timer that runs `gpupdate check --quiet --notify`
    Install(ScheduleInstallArgs),
    /// Remove the scheduled task/timer
    Remove,
    /// Show the scheduled task/timer status
    Status,
}

#[derive(Args, Debug, Clone)]
struct ScheduleInstallArgs {
    /// Time of day in 24-hour HH:MM format
    #[arg(long, default_value = "09:00")]
    time: String,
}

#[derive(Args, Debug, Clone, Default)]
struct ConfigArgs {
    /// Create a commented config.toml template (fails if it already exists)
    #[arg(long)]
    init: bool,

    /// Overwrite an existing config.toml when used with --init
    #[arg(long)]
    force: bool,

    /// Print the configuration file path only
    #[arg(long)]
    path: bool,
}

#[derive(Clone, Copy)]
struct Palette {
    enabled: bool,
}

impl Palette {
    fn new(enabled: bool) -> Self {
        Self { enabled }
    }

    fn paint(&self, code: &str, text: impl AsRef<str>) -> String {
        let text = text.as_ref();
        if self.enabled {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    fn bold(&self, text: impl AsRef<str>) -> String {
        self.paint("1", text)
    }

    fn dim(&self, text: impl AsRef<str>) -> String {
        self.paint("2", text)
    }

    fn red(&self, text: impl AsRef<str>) -> String {
        self.paint("31", text)
    }

    fn green(&self, text: impl AsRef<str>) -> String {
        self.paint("32", text)
    }

    fn yellow(&self, text: impl AsRef<str>) -> String {
        self.paint("33", text)
    }

    fn cyan(&self, text: impl AsRef<str>) -> String {
        self.paint("36", text)
    }

    fn link(&self, text: impl AsRef<str>) -> String {
        self.paint("4;36", text)
    }
}

fn color_enabled(no_color: bool) -> bool {
    if no_color || std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    if std::env::var("TERM").is_ok_and(|t| t.eq_ignore_ascii_case("dumb")) {
        return false;
    }
    std::io::stdout().is_terminal()
}

/// Return true when this process is the only one attached to its console,
/// which is the case when the executable was launched by double-clicking or
/// from a shortcut rather than from an existing shell.
#[cfg(windows)]
fn owns_console_window() -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetConsoleProcessList(process_list: *mut u32, process_count: u32) -> u32;
    }

    let mut processes = [0u32; 16];
    // SAFETY: `processes` is a valid writable buffer of `processes.len()` elements.
    let count = unsafe { GetConsoleProcessList(processes.as_mut_ptr(), processes.len() as u32) };
    count == 1
}

/// Keep the console window open after a double-click launch so the output
/// remains readable.
#[cfg(windows)]
fn keep_console_open() {
    if !owns_console_window() || !std::io::stdin().is_terminal() {
        return;
    }
    println!();
    print!("Press Enter to exit...");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let palette = Palette::new(color_enabled(cli.no_color));
    let no_self_update = cli.no_self_update;
    let loaded_config = config::init();
    if let Some(err) = &loaded_config.load_error {
        eprintln!(
            "{} Failed to load {}: {err}. Using defaults.",
            palette.yellow("warning:"),
            loaded_config.config_path.display()
        );
    }

    if cli.nvidia_open {
        config::set_nvidia_module_override(Some(NvidiaModulePreference::Open));
    } else if cli.nvidia_proprietary {
        config::set_nvidia_module_override(Some(NvidiaModulePreference::Proprietary));
    }

    let is_self_update_command = matches!(&cli.command, Some(Commands::SelfUpdate(_)));
    if !no_self_update
        && !is_self_update_command
        && config::get().self_update
        && std::env::var_os(self_update::DISABLE_SELF_UPDATE_ENV).is_none()
        && std::env::var_os(self_update::SELF_UPDATED_ENV).is_none()
    {
        match self_update::ensure_updated(palette) {
            Ok(Some(code)) => {
                #[cfg(windows)]
                keep_console_open();
                return code;
            }
            Ok(None) => {}
            Err(err) => {
                eprintln!(
                    "{} Self-update failed: {err}. Continuing with current version.",
                    palette.yellow("warning:")
                );
            }
        }
    }

    let code = match dispatch(cli, palette) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("{} {err}", palette.red("error:"));
            ExitCode::FAILURE
        }
    };

    #[cfg(windows)]
    keep_console_open();

    code
}

fn dispatch(cli: Cli, palette: Palette) -> AppResult<ExitCode> {
    match cli.command.unwrap_or(Commands::Check(CheckArgs::default())) {
        Commands::Check(args) => handle_check(args, palette),
        Commands::Gpus(args) => handle_gpus(args, palette),
        Commands::Download(args) => handle_download(args, palette),
        Commands::Install(args) => handle_install(args, palette),
        Commands::Ui => {
            if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
                return Err(AppError::msg(
                    "The interactive UI requires a terminal (TTY). Use `gpupdate check` for non-interactive output.",
                ));
            }
            tui::run_tui()?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::SelfUpdate(args) => self_update::explicit_update(palette, args.check),
        Commands::History(args) => handle_history(args),
        Commands::Doctor(args) => handle_doctor(args, palette),
        Commands::Schedule(args) => handle_schedule(args, palette),
        Commands::Config(args) => handle_config(args, palette),
    }
}

fn handle_check(args: CheckArgs, palette: Palette) -> AppResult<ExitCode> {
    let statuses = check_gpus(args.all)?;
    let mut statuses = if let Some(selector) = args.gpu.as_deref() {
        vec![select_gpu(&statuses, Some(selector))?.clone()]
    } else {
        statuses
    };
    if let Some(default_gpu) = config::get().default_gpu.as_deref()
        && args.gpu.is_none()
        && !statuses.is_empty()
        && let Ok(selected) = select_gpu(&statuses, Some(default_gpu))
    {
        statuses = vec![selected.clone()];
    }

    history::record_check_statuses(&statuses);

    let updates = statuses
        .iter()
        .filter(|s| s.status == UpdateStatus::UpdateAvailable)
        .count();
    let errors = statuses
        .iter()
        .filter(|s| s.status == UpdateStatus::Error)
        .count();

    if args.notify {
        let body = notify_summary(&statuses, updates, errors);
        if !sysutil::notify("gpupdate", &body) && !args.quiet {
            eprintln!(
                "{} Desktop notifications are not available on this system.",
                palette.yellow("warning:")
            );
        }
    }

    if !args.quiet {
        if args.json {
            println!("{}", serde_json::to_string_pretty(&statuses)?);
        } else if statuses.is_empty() {
            println!(
                "{}",
                palette.yellow("No physical display adapters were detected.")
            );
        } else {
            println!("{}", palette.bold("GPU Driver Update Check"));
            println!();
            for (i, status) in statuses.iter().enumerate() {
                print_status_card(status, palette);
                if i + 1 < statuses.len() {
                    println!();
                }
            }
            print_summary(&statuses, palette);
        }
    }

    let has_errors = errors > 0;
    Ok(if has_errors {
        ExitCode::FAILURE
    } else if args.exit_code && updates > 0 {
        ExitCode::from(100)
    } else {
        ExitCode::SUCCESS
    })
}

fn notify_summary(statuses: &[GpuStatus], updates: usize, errors: usize) -> String {
    if statuses.is_empty() {
        return "No physical display adapters were detected.".to_string();
    }
    if updates > 0 {
        let details: Vec<String> = statuses
            .iter()
            .filter(|s| s.status == UpdateStatus::UpdateAvailable)
            .map(|s| {
                format!(
                    "{} ({} -> {})",
                    s.gpu.name,
                    s.installed_version,
                    s.latest_version().unwrap_or("?")
                )
            })
            .collect();
        let mut body = format!(
            "{updates} driver update(s) available: {}",
            details.join("; ")
        );
        if errors > 0 {
            body.push_str(&format!("; {errors} lookup error(s)"));
        }
        return body;
    }
    if errors > 0 {
        return format!("Driver check failed for {errors} GPU(s).");
    }
    format!("All {} GPU(s) are up to date.", statuses.len())
}

fn field_label(palette: Palette, label: &str) -> String {
    palette.cyan(format!("{:<11}", format!("{label}:")))
}

fn print_status_card(status: &GpuStatus, palette: Palette) {
    let gpu = &status.gpu;
    let title = format!("GPU {}: {}", gpu.index, gpu.name);
    println!(
        "{}  {}",
        palette.bold(&title),
        palette.dim(format!("[{}]", gpu.vendor.label()))
    );

    let installed = match (&status.normalized_version, gpu.driver_version.trim()) {
        (Some(norm), raw) if raw.is_empty() || norm == raw => norm.clone(),
        (Some(norm), raw) => format!("{norm} ({raw})"),
        (None, "") => "Unknown".to_string(),
        (None, raw) => raw.to_string(),
    };
    let installed_line = match &gpu.driver_date {
        Some(date) if !date.is_empty() => format!("{installed}  •  {date}"),
        _ => installed,
    };
    println!("  {} {}", field_label(palette, "Installed"), installed_line);

    if let Some(driver) = &status.latest {
        println!(
            "  {} {}  {}",
            field_label(palette, "Latest"),
            palette.bold(&driver.version),
            driver.name
        );
        let mut meta = Vec::new();
        if !driver.release_date.is_empty() {
            meta.push(driver.release_date.clone());
        }
        if !driver.file_size.is_empty() {
            meta.push(driver.file_size.clone());
        }
        if driver.is_whql {
            meta.push("WHQL".to_string());
        }
        if driver.is_beta {
            meta.push("Beta".to_string());
        }
        if !meta.is_empty() {
            println!(
                "  {} {}",
                field_label(palette, "Release"),
                palette.dim(meta.join("  •  "))
            );
        }
        if !driver.download_url.trim().is_empty() {
            println!(
                "  {} {}",
                field_label(palette, "Download"),
                palette.link(&driver.download_url)
            );
        } else if let Some(package) = &status.package {
            println!(
                "  {} {} ({})",
                field_label(palette, "Package"),
                palette.bold(&package.package),
                package.manager.label()
            );
        }
    } else {
        println!(
            "  {} {}",
            field_label(palette, "Latest"),
            palette.dim("Not available")
        );
    }

    let status_text = match status.status {
        UpdateStatus::UpToDate => palette.green("● Up to date"),
        UpdateStatus::UpdateAvailable => palette.paint("1;33", "▲ Update available"),
        UpdateStatus::Unsupported => palette.dim("○ Unsupported"),
        UpdateStatus::Error => palette.red("✖ Error"),
        UpdateStatus::Unknown => palette.yellow("? Unknown"),
    };
    println!("  {} {}", field_label(palette, "Status"), status_text);

    match status.status {
        UpdateStatus::UpdateAvailable => {
            let hint = if cfg!(target_os = "linux") {
                format!("gpupdate install --gpu {}", gpu.index)
            } else {
                format!(
                    "gpupdate install --gpu {}   (or: gpupdate download --gpu {})",
                    gpu.index, gpu.index
                )
            };
            println!("  {} {}", field_label(palette, "Hint"), palette.cyan(hint));
            if cfg!(target_os = "linux")
                && let Some(message) = &status.message
            {
                println!(
                    "  {} {}",
                    field_label(palette, "Details"),
                    palette.cyan(message)
                );
            }
        }
        UpdateStatus::Error | UpdateStatus::Unknown => {
            if let Some(message) = &status.message {
                println!(
                    "  {} {}",
                    field_label(palette, "Details"),
                    palette.red(message)
                );
            }
        }
        UpdateStatus::Unsupported => {
            if let Some(message) = &status.message {
                println!(
                    "  {} {}",
                    field_label(palette, "Note"),
                    palette.dim(message)
                );
            }
        }
        UpdateStatus::UpToDate => {
            if let Some(message) = &status.message {
                println!(
                    "  {} {}",
                    field_label(palette, "Note"),
                    palette.dim(message)
                );
            }
        }
    }
}

fn print_summary(statuses: &[GpuStatus], palette: Palette) {
    let updates = statuses
        .iter()
        .filter(|s| s.status == UpdateStatus::UpdateAvailable)
        .count();
    let errors = statuses
        .iter()
        .filter(|s| s.status == UpdateStatus::Error)
        .count();
    let unsupported = statuses
        .iter()
        .filter(|s| s.status == UpdateStatus::Unsupported)
        .count();

    let mut parts = vec![format!("{} GPU(s) checked", statuses.len())];
    if updates > 0 {
        parts.push(format!("{updates} update(s) available"));
    } else {
        parts.push("no updates available".to_string());
    }
    if errors > 0 {
        parts.push(format!("{errors} error(s)"));
    }
    if unsupported > 0 {
        parts.push(format!("{unsupported} unsupported"));
    }

    println!();
    let summary = parts.join("  •  ");
    if errors > 0 || updates > 0 {
        println!("{} {}", palette.bold("Summary:"), palette.yellow(summary));
    } else {
        println!("{} {}", palette.bold("Summary:"), palette.green(summary));
    }
}

fn handle_gpus(args: GpusArgs, palette: Palette) -> AppResult<ExitCode> {
    let mut gpus = detect_gpus()?;
    if !args.all {
        gpus.retain(|gpu| gpu.physical);
        crate::gpu::reindex(&mut gpus);
    }

    if args.json {
        println!("{}", serde_json::to_string_pretty(&gpus)?);
        return Ok(ExitCode::SUCCESS);
    }

    if gpus.is_empty() {
        println!(
            "{}",
            palette.yellow("No physical display adapters were detected.")
        );
        return Ok(ExitCode::SUCCESS);
    }

    let display_names: Vec<String> = gpus
        .iter()
        .map(|gpu| {
            if gpu.physical {
                gpu.name.clone()
            } else {
                format!("{} (virtual)", gpu.name)
            }
        })
        .collect();
    let name_width = display_names
        .iter()
        .map(|name| name.chars().count())
        .max()
        .unwrap_or(3)
        .max("GPU".len());
    let driver_width = gpus
        .iter()
        .map(|g| {
            g.normalized_driver_version()
                .map(|v| {
                    if g.driver_version.trim().is_empty() || g.driver_version.trim() == v {
                        v.chars().count()
                    } else {
                        format!("{v} ({})", g.driver_version).chars().count()
                    }
                })
                .unwrap_or_else(|| g.driver_version.chars().count())
                .max(1)
        })
        .max()
        .unwrap_or(6)
        .max("DRIVER".len());

    println!("{}", palette.bold("Detected Display Adapters"));
    println!(
        "  {}  {}  {}  {}  {}",
        palette.cyan(format!("{:<2}", "#")),
        palette.cyan(format!("{:<name_width$}", "GPU")),
        palette.cyan(format!("{:<8}", "VENDOR")),
        palette.cyan(format!("{:<driver_width$}", "DRIVER")),
        palette.cyan("DATE")
    );
    for (gpu, name) in gpus.iter().zip(display_names.iter()) {
        let driver = gpu
            .normalized_driver_version()
            .map(|v| {
                if gpu.driver_version.trim().is_empty() || gpu.driver_version.trim() == v {
                    v
                } else {
                    format!("{v} ({})", gpu.driver_version)
                }
            })
            .unwrap_or_else(|| {
                if gpu.driver_version.is_empty() {
                    "-".to_string()
                } else {
                    gpu.driver_version.clone()
                }
            });
        let date = gpu.driver_date.as_deref().unwrap_or("-");
        let vendor = gpu.vendor.label();
        let vendor_text = if gpu.vendor.supports_auto_update() {
            palette.green(format!("{:<8}", vendor))
        } else {
            palette.dim(format!("{:<8}", vendor))
        };
        println!(
            "  {:<2}  {:<name_width$}  {}  {:<driver_width$}  {}",
            gpu.index, name, vendor_text, driver, date
        );
    }
    println!();
    let physical = gpus.iter().filter(|g| g.physical).count();
    let virtual_count = gpus.len().saturating_sub(physical);
    let summary = if virtual_count > 0 {
        format!(
            "{physical} physical and {virtual_count} virtual adapter(s) listed. Run `gpupdate check` for driver update status."
        )
    } else {
        format!(
            "{physical} physical GPU(s) detected. Run `gpupdate check` for driver update status."
        )
    };
    println!("{}", palette.dim(summary));
    Ok(ExitCode::SUCCESS)
}

struct ProgressPrinter {
    interactive: bool,
    enabled_color: bool,
    last_draw: Option<Instant>,
    last_time: Instant,
    last_bytes: u64,
    speed_bps: f64,
    drew_any: bool,
}

impl ProgressPrinter {
    fn new(interactive: bool, palette: Palette) -> Self {
        let now = Instant::now();
        Self {
            interactive,
            enabled_color: palette.enabled,
            last_draw: None,
            last_time: now,
            last_bytes: 0,
            speed_bps: 0.0,
            drew_any: false,
        }
    }

    fn update(&mut self, downloaded: u64, total: Option<u64>) {
        if !self.interactive {
            return;
        }
        let now = Instant::now();
        if let Some(last) = self.last_draw {
            let finished = total.is_some_and(|t| downloaded >= t);
            if !finished && now.duration_since(last) < Duration::from_millis(80) {
                return;
            }
        }
        let elapsed = now.duration_since(self.last_time).as_secs_f64();
        if elapsed >= 0.4 {
            let delta = downloaded.saturating_sub(self.last_bytes) as f64;
            self.speed_bps = delta / elapsed;
            self.last_time = now;
            self.last_bytes = downloaded;
        }
        self.last_draw = Some(now);
        self.drew_any = true;

        const BAR_WIDTH: usize = 26;
        let ratio = total
            .map(|t| {
                if t == 0 {
                    0.0
                } else {
                    (downloaded as f64 / t as f64).clamp(0.0, 1.0)
                }
            })
            .unwrap_or(0.0);
        let filled = (ratio * BAR_WIDTH as f64).round() as usize;
        let bar = format!(
            "{}{}",
            "#".repeat(filled.min(BAR_WIDTH)),
            "-".repeat(BAR_WIDTH.saturating_sub(filled.min(BAR_WIDTH)))
        );
        let percent = format!("{:>5.1}%", ratio * 100.0);
        let sizes = match total {
            Some(t) => format!("{} / {}", format_bytes(downloaded), format_bytes(t)),
            None => format_bytes(downloaded),
        };
        let speed = format!("{}/s", format_bytes(self.speed_bps.max(0.0) as u64));
        let line = format!("Downloading [{bar}] {percent}  {sizes}  {speed}");
        let line = if self.enabled_color {
            format!("\x1b[36m{line}\x1b[0m")
        } else {
            line
        };
        print!("\r\x1b[2K{line}");
        let _ = std::io::stdout().flush();
    }

    fn finish(&mut self) {
        if self.drew_any {
            println!();
        }
    }
}

fn announce_selected_gpu(status: &GpuStatus, statuses: &[GpuStatus], palette: Palette) {
    let supported_count = statuses
        .iter()
        .filter(|s| s.gpu.physical && s.gpu.vendor.supports_auto_update())
        .count();
    if supported_count > 1 {
        println!(
            "{}",
            palette.dim(format!(
                "Selected {} (use --gpu to choose another GPU).",
                status.gpu.name
            ))
        );
    }
}

fn require_driver(status: &GpuStatus) -> AppResult<crate::driver::DriverInfo> {
    status.latest.clone().ok_or_else(|| {
        let detail = status
            .message
            .clone()
            .unwrap_or_else(|| "no driver lookup result".to_string());
        AppError::msg(format!(
            "No {} is available for {}: {detail}",
            if cfg!(target_os = "linux") {
                "driver package"
            } else {
                "driver download"
            },
            status.gpu.name
        ))
    })
}

fn perform_download(
    driver: &crate::driver::DriverInfo,
    destination: &std::path::Path,
    palette: Palette,
) -> AppResult<u64> {
    println!(
        "{} {} v{}",
        palette.bold("Downloading"),
        driver.name,
        driver.version
    );
    println!(
        "  {:<9} {}",
        palette.dim("From:"),
        palette.link(&driver.download_url)
    );
    println!("  {:<9} {}", palette.dim("To:"), destination.display());
    if !driver.file_size.is_empty() {
        println!("  {:<9} {}", palette.dim("Size:"), driver.file_size);
    }

    safety::ensure_download_space(destination, &driver.file_size)?;

    let client = make_download_client()?;
    let interactive = std::io::stdout().is_terminal();
    let mut printer = ProgressPrinter::new(interactive, palette);
    let result = download_file(
        &client,
        &driver.download_url,
        destination,
        |downloaded, total| printer.update(downloaded, total),
    );
    printer.finish();
    result
}

fn handle_download(args: DownloadArgs, palette: Palette) -> AppResult<ExitCode> {
    if cfg!(target_os = "linux") {
        return handle_download_linux(args, palette);
    }

    let statuses = check_gpus(false)?;
    let selector = gpu_selector(args.gpu.as_deref());
    let status = select_gpu(&statuses, selector.as_deref())?;
    let driver = require_driver(status)?;
    let dir = config::download_dir(args.output.clone());
    let destination = download_destination(&dir, &driver, status.gpu.vendor);

    announce_selected_gpu(status, &statuses, palette);

    if args.dry_run {
        println!("{} {}", palette.bold("GPU:"), status.gpu.name);
        println!(
            "{} {} v{}",
            palette.bold("Driver:"),
            driver.name,
            driver.version
        );
        println!(
            "{} {}",
            palette.bold("URL:"),
            palette.link(&driver.download_url)
        );
        println!("{} {}", palette.bold("Destination:"), destination.display());
        if destination.exists() && !args.force {
            println!(
                "{}",
                palette.dim("Status: already downloaded (use --force to download again)")
            );
        } else {
            println!("{}", palette.dim("Status: would download"));
        }
        return Ok(ExitCode::SUCCESS);
    }

    if destination.exists() && !args.force {
        let size = std::fs::metadata(&destination)
            .map(|m| m.len())
            .unwrap_or(0);
        println!(
            "{} Already downloaded: {} ({})",
            palette.green("✔"),
            destination.display(),
            format_bytes(size)
        );
        println!("{}", palette.dim("Use --force to download it again."));
        return Ok(ExitCode::SUCCESS);
    }

    let size = perform_download(&driver, &destination, palette)?;
    history::record(
        HistoryEvent::now("download", "completed")
            .with_gpu(status.gpu.name.clone(), status.gpu.vendor.label())
            .with_versions(
                Some(status.installed_version.clone()),
                Some(driver.version.clone()),
            )
            .with_details(destination.display().to_string()),
    );
    println!(
        "{} Downloaded {} v{} ({}) to {}",
        palette.green("✔"),
        driver.name,
        driver.version,
        format_bytes(size),
        destination.display()
    );
    println!(
        "{}",
        palette.dim(format!(
            "Next: gpupdate install --gpu {} --output \"{}\"",
            status.gpu.index,
            dir.display()
        ))
    );
    Ok(ExitCode::SUCCESS)
}

fn handle_download_linux(args: DownloadArgs, palette: Palette) -> AppResult<ExitCode> {
    if !args.dry_run {
        return Err(AppError::msg(
            "On Linux, GPU drivers are installed with the system package manager (pacman, apt, dnf, or zypper). \
             Use `gpupdate install` instead (or `gpupdate install --dry-run` to preview the package command).",
        ));
    }

    let statuses = check_gpus(false)?;
    let selector = gpu_selector(args.gpu.as_deref());
    let status = select_gpu(&statuses, selector.as_deref())?;
    let driver = require_driver(status)?;
    let package = status.package.as_ref().ok_or_else(|| {
        AppError::msg(format!(
            "No distribution driver package is available for {}.",
            status.gpu.name
        ))
    })?;

    announce_selected_gpu(status, &statuses, palette);
    println!("{} {}", palette.bold("GPU:"), status.gpu.name);
    println!("{} {}", palette.bold("Distro:"), package.distro_name);
    println!(
        "{} {} ({})",
        palette.bold("Package:"),
        package.package,
        package.manager.label()
    );
    if !package.extra_packages.is_empty() {
        println!(
            "{} {}",
            palette.bold("Extra packages:"),
            package.extra_packages.join(", ")
        );
    }
    println!("{} {}", palette.bold("Version:"), driver.version);
    for command in crate::package::command_preview(package) {
        println!("{} {}", palette.bold("Command:"), command);
    }
    println!(
        "{}",
        palette.dim("Status: packages are downloaded by the system package manager during install")
    );
    Ok(ExitCode::SUCCESS)
}

fn handle_install(args: InstallArgs, palette: Palette) -> AppResult<ExitCode> {
    if cfg!(target_os = "linux") {
        handle_install_linux(args, palette)
    } else {
        handle_install_windows(args, palette)
    }
}

fn handle_install_linux(args: InstallArgs, palette: Palette) -> AppResult<ExitCode> {
    if args.clean {
        return Err(AppError::msg(
            "`--clean` is only supported on Windows for NVIDIA installers (it maps to -clean).",
        ));
    }

    let statuses = check_gpus(false)?;
    let selector = gpu_selector(args.gpu.as_deref());
    let status = select_gpu(&statuses, selector.as_deref())?;
    announce_selected_gpu(status, &statuses, palette);
    let driver = require_driver(status)?;
    let package = status.package.as_ref().ok_or_else(|| {
        AppError::msg(format!(
            "No distribution driver package is available for {}.",
            status.gpu.name
        ))
    })?;

    if args.dry_run {
        println!("{} {}", palette.bold("GPU:"), status.gpu.name);
        println!("{} {}", palette.bold("Distro:"), package.distro_name);
        println!(
            "{} {} ({})",
            palette.bold("Package:"),
            package.package,
            package.manager.label()
        );
        if !package.extra_packages.is_empty() {
            println!(
                "{} {}",
                palette.bold("Extra packages:"),
                package.extra_packages.join(", ")
            );
        }
        println!("{} {}", palette.bold("Version:"), driver.version);
        for command in crate::package::command_preview(package) {
            println!("{} {}", palette.bold("Command:"), command);
        }
        if status.status == UpdateStatus::UpdateAvailable {
            println!(
                "{}",
                palette.dim("Status: update available; would install package")
            );
        } else {
            println!("{}", palette.dim("Status: would install/reinstall package"));
        }
        if args.silent {
            println!(
                "{}",
                palette.dim(
                    "Mode: non-interactive package install (DEBIAN_FRONTEND=noninteractive on apt)"
                )
            );
        }
        return Ok(ExitCode::SUCCESS);
    }

    if !args.yes {
        if !std::io::stdin().is_terminal() {
            return Err(AppError::msg(
                "Refusing to install packages without confirmation. Pass --yes for non-interactive use.",
            ));
        }
        print!(
            "{} Install {} {} for {}? Administrator permission will be requested. [y/N] ",
            palette.bold("?"),
            package.package,
            driver.version,
            status.gpu.name
        );
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        let answer = answer.trim().to_ascii_lowercase();
        if answer != "y" && answer != "yes" {
            println!("{}", palette.yellow("Cancelled."));
            return Ok(ExitCode::SUCCESS);
        }
    }

    println!(
        "{} Installing {} {} with {} (administrator permission may be requested)...",
        palette.cyan("→"),
        package.package,
        driver.version,
        package.manager.label()
    );
    let options = InstallOptions {
        silent: args.silent,
        clean: false,
    };
    if let Err(err) = crate::package::install_package(package, &options) {
        history::record(
            HistoryEvent::now("install", "failed")
                .with_gpu(status.gpu.name.clone(), status.gpu.vendor.label())
                .with_versions(
                    Some(status.installed_version.clone()),
                    Some(driver.version.clone()),
                )
                .with_details(err.to_string()),
        );
        return Err(err);
    }
    history::record(
        HistoryEvent::now("install", "installed")
            .with_gpu(status.gpu.name.clone(), status.gpu.vendor.label())
            .with_versions(
                Some(status.installed_version.clone()),
                Some(driver.version.clone()),
            )
            .with_details(format!("{} ({})", package.package, package.manager.label())),
    );
    println!(
        "{} Driver package {} installed. A reboot may be required.",
        palette.green("✔"),
        package.package
    );
    Ok(ExitCode::SUCCESS)
}

fn handle_install_windows(args: InstallArgs, palette: Palette) -> AppResult<ExitCode> {
    let statuses = check_gpus(false)?;
    let selector = gpu_selector(args.gpu.as_deref());
    let status = select_gpu(&statuses, selector.as_deref())?;
    if args.clean && status.gpu.vendor != Vendor::Nvidia {
        return Err(AppError::msg(
            "`--clean` is only supported for NVIDIA drivers.",
        ));
    }
    let driver = require_driver(status)?;
    let dir = config::download_dir(args.output.clone());
    let destination = download_destination(&dir, &driver, status.gpu.vendor);

    announce_selected_gpu(status, &statuses, palette);

    let options = InstallOptions {
        silent: args.silent,
        clean: args.clean,
    };

    if args.dry_run {
        println!("{} {}", palette.bold("GPU:"), status.gpu.name);
        println!(
            "{} {} v{}",
            palette.bold("Driver:"),
            driver.name,
            driver.version
        );
        if destination.exists() && !args.force {
            println!("{} {}", palette.bold("Installer:"), destination.display());
            println!(
                "{}",
                palette.dim("Status: ready to launch (already downloaded)")
            );
        } else {
            println!(
                "{} {}",
                palette.bold("URL:"),
                palette.link(&driver.download_url)
            );
            println!("{} {}", palette.bold("Installer:"), destination.display());
            println!(
                "{}",
                palette.dim("Status: would download, then launch installer")
            );
        }
        if options.silent {
            let args = crate::updater::installer_silent_args(status.gpu.vendor, &options);
            let mode = if options.clean && status.gpu.vendor == Vendor::Nvidia {
                format!("Mode: silent + clean ({})", args.join(" "))
            } else {
                format!("Mode: silent ({})", args.join(" "))
            };
            println!("{}", palette.dim(mode));
        } else {
            println!(
                "{}",
                palette.dim("Mode: interactive installer (elevated via UAC)")
            );
        }
        return Ok(ExitCode::SUCCESS);
    }

    if destination.exists() && !args.force {
        let size = std::fs::metadata(&destination)
            .map(|m| m.len())
            .unwrap_or(0);
        println!(
            "{} Using already downloaded installer: {} ({})",
            palette.green("✔"),
            destination.display(),
            format_bytes(size)
        );
    } else {
        let size = perform_download(&driver, &destination, palette)?;
        history::record(
            HistoryEvent::now("download", "completed")
                .with_gpu(status.gpu.name.clone(), status.gpu.vendor.label())
                .with_versions(
                    Some(status.installed_version.clone()),
                    Some(driver.version.clone()),
                )
                .with_details(destination.display().to_string()),
        );
        println!(
            "{} Downloaded {} v{} ({}) to {}",
            palette.green("✔"),
            driver.name,
            driver.version,
            format_bytes(size),
            destination.display()
        );
    }

    if !args.yes {
        if !std::io::stdin().is_terminal() {
            return Err(AppError::msg(
                "Refusing to launch the installer without confirmation. Pass --yes for non-interactive use.",
            ));
        }
        print!(
            "{} Launch installer {} v{} for {}? Administrator permission will be requested. [y/N] ",
            palette.bold("?"),
            driver.name,
            driver.version,
            status.gpu.name
        );
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        let answer = answer.trim().to_ascii_lowercase();
        if answer != "y" && answer != "yes" {
            println!("{}", palette.yellow("Cancelled."));
            return Ok(ExitCode::SUCCESS);
        }
    }

    if !args.skip_verify {
        safety::verify_installer(&destination, status.gpu.vendor)?;
        println!("{} Installer signature verified.", palette.green("✔"));
    } else {
        println!(
            "{}",
            palette.yellow("warning: skipping Authenticode signature verification.")
        );
    }

    if args.restore_point {
        println!("{} Creating a System Restore point...", palette.cyan("→"));
        match safety::create_restore_point("gpupdate driver installation") {
            Ok(()) => println!("{} System Restore point created.", palette.green("✔")),
            Err(err) => eprintln!(
                "{} Could not create a System Restore point: {err}. Continuing.",
                palette.yellow("warning:")
            ),
        }
    }

    println!(
        "{} Launching installer (administrator permission may be requested)...",
        palette.cyan("→")
    );
    let mut event = HistoryEvent::now("install", "launched")
        .with_gpu(status.gpu.name.clone(), status.gpu.vendor.label())
        .with_versions(
            Some(status.installed_version.clone()),
            Some(driver.version.clone()),
        )
        .with_details(destination.display().to_string());
    match launch_installer(&destination, &options, status.gpu.vendor) {
        Ok(Some(0)) => {
            event.status = "completed".to_string();
            history::record(event);
            println!(
                "{} Installer completed. A reboot may be required.",
                palette.green("✔")
            );
        }
        Ok(Some(code)) => {
            event.status = "failed".to_string();
            event.details = Some(format!("installer exit code {code}"));
            history::record(event);
            println!(
                "{}",
                palette.yellow(format!(
                    "Installer exited with code {code}. A reboot may be required."
                ))
            );
        }
        Ok(None) => {
            history::record(event);
            println!(
                "{} Installer launched. Follow the on-screen instructions; a reboot may be required.",
                palette.green("✔")
            );
        }
        Err(err) => {
            event.status = "failed".to_string();
            event.details = Some(err.to_string());
            history::record(event);
            return Err(err);
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Resolve the GPU selector from the CLI argument or the configured default.
fn gpu_selector(cli: Option<&str>) -> Option<String> {
    cli.map(str::to_string)
        .or_else(|| config::get().default_gpu.clone())
}

fn handle_history(args: HistoryArgs) -> AppResult<ExitCode> {
    let path = config::history_path();
    if args.clear {
        match fs::remove_file(&path) {
            Ok(()) => println!("Cleared history at {}", path.display()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                println!("History is already empty ({}).", path.display());
            }
            Err(err) => return Err(err.into()),
        }
        return Ok(ExitCode::SUCCESS);
    }

    let events = history::read_recent(args.limit);
    if args.json {
        println!("{}", serde_json::to_string_pretty(&events)?);
        return Ok(ExitCode::SUCCESS);
    }
    if events.is_empty() {
        println!("No history recorded yet ({}).", path.display());
        return Ok(ExitCode::SUCCESS);
    }

    println!(
        "{:<23}  {:<9}  {:<16}  {:<28}  {:<9}  DETAILS",
        "TIME (UTC)", "ACTION", "STATUS", "GPU", "VERSION"
    );
    for event in events {
        let versions = match (&event.from_version, &event.to_version) {
            (Some(from), Some(to)) => format!("{from} -> {to}"),
            (Some(from), None) => from.clone(),
            (None, Some(to)) => format!("-> {to}"),
            (None, None) => "-".to_string(),
        };
        let gpu = event.gpu.as_deref().unwrap_or("-");
        let gpu_short: String = gpu.chars().take(28).collect();
        println!(
            "{:<23}  {:<9}  {:<16}  {:<28}  {:<9}  {}",
            history::format_timestamp(event.timestamp),
            event.action,
            event.status,
            gpu_short,
            versions,
            event.details.as_deref().unwrap_or("")
        );
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Serialize)]
struct DoctorReport {
    version: &'static str,
    platform: &'static str,
    architecture: &'static str,
    config_path: String,
    config_error: Option<String>,
    download_dir: String,
    default_gpu: Option<String>,
    nvidia_module: String,
    self_update: bool,
    cache_dir: String,
    cache_entries: usize,
    cache_ttl_secs: u64,
    auto_refresh_secs: u64,
    history_path: String,
    history_events: usize,
    history_file_bytes: u64,
    gpu_count: usize,
    gpus: Vec<String>,
    tools: BTreeMap<String, bool>,
}

fn command_exists(program: &str) -> bool {
    #[cfg(windows)]
    {
        let Some(paths) = std::env::var_os("PATH") else {
            return false;
        };
        let extensions: Vec<String> = std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
            .split(';')
            .filter(|ext| !ext.is_empty())
            .map(|ext| ext.to_ascii_lowercase())
            .collect();
        for dir in std::env::split_paths(&paths) {
            let direct = dir.join(program);
            if direct.is_file() {
                return true;
            }
            for ext in &extensions {
                if dir.join(format!("{program}{ext}")).is_file() {
                    return true;
                }
            }
        }
        false
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("PATH").is_some_and(|paths| {
            std::env::split_paths(&paths).any(|dir| {
                let candidate = dir.join(program);
                candidate.is_file()
            })
        })
    }
}

fn collect_doctor_report() -> DoctorReport {
    let cfg = config::get();
    let cache_dir = config::cache_dir();
    let cache_entries = fs::read_dir(&cache_dir)
        .map(|entries| entries.flatten().count())
        .unwrap_or(0);
    let history_path = config::history_path();
    let history_bytes = fs::metadata(&history_path).map(|m| m.len()).unwrap_or(0);
    let history_events = history::read_recent(usize::MAX).len();
    let detected = detect_gpus().unwrap_or_default();
    let gpus: Vec<String> = detected
        .iter()
        .map(|gpu| format!("#{} {} [{}]", gpu.index, gpu.name, gpu.vendor.label()))
        .collect();
    let gpu_count = detected.len();

    let mut tools = BTreeMap::new();
    let mut check = |name: &str| {
        tools.insert(name.to_string(), command_exists(name));
    };
    for tool in [
        "powershell",
        "schtasks",
        "winget",
        "notify-send",
        "systemctl",
        "pacman",
        "apt-get",
        "dnf",
        "zypper",
        "sudo",
        "git",
    ] {
        check(tool);
    }
    if let Some(manager) =
        crate::package::PackageManager::from_family(crate::package::detect_distro().family)
    {
        let binary = match manager {
            crate::package::PackageManager::Pacman => "pacman",
            crate::package::PackageManager::Apt => "apt-get",
            crate::package::PackageManager::Dnf => "dnf",
            crate::package::PackageManager::Zypper => "zypper",
        };
        check(binary);
    }

    DoctorReport {
        version: env!("CARGO_PKG_VERSION"),
        platform: std::env::consts::OS,
        architecture: std::env::consts::ARCH,
        config_path: cfg.config_path.display().to_string(),
        config_error: cfg.load_error.clone(),
        download_dir: config::download_dir(None).display().to_string(),
        default_gpu: cfg.default_gpu.clone(),
        nvidia_module: config::nvidia_module().label().to_string(),
        self_update: cfg.self_update,
        cache_dir: cache_dir.display().to_string(),
        cache_entries,
        cache_ttl_secs: cfg.cache_ttl_secs,
        auto_refresh_secs: cfg.auto_refresh_secs,
        history_path: history_path.display().to_string(),
        history_events,
        history_file_bytes: history_bytes,
        gpu_count,
        gpus,
        tools,
    }
}

fn handle_doctor(args: DoctorArgs, palette: Palette) -> AppResult<ExitCode> {
    let report = collect_doctor_report();
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(ExitCode::SUCCESS);
    }

    println!("{}", palette.bold("gpupdate doctor"));
    println!("  {:<18} {}", palette.cyan("Version:"), report.version);
    println!(
        "  {:<18} {} ({})",
        palette.cyan("Platform:"),
        report.platform,
        report.architecture
    );
    println!(
        "  {:<18} {}",
        palette.cyan("Config file:"),
        report.config_path
    );
    if let Some(err) = &report.config_error {
        println!(
            "  {:<18} {}",
            palette.cyan("Config error:"),
            palette.red(err)
        );
    }
    println!(
        "  {:<18} {}",
        palette.cyan("Download dir:"),
        report.download_dir
    );
    println!(
        "  {:<18} {}",
        palette.cyan("Default GPU:"),
        report.default_gpu.as_deref().unwrap_or("(first supported)")
    );
    println!(
        "  {:<18} {}",
        palette.cyan("NVIDIA module:"),
        report.nvidia_module
    );
    println!(
        "  {:<18} {}",
        palette.cyan("Self-update:"),
        if report.self_update {
            "enabled"
        } else {
            "disabled"
        }
    );
    println!(
        "  {:<18} {} ({} entries, TTL {}s)",
        palette.cyan("Cache:"),
        report.cache_dir,
        report.cache_entries,
        report.cache_ttl_secs
    );
    println!(
        "  {:<18} {} ({} events, {} bytes)",
        palette.cyan("History:"),
        report.history_path,
        report.history_events,
        report.history_file_bytes
    );
    println!(
        "  {:<18} enabled auto-refresh {}s",
        palette.cyan("TUI:"),
        report.auto_refresh_secs
    );
    println!(
        "  {:<18} {} detected",
        palette.cyan("GPUs:"),
        report.gpu_count
    );
    for gpu in &report.gpus {
        println!("    - {gpu}");
    }
    println!("  {}", palette.cyan("Tools:"));
    for (tool, available) in &report.tools {
        let status = if *available {
            palette.green("yes")
        } else {
            palette.dim("no")
        };
        println!("    {:<14} {status}", tool);
    }
    if let Some(asset) = self_update::platform_asset_name() {
        println!(
            "  {:<18} {} (signed checksums)",
            palette.cyan("Self-update asset:"),
            asset
        );
    }
    println!(
        "  {:<18} {}",
        palette.cyan("Report:"),
        if report.config_error.is_some() || report.gpu_count == 0 {
            palette.yellow("issues found")
        } else {
            palette.green("ok")
        }
    );
    Ok(ExitCode::SUCCESS)
}

fn parse_time_of_day(raw: &str) -> AppResult<(u32, u32)> {
    let trimmed = raw.trim();
    let Some((hour, minute)) = trimmed.split_once(':') else {
        return Err(AppError::msg(format!(
            "Invalid time '{raw}'. Use 24-hour HH:MM, for example 09:00."
        )));
    };
    let hour: u32 = hour
        .parse()
        .map_err(|_| AppError::msg(format!("Invalid hour in '{raw}'. Use HH:MM.")))?;
    let minute: u32 = minute
        .parse()
        .map_err(|_| AppError::msg(format!("Invalid minute in '{raw}'. Use HH:MM.")))?;
    if hour > 23 || minute > 59 {
        return Err(AppError::msg(format!(
            "Invalid time '{raw}'. Hour must be 00-23 and minute 00-59."
        )));
    }
    Ok((hour, minute))
}

#[cfg(windows)]
const SCHEDULE_TASK_NAME: &str = "gpupdate-check";

fn handle_schedule(args: ScheduleArgs, palette: Palette) -> AppResult<ExitCode> {
    match args.command {
        ScheduleCommand::Install(install) => {
            let (hour, minute) = parse_time_of_day(&install.time)?;
            schedule_install(hour, minute, palette)
        }
        ScheduleCommand::Remove => schedule_remove(palette),
        ScheduleCommand::Status => schedule_status(palette),
    }
}

#[cfg(windows)]
fn schedule_install(hour: u32, minute: u32, palette: Palette) -> AppResult<ExitCode> {
    let exe = std::env::current_exe()?;
    let command = format!("\"{}\" check --quiet --notify", exe.display());
    let time = format!("{hour:02}:{minute:02}");
    let status = crate::sysutil::hidden_command("schtasks")
        .args([
            "/Create",
            "/TN",
            SCHEDULE_TASK_NAME,
            "/TR",
            &command,
            "/SC",
            "DAILY",
            "/ST",
            &time,
            "/F",
        ])
        .status()?;
    if !status.success() {
        return Err(AppError::msg(format!(
            "schtasks failed to create the scheduled task (exit code {}).",
            status.code().unwrap_or(1)
        )));
    }
    println!(
        "{} Scheduled daily check at {time} as task '{SCHEDULE_TASK_NAME}'.",
        palette.green("✔")
    );
    println!(
        "{}",
        palette.dim(format!(
            "Task command: \"{}\" check --quiet --notify",
            exe.display()
        ))
    );
    Ok(ExitCode::SUCCESS)
}

#[cfg(not(windows))]
fn schedule_install(hour: u32, minute: u32, palette: Palette) -> AppResult<ExitCode> {
    let exe = std::env::current_exe()?;
    let unit_dir = systemd_user_dir();
    fs::create_dir_all(&unit_dir)?;
    let exe_quoted = exe
        .display()
        .to_string()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let service = format!(
        "[Unit]\nDescription=gpupdate driver update check\n\n[Service]\nType=oneshot\nExecStart=\"{exe_quoted}\" check --quiet --notify\n"
    );
    let timer = format!(
        "[Unit]\nDescription=Daily gpupdate driver update check\n\n[Timer]\nOnCalendar=*-*-* {hour:02}:{minute:02}:00\nPersistent=true\n\n[Install]\nWantedBy=timers.target\n"
    );
    fs::write(unit_dir.join("gpupdate-check.service"), service)?;
    fs::write(unit_dir.join("gpupdate-check.timer"), timer)?;

    let status = Command::new("systemctl")
        .args(["--user", "daemon-reload"])
        .status()?;
    if !status.success() {
        return Err(AppError::msg(
            "systemctl --user daemon-reload failed. Ensure a systemd user session is running.",
        ));
    }
    let status = Command::new("systemctl")
        .args(["--user", "enable", "--now", "gpupdate-check.timer"])
        .status()?;
    if !status.success() {
        return Err(AppError::msg(
            "systemctl --user enable --now gpupdate-check.timer failed.",
        ));
    }
    println!(
        "{} Scheduled daily user timer at {hour:02}:{minute:02} in {}.",
        palette.green("✔"),
        unit_dir.display()
    );
    Ok(ExitCode::SUCCESS)
}

#[cfg(not(windows))]
fn systemd_user_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("systemd").join("user");
    }
    let home = std::env::var_os("HOME").unwrap_or_default();
    PathBuf::from(home)
        .join(".config")
        .join("systemd")
        .join("user")
}

#[cfg(windows)]
fn schedule_remove(palette: Palette) -> AppResult<ExitCode> {
    let output = crate::sysutil::hidden_command("schtasks")
        .args(["/Delete", "/TN", SCHEDULE_TASK_NAME, "/F"])
        .output()?;
    if output.status.success() {
        println!(
            "{} Removed scheduled task '{SCHEDULE_TASK_NAME}'.",
            palette.green("✔")
        );
    } else {
        println!(
            "{} No scheduled task '{SCHEDULE_TASK_NAME}' was found.",
            palette.yellow("note:")
        );
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(not(windows))]
fn schedule_remove(palette: Palette) -> AppResult<ExitCode> {
    let unit_dir = systemd_user_dir();
    let timer_path = unit_dir.join("gpupdate-check.timer");
    let service_path = unit_dir.join("gpupdate-check.service");
    let _ = Command::new("systemctl")
        .args(["--user", "disable", "--now", "gpupdate-check.timer"])
        .status();
    let removed_timer = fs::remove_file(&timer_path).is_ok();
    let removed_service = fs::remove_file(&service_path).is_ok();
    let _ = Command::new("systemctl")
        .args(["--user", "daemon-reload"])
        .status();
    if removed_timer || removed_service {
        println!(
            "{} Removed gpupdate-check user timer from {}.",
            palette.green("✔"),
            unit_dir.display()
        );
    } else {
        println!(
            "{} No gpupdate-check user timer was installed.",
            palette.yellow("note:")
        );
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(windows)]
fn schedule_status(palette: Palette) -> AppResult<ExitCode> {
    let output = crate::sysutil::hidden_command("schtasks")
        .args(["/Query", "/TN", SCHEDULE_TASK_NAME, "/FO", "LIST"])
        .output()?;
    if output.status.success() {
        println!(
            "{}",
            palette.bold("Scheduled task (Windows Task Scheduler)")
        );
        print!("{}", String::from_utf8_lossy(&output.stdout));
    } else {
        println!(
            "{}",
            palette.yellow("No gpupdate scheduled task is installed.")
        );
        println!(
            "{}",
            palette.dim("Install one with: gpupdate schedule install --time 09:00")
        );
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(not(windows))]
fn schedule_status(palette: Palette) -> AppResult<ExitCode> {
    let unit_dir = systemd_user_dir();
    let timer_path = unit_dir.join("gpupdate-check.timer");
    if !timer_path.exists() {
        println!(
            "{}",
            palette.yellow("No gpupdate systemd user timer is installed.")
        );
        println!(
            "{}",
            palette.dim("Install one with: gpupdate schedule install --time 09:00")
        );
        return Ok(ExitCode::SUCCESS);
    }
    println!("{}", palette.bold("Scheduled timer (systemd user)"));
    println!("  Unit file: {}", timer_path.display());
    let output = Command::new("systemctl")
        .args([
            "--user",
            "list-timers",
            "gpupdate-check.timer",
            "--no-pager",
        ])
        .output();
    match output {
        Ok(output) if output.status.success() => {
            print!("{}", String::from_utf8_lossy(&output.stdout));
        }
        _ => {
            println!("  (run `systemctl --user status gpupdate-check.timer` for details)");
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn handle_config(args: ConfigArgs, palette: Palette) -> AppResult<ExitCode> {
    let path = config::config_path();
    if args.path {
        println!("{}", path.display());
        return Ok(ExitCode::SUCCESS);
    }
    if args.init {
        if path.exists() && !args.force {
            return Err(AppError::msg(format!(
                "Configuration file already exists at {}. Pass --force to overwrite it.",
                path.display()
            )));
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, config::DEFAULT_CONFIG_TEMPLATE)?;
        println!(
            "{} Wrote configuration template to {}.",
            palette.green("✔"),
            path.display()
        );
        return Ok(ExitCode::SUCCESS);
    }

    let cfg = config::get();
    println!("{}", palette.bold("Effective gpupdate configuration"));
    println!("  config_file      = {}", cfg.config_path.display());
    println!(
        "  download_dir     = {}",
        config::download_dir(None).display()
    );
    println!(
        "  default_gpu      = {}",
        cfg.default_gpu.as_deref().unwrap_or("(first supported)")
    );
    println!("  nvidia_module    = {}", config::nvidia_module().label());
    println!("  self_update      = {}", cfg.self_update);
    println!("  cache_ttl_secs   = {}", cfg.cache_ttl_secs);
    println!("  auto_refresh_secs= {}", cfg.auto_refresh_secs);
    println!("  cache_dir        = {}", config::cache_dir().display());
    println!("  history_file     = {}", config::history_path().display());
    if let Some(err) = &cfg.load_error {
        println!("  load_error       = {err}");
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_schedule_times() {
        assert_eq!(parse_time_of_day("09:00").unwrap(), (9, 0));
        assert_eq!(parse_time_of_day(" 23:59 ").unwrap(), (23, 59));
        assert_eq!(parse_time_of_day("0:05").unwrap(), (0, 5));
        assert!(parse_time_of_day("24:00").is_err());
        assert!(parse_time_of_day("12:60").is_err());
        assert!(parse_time_of_day("noon").is_err());
        assert!(parse_time_of_day("09").is_err());
    }
}
