# gpupdate

[![CI](https://github.com/daglaroglou/gpupdate/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/daglaroglou/gpupdate/actions/workflows/ci.yml)
[![Release](https://github.com/daglaroglou/gpupdate/actions/workflows/release.yml/badge.svg)](https://github.com/daglaroglou/gpupdate/actions/workflows/release.yml)
[![Rust 1.88+](https://img.shields.io/badge/rust-1.88%2B-orange?logo=rust)](https://www.rust-lang.org/)
[![Dependabot](https://img.shields.io/badge/dependabot-enabled-025E8C?logo=dependabot&logoColor=white)](https://github.com/daglaroglou/gpupdate/blob/main/.github/dependabot.yml)

A Windows and Linux GPU driver updater written in Rust with a clean command-line interface and an interactive terminal UI.

On Windows, `gpupdate` detects display adapters, looks up the latest NVIDIA driver, compares it with the installed version, downloads the installer, and can launch it with administrator rights. On Linux, it detects PCI display devices through sysfs, checks the distribution's NVIDIA package candidate, and installs updates with the appropriate package manager (pacman on Arch-based distributions, apt on Debian-based distributions).

## Features

- **Cross-platform GPU detection**: WMI/CIM (`Win32_VideoController`) on Windows and sysfs PCI scanning (`/sys/bus/pci/devices`, display class `0x03xxxx`) on Linux, with friendly device names from `lspci` when available.
- **NVIDIA driver lookup on Windows**: uses NVIDIA's official Feature Lookup, product catalog, and manual driver lookup services.
- **Distro-aware NVIDIA updates on Linux**: selects the right package using `pacman` metadata on Arch-based distributions or `apt-cache`/`dpkg-query` on Debian/Ubuntu, including kernel headers for DKMS packages.
- **Version comparison**: normalises Windows driver versions such as `32.0.16.2147` to `621.47`, and compares three-part Linux versions such as `570.86.16` and `550.54.14`.
- **Installer download (Windows)**: saves to `%USERPROFILE%\Downloads` (or a custom folder) with a progress bar, `.part` safety, and resume-free re-use of existing files unless `--force` is given.
- **Elevated installation (Windows)**: launches the installer through the Windows UAC prompt, supporting interactive and silent (`-s [-clean] -noreboot`) modes.
- **Package installation (Linux)**: installs the selected NVIDIA driver package with `pacman -S --needed --noconfirm` or `apt-get update` followed by `apt-get install -y`, using `sudo`, `doas`, or direct execution when already root.
- **Interactive TUI** (`gpupdate ui`): GPU list, driver/package details, release notes, download progress on Windows, and install confirmation. On Linux it restores the terminal before running the package manager and re-enters the UI afterwards.
- **Machine-readable output**: `--json` for `check` and `gpus`, including the selected Linux package details.
- **Other vendors**: AMD and Intel GPUs are detected and reported with their installed driver/kernel version and a link to the vendor's driver page. Automatic lookup/updates are NVIDIA-only. Virtual display adapters are hidden by default and can be shown with `--all`.

## Requirements

- Windows 10 or Windows 11 (64-bit), or Linux:
  - Arch-based distributions using `pacman` (Arch, EndeavourOS, CachyOS, Manjaro, etc.)
  - Debian/Ubuntu-based distributions using `apt`/`dpkg`
  - Other Linux distributions still get GPU detection and reporting, but automatic package installation requires one of the two families above.
- NVIDIA GPUs for automatic update checks (AMD/Intel are detected for manual updates).
- On Linux: `sudo` or `doas` when not running as root, and `lspci` (from `pciutils`) is optional for friendly adapter names.
- For building: Rust 1.88+ (edition 2024) with Cargo.

## Build

### Windows

```powershell
cargo build --release
```

The executable is written to `target\release\gpupdate.exe`.

### Linux

```bash
cargo build --release
# Binary: target/release/gpupdate
```

The Linux build needs a C compiler and CMake for the TLS dependency stack, as provided by standard build-essential packages on CI runners.

### Development checks

The same checks run in CI:

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets --all-features
cargo doc --locked --no-deps --all-features
```

Optional local coverage report (Linux/macOS or WSL):

```bash
cargo install cargo-llvm-cov
cargo llvm-cov --locked --all-targets --all-features --lcov --output-path lcov.info
```

## CI, releases, and Dependabot

The repository is automated with GitHub Actions and Dependabot. See [`.github/workflows/README.md`](.github/workflows/README.md) for the full workflow reference.

| Automation | File | Trigger | What it does |
| --- | --- | --- | --- |
| **CI** | `.github/workflows/ci.yml` | Pushes to `main`, pull requests to `main`, weekly schedule, manual dispatch | Runs formatting checks, Clippy on Linux and Windows, tests on Linux and Windows with stable Rust and MSRV 1.88.0, rustdoc checks, coverage report, and release builds with downloadable Linux/Windows artifacts and SHA-256 checksums |
| **Release** | `.github/workflows/release.yml` | Tags matching `v*.*.*`, manual dispatch | Tests and builds both platforms, publishes the raw `gpupdate-linux-x86_64` and `gpupdate-windows-x86_64.exe` executables with `SHA256SUMS.txt`, and creates a GitHub Release with generated notes |
| **Dependabot** | `.github/dependabot.yml` | Weekly on Mondays (UTC) | Opens grouped pull requests for Cargo and GitHub Actions dependency updates |
| **Dependabot auto-merge** | `.github/workflows/dependabot-automerge.yml` | Dependabot pull requests targeting `main` | Enables squash auto-merge for minor and patch updates once required CI checks pass; major updates stay manual |

Dependabot auto-merge uses GitHub's native auto-merge feature. It requires **Allow auto-merge** to be enabled in the repository settings and branch protection on `main` with the CI jobs as required status checks. Without required checks, GitHub has nothing to wait for and would merge the pull request immediately. Major version bumps are never auto-merged.

### Creating a release

1. Update `version` in `Cargo.toml` and refresh `Cargo.lock`.
2. Commit the change and push it to `main`.
3. Tag the commit and push the tag:

   ```powershell
   git tag v0.1.0
   git push origin v0.1.0
   ```

The release workflow publishes only the executables and their checksums on the GitHub Releases page: `gpupdate-linux-x86_64`, `gpupdate-windows-x86_64.exe`, and `SHA256SUMS.txt`. On Linux, mark the downloaded binary executable with `chmod +x gpupdate-linux-x86_64`. Tags containing a hyphen (for example `v0.2.0-beta.1`) are marked as prereleases. Maintainers can also start the workflow manually with a tag name from the Actions tab.

### Build artifacts

Every CI run uploads:

- `gpupdate-windows-x86_64` — `gpupdate-windows-x86_64.zip` and `SHA256SUMS-windows.txt`
- `gpupdate-linux-x86_64` — `gpupdate-linux-x86_64.tar.gz` and `SHA256SUMS-linux.txt`
- `coverage-lcov` — `lcov.info` coverage report from Linux

These CI artifacts are separate from GitHub Release assets, which contain only the raw executables and `SHA256SUMS.txt`.

## Project layout

```text
src/
  main.rs      CLI entry point, commands, and terminal output
  tui.rs       Interactive terminal UI (ratatui)
  updater.rs   Check, download, install, and GPU selection logic
  nvidia.rs    Windows NVIDIA catalog and driver lookup
  gpu.rs       Cross-platform GPU model and Windows display adapter detection
  linux.rs     Linux sysfs/lspci GPU detection and driver version discovery
  package.rs   Linux distro detection and pacman/apt package workflows
  version.rs   NVIDIA version parsing and comparison
  models.rs    NVIDIA API response models and decoding helpers
  error.rs     Error types
  sysutil.rs   Platform helpers and byte formatting
.github/
  dependabot.yml
  workflows/
    ci.yml
    dependabot-automerge.yml
    release.yml
    README.md
```

## Usage

Running `gpupdate` with no command performs a driver update check. On Windows, double-clicking `gpupdate.exe` opens a console window and runs that check; when the program is the only process in its console window, it prints `Press Enter to exit...` and waits so the output stays visible before the window closes.

```text
gpupdate [OPTIONS] [COMMAND]

Commands:
  check     Check installed GPUs for driver updates (default)
  gpus      List detected display adapters
  download  Download the latest driver installer (Windows)
  install   Install the latest driver for a GPU (Linux package or Windows installer)
  ui        Launch the interactive terminal UI

Options:
  --no-color    Disable colored output
  -h, --help    Print help
  -V, --version Print version
```

Colored output is also disabled automatically when output is redirected, when `NO_COLOR` is set, or when `TERM=dumb`.

### Check for updates

```powershell
gpupdate
gpupdate check
gpupdate check --gpu 1
gpupdate check --gpu "RTX 3060"
gpupdate check --json
gpupdate check --all
```

- `--gpu <INDEX|NAME>` checks a single GPU (1-based index or case-insensitive name substring).
- `--json` prints the full result list as JSON. On Linux each NVIDIA status includes the selected package and candidate version.
- `--all` includes virtual/software display adapters.

Exit status is non-zero if any GPU check ended in an error. Unsupported (non-NVIDIA) GPUs do not cause a failure.

### List GPUs

```powershell
gpupdate gpus
gpupdate gpus --all
gpupdate gpus --json
```

### Download a driver (Windows)

```powershell
gpupdate download
gpupdate download --gpu 2
gpupdate download --gpu "GTX 1660" --output D:\Drivers
gpupdate download --force
gpupdate download --dry-run
```

Without `--gpu`, the first NVIDIA GPU with an update is selected (or the first NVIDIA GPU if none has an update). Existing installers in the download folder are re-used unless `--force` / `-f` is passed. `--dry-run` prints the URL and destination without downloading.

On Linux there is no standalone installer download because drivers are installed from distribution repositories. `gpupdate download` explains this; `gpupdate download --dry-run` previews the selected package and package manager command instead.

### Install a driver

```powershell
gpupdate install
gpupdate install --gpu 1
gpupdate install --yes
gpupdate install --silent --yes
gpupdate install --silent --clean --yes
gpupdate install --dry-run
```

**Windows** — the installer is downloaded first if it is not already present, then launched via Windows UAC elevation.

- Without `--yes` / `-y`, `gpupdate` asks for confirmation. If stdin is not an interactive terminal, it refuses to launch the installer.
- Default mode runs the normal NVIDIA installer UI.
- `--silent` runs the installer with `-s -noreboot` and waits for completion.
- `--clean` adds `-clean` (only has an effect in silent mode).
- `--dry-run` shows what would be downloaded and launched without doing it.

**Linux** — `gpupdate install` checks the distribution package repository and installs the NVIDIA driver package directly with the system package manager after confirmation.

- Arch-based: selects an already-installed NVIDIA driver package if present, otherwise `nvidia-lts` for `-lts` kernels, `nvidia-dkms` for `-zen`/`-hardened`/`-rt` kernels, or `nvidia`. A matching `linux-*-headers` package is added for DKMS packages when derivable and not already installed. Installs with `pacman -S --needed --noconfirm`.
- Debian/Ubuntu: selects an already-installed `nvidia-driver`/`nvidia-driver-<branch>` package if present, otherwise `nvidia-driver` when available, or the highest `nvidia-driver-<digits>` package from the apt cache. Installs with `apt-get update` then `apt-get install -y`.
- Uses `sudo` or `doas` when not running as root; runs the package manager directly when effective UID is 0.
- `--silent` sets `DEBIAN_FRONTEND=noninteractive` for apt installs. Pacman commands always run with `--noconfirm` as part of the package workflow.
- `--clean` is Windows-only and returns a clear error on Linux.
- `--dry-run` shows the selected distro, package, version, and package manager commands without installing.
- AMD/Intel and unsupported distributions are reported as unsupported for automatic package installation; use the vendor guide link printed by `check` or the TUI.

> **Note:** Reboot after installing or updating a driver so the new kernel module is loaded. On Windows, installers are launched with `-noreboot`.

### Interactive terminal UI

```powershell
gpupdate ui
# or
gpupdate tui
```

The UI requires an interactive terminal. It shows detected GPUs on the left and details plus notes on the right.

| Key | Action |
| --- | --- |
| `↑`/`↓` or `j`/`k` | Select a GPU |
| `Home`/`End` or `g`/`G` | Jump to first/last GPU |
| `r` | Refresh GPU and driver/package information |
| `d` | Download the latest driver (Windows; on Linux shows a notice to use `i`) |
| `D` | Force re-download of the latest driver (Windows; on Linux shows a notice to use `i`) |
| `i` or `Enter` | Install the driver/package (with confirmation) |
| `o` | Open the release/package guide page in the browser (`xdg-open` on Linux) |
| `PgUp`/`PgDn` or `[`/`]` | Scroll release/package notes |
| `?` or `h` | Toggle help |
| `q`, `Esc`, or `Ctrl+C` | Quit |

A confirmation dialog is shown before installing. Sending `y` proceeds; `n` or `Esc` cancels. On Windows the installer is launched with administrator permission; on Linux the TUI restores the terminal before running the package manager (which may prompt for credentials), waits for completion, and then re-enters the UI.

## How it works

### Windows

1. Display adapters are queried with PowerShell `Get-CimInstance Win32_VideoController`.
2. Physical adapters are identified by PCI PNP device IDs (`VEN_`, `DEV_`, `SUBSYS_`); virtual adapters are filtered unless `--all` is used.
3. For NVIDIA GPUs, the device ID is mapped to NVIDIA's product family via `FeatureLookup`.
4. The NVIDIA driver page catalog is parsed to resolve product series/product ids (`psid`, `pfid`) for the desktop/catalog lookup (64-bit Windows 10/11, `osID=57`).
5. `DriverManualLookup` returns the latest WHQL DCH driver, including download URL, size, release date, and release notes.
6. The installed Windows driver version is converted to the NVIDIA marketing version and compared numerically with the latest version.
7. The installer is streamed to disk with progress reporting, then launched elevated with `Start-Process -Verb RunAs`.

### Linux

1. `/sys/bus/pci/devices/*` is scanned for display-class devices (`0x03xxxx`), reading vendor, device, subsystem IDs, driver, and uevent data. Results are sorted by PCI slot address.
2. `lspci -s <slot> -mm` supplies human-readable vendor/device names when `lspci` is installed; otherwise a vendor/device ID fallback is used.
3. Known virtual vendors (such as QEMU, Virtio, VMware, VirtualBox, Hyper-V, and Parallels) and virtual drivers/devices are marked non-physical and hidden unless `--all` is passed.
4. Installed NVIDIA driver versions are read from `/proc/driver/nvidia/version`, falling back to `/sys/module/nvidia/version` and `nvidia-smi`. AMD/Intel drivers report `/sys/module/<driver>/version` or the running kernel release.
5. `/etc/os-release` (with `/etc/arch-release` and `/etc/debian_version` fallbacks) determines whether the system is Arch-based, Debian-based, or unsupported.
6. The package manager's candidate version is queried (`pacman -Si` or `apt-cache policy`/`apt-cache show`) and compared with the loaded/installed driver version. The distribution repository is the source of truth for available updates.
7. `gpupdate install` runs the corresponding non-interactive package command with privilege elevation as needed.

## Troubleshooting

- **"No NVIDIA GPU found"**: automatic updates are only available for NVIDIA adapters. Run `gpupdate gpus --all` to see all adapters, including virtual ones.
- **"Could not match ... to NVIDIA's driver lookup catalog"**: NVIDIA may have changed its lookup page or the GPU may be very new. Check `gpupdate check --json` for the error message and update the tool.
- **UAC prompt is declined or fails**: installation is cancelled and an error is printed. Run `gpupdate install` from an elevated terminal if needed.
- **Downloaded installer already exists**: pass `--force` to `download`/`install` or press `D` in the TUI to download it again.
- **TUI cannot start**: `gpupdate ui` needs stdout and stdin to be a terminal. Use `gpupdate check` in scripts or non-interactive environments.
- **Linux distro not supported for install**: automatic package installation supports Arch-based and Debian/Ubuntu-based families. Other distributions still support `gpus` and `check` reporting; install NVIDIA drivers using the vendor or distribution guide.
- **Linux apt has no candidate**: enable the `non-free` (Debian) or `restricted`/multiverse (Ubuntu) repositories as appropriate, then run `sudo apt-get update` and retry.
- **Linux pacman package database is stale**: run `sudo pacman -Syu` to refresh mirrors and package databases, then retry `gpupdate check`.
- **No physical GPUs in WSL or a VM**: virtual adapters are hidden by default. Use `gpupdate gpus --all` to see them; driver installation inside a VM or WSL is managed by the host.
- **Linux install permission error**: run as root or install `sudo`/`doas`; `gpupdate install --dry-run` shows the exact package manager commands without running them.
