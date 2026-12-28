#![cfg_attr(target_os = "windows", windows_subsystem = "console")]

mod amd;
mod driver;
mod error;
mod gpu;
mod http;
mod intel;
mod linux;
mod models;
mod nvidia;
mod package;
mod self_update;
mod sysutil;
mod tui;
mod updater;
mod version;

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand};

use crate::error::{AppError, AppResult};
use crate::gpu::{Vendor, detect_gpus};
use crate::http::make_download_client;
use crate::sysutil::format_bytes;
use crate::updater::{
    GpuStatus, InstallOptions, UpdateStatus, check_gpus, default_download_dir,
    download_destination, download_file, launch_installer, select_gpu,
};

const ABOUT: &str = "Check for, download, and install GPU driver updates";
const LONG_ABOUT: &str = "GPU Driver Updater

Detects installed display adapters, looks up the latest NVIDIA, AMD, or Intel
driver, compares it with the installed version, downloads the installer, and
can launch it with administrator rights on Windows.

On Linux, GPUs are detected through sysfs/PCI and NVIDIA, AMD, and Intel
drivers are installed with the distribution package manager (pacman on
Arch-based distributions and apt on Debian-based distributions).

Run without a command to check for updates, or use `gpupdate ui` for an
interactive terminal interface.";

const AFTER_HELP: &str = "Examples:
  gpupdate                          Check all GPUs for driver updates
  gpupdate ui                       Launch the interactive terminal UI
  gpupdate gpus                     List detected GPUs
  gpupdate check --json             Machine-readable status output
  gpupdate download --gpu 1         Download the latest driver (Windows)
  gpupdate install --gpu 1 --yes    Download (if needed) and launch installer
  gpupdate install --silent --yes   Silent install with UAC elevation (Windows)
  gpupdate install --dry-run        Preview the distro package command (Linux)";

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

    if !no_self_update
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
    }
}

fn handle_check(args: CheckArgs, palette: Palette) -> AppResult<ExitCode> {
    let statuses = check_gpus(args.all)?;
    let statuses = if let Some(selector) = args.gpu.as_deref() {
        vec![select_gpu(&statuses, Some(selector))?.clone()]
    } else {
        statuses
    };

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

    let has_errors = statuses.iter().any(|s| s.status == UpdateStatus::Error);
    Ok(if has_errors {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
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
    let status = select_gpu(&statuses, args.gpu.as_deref())?;
    let driver = require_driver(status)?;
    let dir = args.output.clone().unwrap_or_else(default_download_dir);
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
            "On Linux, GPU drivers are installed with the system package manager (pacman or apt). \
             Use `gpupdate install` instead (or `gpupdate install --dry-run` to preview the package command).",
        ));
    }

    let statuses = check_gpus(false)?;
    let status = select_gpu(&statuses, args.gpu.as_deref())?;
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
    let status = select_gpu(&statuses, args.gpu.as_deref())?;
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
    crate::package::install_package(package, &options)?;
    println!(
        "{} Driver package {} installed. A reboot may be required.",
        palette.green("✔"),
        package.package
    );
    Ok(ExitCode::SUCCESS)
}

fn handle_install_windows(args: InstallArgs, palette: Palette) -> AppResult<ExitCode> {
    let statuses = check_gpus(false)?;
    let status = select_gpu(&statuses, args.gpu.as_deref())?;
    if args.clean && status.gpu.vendor != Vendor::Nvidia {
        return Err(AppError::msg(
            "`--clean` is only supported for NVIDIA drivers.",
        ));
    }
    let driver = require_driver(status)?;
    let dir = args.output.clone().unwrap_or_else(default_download_dir);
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

    println!(
        "{} Launching installer (administrator permission may be requested)...",
        palette.cyan("→")
    );
    match launch_installer(&destination, &options, status.gpu.vendor)? {
        Some(0) => {
            println!(
                "{} Installer completed. A reboot may be required.",
                palette.green("✔")
            );
        }
        Some(code) => {
            println!(
                "{}",
                palette.yellow(format!(
                    "Installer exited with code {code}. A reboot may be required."
                ))
            );
        }
        None => {
            println!(
                "{} Installer launched. Follow the on-screen instructions; a reboot may be required.",
                palette.green("✔")
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}
