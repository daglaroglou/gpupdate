# gpupdate

[![CI](https://github.com/daglaroglou/gpupdate/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/daglaroglou/gpupdate/actions/workflows/ci.yml)
[![Release](https://github.com/daglaroglou/gpupdate/actions/workflows/release.yml/badge.svg)](https://github.com/daglaroglou/gpupdate/actions/workflows/release.yml)
[![Rust 1.88+](https://img.shields.io/badge/rust-1.88%2B-orange?logo=rust)](https://www.rust-lang.org/)
[![Dependabot](https://img.shields.io/badge/dependabot-enabled-025E8C?logo=dependabot&logoColor=white)](https://github.com/daglaroglou/gpupdate/blob/main/.github/dependabot.yml)

A Windows and Linux GPU driver updater written in Rust with a clean command-line interface and an interactive terminal UI.

On Windows, `gpupdate` detects display adapters, looks up the latest NVIDIA, AMD, or Intel driver, compares it with the installed version, downloads the installer, verifies its Authenticode signature and available disk space, and can launch it with administrator rights. On Linux, it detects PCI display devices through sysfs, checks the distribution's driver package candidate for NVIDIA, AMD, or Intel (including NVIDIA's open kernel modules on Turing and newer GPUs), and installs updates with `pacman`, `apt`, `dnf`, or `zypper` on Arch, Debian/Ubuntu, Fedora/RHEL, and openSUSE/SLES based distributions.

## Features

- **Cross-platform GPU detection**: WMI/CIM (`Win32_VideoController`) on Windows and sysfs PCI scanning (`/sys/bus/pci/devices`, display class `0x03xxxx`) on Linux, with friendly device names from `lspci` when available.
- **NVIDIA driver lookup on Windows**: uses NVIDIA's official Feature Lookup, product catalog, and manual driver lookup services.
- **AMD driver lookup on Windows**: reads the AMD driver catalog, matches the adapter (or Ryzen CPU for integrated Radeon graphics) to its product page, parses the Windows 11/10 download article, and reads the Windows Driver Store version from the release notes.
- **Intel driver lookup on Windows**: maps Arc, Arc Pro, and 6th–14th Gen processor graphics to Intel Download Center family pages and parses version, release date, size, installer URL, and release notes.
- **Distro-aware updates on Linux**: supports `pacman` on Arch-based distributions, `apt`/`dpkg` on Debian/Ubuntu, `dnf`/RPM on Fedora/RHEL, and `zypper` on openSUSE/SLES, including kernel headers for NVIDIA DKMS packages and the Mesa/VA-API userspace stacks for AMD and Intel.
- **NVIDIA open kernel modules on Linux**: `auto` (the default) prefers open modules on Turing (RTX 20 / GTX 16) and newer GPUs and preserves an installed driver flavour; override with `nvidia_module` in config or `--nvidia-open` / `--nvidia-proprietary`.
- **Version comparison**: normalises NVIDIA Windows driver versions such as `32.0.16.2147` to `621.47`, compares three-part NVIDIA Linux versions such as `570.86.16`, compares AMD/Intel Windows driver versions (such as `32.0.101.9261`), and compares Mesa package versions numerically. Linux AMD and Intel installed versions are read from the installed distribution packages.
- **Download progress and safety**: saves to `~/Downloads` (or a configured/custom folder) with a progress bar, atomic `.part` staging, and re-use of existing installers unless `--force` is given; checks free space with a 256 MB safety margin before downloading.
- **Windows installation safety**: verifies the installer's Authenticode signature and publisher before launch (bypass with `--skip-verify` only when intentional), supports an optional elevated System Restore point with `--restore-point`, and launches installers through the Windows UAC prompt.
- **Silent installs**: interactive and silent modes (NVIDIA `-s [-clean] -noreboot`, AMD `-install`, Intel `--overwrite -s`).
- **Package installation on Linux**: installs NVIDIA, AMD, or Intel driver packages using `pacman -S --needed --noconfirm`, `apt-get update` + `apt-get install -y`, `dnf install -y`, or `zypper --non-interactive install`, using `sudo`, `doas`, or direct execution when already root.
- **Signed self-updates**: `gpupdate self-update` and an automatically throttled startup check (every 24 hours) verify an Ed25519 signature over `SHA256SUMS.txt` before downloading and replacing the binary. Supports Linux/Windows on x86_64 and aarch64.
- **Automation-friendly checks**: `check --exit-code` (exit 100 when updates are available), `--quiet`, `--notify`, desktop notifications, and a JSON output mode.
- **Scheduled checks**: `gpupdate schedule install|status|remove` creates a daily `check --quiet --notify` run in Windows Task Scheduler or as a systemd user timer.
- **Configuration and history**: TOML configuration (`config.toml`), JSONL check/download/install/self-update history (`history.jsonl`), and environment overrides for paths, cache TTL, auto-refresh, and self-update timing.
- **Vendor HTTP cache**: caches vendor catalog and driver pages on disk with a configurable TTL, retries transient failures, and falls back to stale cached responses when offline.
- **Interactive TUI** (`gpupdate ui`, alias `gpupdate tui`): GPU list with filtering, driver/package details, release notes, cancellable downloads, an activity log, configurable auto-refresh, per-GPU last-install status, download progress, and install confirmation. On Linux it restores the terminal before running the package manager and re-enters the UI afterwards.
- **Diagnostics and packaging**: `gpupdate doctor` (text or JSON) inspects configuration, cache, history, tools, and GPU detection; winget, Scoop, and AUR manifest templates are included in `packaging/`.
- **Machine-readable output**: `--json` for `check`, `gpus`, `history`, and `doctor`, including Linux package details.
- **Other vendors**: Unknown GPUs are detected and reported with their installed driver/kernel version and a link to the vendor's driver page. Virtual display adapters are hidden by default and can be shown with `--all`.

## Requirements

- **Windows**: Windows 10 or Windows 11 on x64 or ARM64. PowerShell is used for WMI, Authenticode verification, toast notifications, and System Restore points. Creating a restore point requires System Protection to be enabled for the system drive.
- **Linux**: glibc-based x86_64 or aarch64 distribution supported by one of:
  - **Arch family** (`pacman`, `pacman` package queries): Arch, EndeavourOS, CachyOS, Manjaro, etc.
  - **Debian family** (`apt-cache`, `dpkg-query`, `apt-get`): Debian, Ubuntu, Linux Mint, Pop!_OS, etc.
  - **Fedora/RHEL family** (`dnf`, `rpm`): Fedora, RHEL, CentOS Stream, Rocky Linux, AlmaLinux, Nobara, Bazzite. NVIDIA packages come from RPM Fusion. On Fedora, enable the NVIDIA CUDA/RPM Fusion repository as documented by RPM Fusion.
  - **SUSE family** (`zypper`, `rpm`): openSUSE Leap/Tumbleweed, SLES. NVIDIA packages come from the openSUSE NVIDIA repository.
  - Other Linux distributions still get GPU detection and reporting, but automatic package installation requires one of the four families above.
- **Linux tools**: `sudo` or `doas` when not running as root. `lspci` (from `pciutils`) is optional for friendly adapter names. `notify-send` (from `libnotify`) is optional for `--notify` and scheduled notifications. A systemd user session is required for `gpupdate schedule` on Linux.
- **GPU**: NVIDIA, AMD, or Intel for automatic update checks. Other adapters are detected and reported as unsupported.
- **Building**: Rust 1.88+ (edition 2024) with Cargo.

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

The Linux build needs a C compiler and CMake for the TLS dependency stack, as provided by standard `build-essential` packages on CI runners.

For ARM64 releases and native ARM64 builds, use an ARM64 host or runner (the workflows use `ubuntu-24.04-arm` and `windows-11-arm`). Cross-compiling the TLS dependency stack requires additional cross C toolchains; native runners avoid that complexity.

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

## Packaging

The repository contains release packaging templates in [`packaging/`](packaging/README.md):

- `packaging/winget/` — Windows Package Manager portable installer manifests.
- `packaging/scoop/gpupdate.json` — Scoop manifest for Windows x64 and arm64.
- `packaging/aur/PKGBUILD` and `.SRCINFO` — Arch User Repository `gpupdate-bin` package for x86_64 and aarch64.

A Scoop bucket is published at [`daglaroglou/scoop-bucket`](https://github.com/daglaroglou/scoop-bucket):

```powershell
scoop bucket add gpupdate https://github.com/daglaroglou/scoop-bucket
scoop install gpupdate
```

On Windows, the operating system includes a built-in `gpupdate` command for
Group Policy, which takes precedence over the package on `PATH`. The Scoop
manifest also installs a `gpupdate-driver` alias; use `gpupdate-driver check`
or `gpupdate-driver ui` (or invoke the full path under Scoop's `shims`
directory). The winget package exposes the same `gpupdate-driver` command.

The manifests are kept in sync with the published release version, download URLs, and SHA-256 hashes. After publishing a new GitHub Release, download the four release binaries into a directory and run:

```bash
python3 packaging/update_manifests.py --version 0.4.0 --assets-dir ./release-assets
```

This updates the version, download URLs, and SHA-256 hashes. See [`packaging/README.md`](packaging/README.md) for validation and upstream submission instructions. Publishing to winget, Scoop buckets, or the AUR is an external maintainer step and is not automated by CI.

## CI, releases, and Dependabot

The repository is automated with GitHub Actions and Dependabot. See [`.github/workflows/README.md`](.github/workflows/README.md) for the full workflow and signing reference.

| Automation | File | Trigger | What it does |
| --- | --- | --- | --- |
| **CI** | `.github/workflows/ci.yml` | Pushes to `main`, pull requests to `main`, weekly schedule, manual dispatch | Runs formatting checks, Clippy on Linux and Windows, tests on Linux and Windows with stable Rust and MSRV 1.88.0 plus ARM64 tests, rustdoc checks, coverage report, and release builds with downloadable artifacts and SHA-256 checksums for Linux/Windows x86_64 and aarch64 |
| **Release** | `.github/workflows/release.yml` | Tags matching `v*.*.*`, manual dispatch | Tests and builds all four targets, publishes the four raw executables with `SHA256SUMS.txt` and the Ed25519-signed `SHA256SUMS.txt.sig`, and creates a GitHub Release with generated notes |
| **Dependabot** | `.github/dependabot.yml` | Weekly on Mondays (UTC) | Opens grouped pull requests for Cargo and GitHub Actions dependency updates |
| **Dependabot auto-merge** | `.github/workflows/dependabot-automerge.yml` | Dependabot pull requests targeting `main` | Enables squash auto-merge for minor and patch updates once required CI checks pass; major updates stay manual |

Dependabot auto-merge uses GitHub's native auto-merge feature. It requires **Allow auto-merge** to be enabled in the repository settings and branch protection on `main` with the CI jobs as required status checks. Without required checks, GitHub has nothing to wait for and would merge the pull request immediately. Major version bumps are never auto-merged.

### Release signing

Published releases are signed with Ed25519. `gpupdate` embeds the public key in `src/self_update.rs` (`RELEASE_PUBLIC_KEY_BASE64`), downloads `SHA256SUMS.txt` and `SHA256SUMS.txt.sig` from the GitHub Release, verifies the signature over the exact checksum-file bytes, and only then verifies the selected binary's SHA-256 digest. A release without a valid signature is refused by self-update.

The release workflow reads the base64-encoded 32-byte Ed25519 private seed from the `GPUPDATE_SIGNING_KEY` repository secret. It runs `.github/scripts/sign_checksums.py`, which also checks that the secret matches the public key embedded in the source tree. **Never commit the private seed.** If the secret is missing or mismatched, the release job fails rather than publishing an unsigned release.

A development keypair was generated with this change; its base64 private seed must be installed as the `GPUPDATE_SIGNING_KEY` Actions secret before the first signed release (or replace it with your own keypair and update the embedded public key). To rotate keys later, generate a new Ed25519 keypair, update `RELEASE_PUBLIC_KEY_BASE64` in `src/self_update.rs` and `EXPECTED_PUBLIC_KEY_BASE64` in `.github/scripts/sign_checksums.py`, set the new secret, and ship a release signed with the new key. Previously released binaries only trust the key they were built with.

For example, using PyNaCl (`python3 -m pip install pynacl`):

```python
import base64
from nacl.signing import SigningKey

key = SigningKey.generate()
print("public:", base64.b64encode(bytes(key.verify_key)).decode())
print("secret:", base64.b64encode(bytes(key)).decode())
```

### Creating a release

1. Update `version` in `Cargo.toml`, refresh `Cargo.lock`, update `CHANGELOG.md`, and refresh the packaging manifests for the new release if needed.
2. Run the local checks, commit the changes, and push them to `main`.
3. Tag the commit and push the tag:

   ```powershell
   git tag v0.4.0
   git push origin v0.4.0
   ```

The release workflow publishes raw executables and checksum/signature files on the GitHub Releases page:

- `gpupdate-linux-x86_64`
- `gpupdate-linux-aarch64`
- `gpupdate-windows-x86_64.exe`
- `gpupdate-windows-aarch64.exe`
- `SHA256SUMS.txt`
- `SHA256SUMS.txt.sig`

No archives or README files are attached to releases. On Linux, mark the downloaded binary executable with `chmod +x gpupdate-linux-x86_64` (or `gpupdate-linux-aarch64`). Tags containing a hyphen (for example `v0.4.0-beta.1`) are marked as prereleases. Maintainers can also start the workflow manually with a tag name from the Actions tab.

### Build artifacts

Every CI run uploads artifacts retained for 14 days:

- `gpupdate-windows-x86_64` — `gpupdate-windows-x86_64.zip` and `SHA256SUMS-windows-x86_64.txt`
- `gpupdate-windows-aarch64` — `gpupdate-windows-aarch64.zip` and `SHA256SUMS-windows-aarch64.txt`
- `gpupdate-linux-x86_64` — `gpupdate-linux-x86_64.tar.gz` and `SHA256SUMS-linux-x86_64.txt`
- `gpupdate-linux-aarch64` — `gpupdate-linux-aarch64.tar.gz` and `SHA256SUMS-linux-aarch64.txt`
- `coverage-lcov` — `lcov.info` coverage report from Linux

CI artifacts contain archives for convenience; GitHub Release assets contain the raw executables plus `SHA256SUMS.txt` and `SHA256SUMS.txt.sig`.

## Project layout

```text
src/
  main.rs      CLI entry point, commands, scheduling, doctor, and terminal output
  tui.rs       Interactive terminal UI (ratatui)
  updater.rs   Check, download, install, and GPU selection logic
  nvidia.rs    Windows NVIDIA catalog and driver lookup
  amd.rs       Windows AMD catalog, product page, and release notes parsing
  intel.rs     Windows Intel Download Center driver family parsing
  driver.rs    Shared driver metadata model
  gpu.rs       Cross-platform GPU model and Windows display adapter detection
  linux.rs     Linux sysfs/lspci GPU detection and driver version discovery
  package.rs   Linux distro detection and pacman/apt/dnf/zypper workflows
  version.rs   Version parsing and comparison for all vendors
  models.rs    NVIDIA API response models and HTML/decoding helpers
  http.rs      HTTP clients and browser-like request headers
  cache.rs     On-disk vendor HTTP response cache with TTL and stale fallback
  config.rs    TOML configuration, defaults, and environment overrides
  history.rs   JSONL history events and timestamps
  safety.rs    Disk-space checks, Authenticode verification, System Restore points
  self_update.rs  Signed self-update, startup throttling, and re-exec
  sysutil.rs   Platform helpers, notifications, and byte formatting
  error.rs     Error types
.github/
  dependabot.yml
  scripts/
    sign_checksums.py  Ed25519 release checksum signing helper
  workflows/
    ci.yml
    dependabot-automerge.yml
    release.yml
    README.md
packaging/
  README.md
  update_manifests.py
  winget/
  scoop/
  aur/
CHANGELOG.md
```

## Usage

Running `gpupdate` with no command performs a driver update check. On Windows, double-clicking `gpupdate.exe` opens a console window and runs that check; when the program is the only process in its console window, it prints `Press Enter to exit...` and waits so the output stays visible before the window closes.

```text
Usage: gpupdate [OPTIONS] [COMMAND]

Commands:
  check        Check installed GPUs for driver updates (default)
  gpus         List detected display adapters
  download     Download and launch the latest driver installer (Windows)
  install      Install the latest driver for a GPU (Linux package or Windows installer)
  ui           Launch the interactive terminal UI (alias: tui)
  self-update  Check for and install a newer gpupdate release
  history      Show recent check, download, install, and self-update history
  doctor       Diagnose configuration, tools, cache, and GPU detection
  schedule     Schedule or inspect automatic driver checks
  config       Show effective configuration or create a config.toml template

Options:
      --no-color          Disable colored output
      --no-self-update    Skip checking GitHub Releases for a newer gpupdate version
      --nvidia-open       Prefer NVIDIA open kernel modules on Linux (overrides config)
      --nvidia-proprietary  Prefer NVIDIA proprietary kernel modules on Linux (overrides config)
  -h, --help              Print help
  -V, --version           Print version
```

Global options can be placed before or after a subcommand. `--nvidia-open` and `--nvidia-proprietary` conflict and override the `nvidia_module` configuration value. Colored output is also disabled automatically when output is redirected, when `NO_COLOR` is set, or when `TERM=dumb`.

### Check for updates

```powershell
gpupdate
gpupdate check
gpupdate check --gpu 1
gpupdate check --gpu "RTX 3060"
gpupdate check --json
gpupdate check --all
gpupdate check --exit-code
gpupdate check --quiet --notify
```

- `--gpu <INDEX|NAME>` checks a single GPU (1-based index or case-insensitive name substring). If `default_gpu` is configured, it is used when `--gpu` is omitted.
- `--json` prints the full result list as JSON. On Linux each supported status includes the selected package manager, package, extra packages, and candidate version.
- `--all` includes virtual/software display adapters.
- `--exit-code` returns exit code **100** when one or more updates are available, **1** when any GPU check failed, and **0** otherwise (unsupported/up-to-date results do not fail). This is useful for scripts and CI.
- `--quiet` / `-q` suppresses normal output (including JSON output and notification-availability warnings) while still recording history and sending notifications.
- `--notify` sends a desktop notification summarising available updates, errors, or up-to-date status. Windows uses toast notifications through PowerShell; Linux uses `notify-send` when available. Unsupported environments print a warning unless `--quiet` is set.

Exit status without `--exit-code` is non-zero only when a GPU check ended in an error. Unsupported (unknown vendor or virtual) GPUs do not cause a failure. Every check records events in the JSONL history.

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

Without `--gpu`, the first supported GPU with an update is selected (preferring NVIDIA when present), or the first supported GPU if none has an update. The destination directory comes from `--output`, then `download_dir` in config, then `~/Downloads`. Existing installers in the download folder are re-used unless `--force` / `-f` is passed. Before downloading, `gpupdate` checks that the destination volume has enough free space for the advertised installer size plus a 256 MB safety margin. `--dry-run` prints the URL and destination without downloading. Downloads are written to a `.part` file and renamed into place on completion.

On Linux there is no standalone installer download because drivers are installed from distribution repositories. `gpupdate download` explains this; `gpupdate download --dry-run` previews the selected package and package-manager commands instead.

### Install a driver

```powershell
gpupdate install
gpupdate install --gpu 1
gpupdate install --yes
gpupdate install --silent --yes
gpupdate install --silent --clean --yes
gpupdate install --restore-point --yes
gpupdate install --dry-run
```

#### Windows

The installer is downloaded first if it is not already present (with the same disk-space check as `download`), then verified and launched via Windows UAC elevation.

- Without `--yes` / `-y`, `gpupdate` asks for confirmation. If stdin is not an interactive terminal, it refuses to launch the installer.
- Default mode runs the normal vendor installer UI.
- `--silent` runs the installer with vendor-specific silent flags and waits for completion: NVIDIA `-s -noreboot`, AMD `-install`, Intel `--overwrite -s`.
- `--clean` adds `-clean` for NVIDIA installers (only has an effect in silent mode) and returns an error for AMD/Intel.
- Before launch, the installer's Authenticode signature is checked with `Get-AuthenticodeSignature`; the status must be `Valid` and the signer subject must match the expected vendor (NVIDIA, AMD, or Intel). `--skip-verify` bypasses this check and prints a warning — only use it for a trusted installer you obtained yourself.
- `--restore-point` creates an elevated Windows System Restore point (`Checkpoint-Computer -RestorePointType DEVICE_DRIVER_INSTALL`) before launching the installer. If System Protection is disabled or restore-point creation fails, `gpupdate` prints a warning and continues.
- `--dry-run` shows what would be downloaded and launched without doing it.
- Downloads, launches, completions, and failures are recorded in history.

#### Linux

`gpupdate install` checks the distribution package repository and installs the NVIDIA, AMD, or Intel driver package stack directly with the system package manager after confirmation.

| Family | Package manager | NVIDIA selection | AMD / Intel selection | Install command |
| --- | --- | --- | --- | --- |
| Arch | `pacman` | Open modules (`nvidia-open-lts`, `nvidia-open-dkms`, `nvidia-open`) or proprietary (`nvidia-lts`, `nvidia-dkms`, `nvidia`) based on kernel flavour and preference; already-installed package preserved in `auto`; matching `linux-*-headers` added for DKMS when derivable | Mesa stack (`mesa`, `vulkan-radeon`, `libva-mesa-driver` for AMD; `mesa`, `vulkan-intel`, Intel VA driver for Intel) | `pacman -S --needed --noconfirm` |
| Debian/Ubuntu | `apt` | Installed driver preserved in `auto`; otherwise `nvidia-driver-<branch>-open`/`nvidia-driver-open` or `nvidia-driver`/highest `nvidia-driver-<digits>` branch | `libgl1-mesa-dri` with `mesa-vulkan-drivers`, `mesa-va-drivers`, and available Intel VA-API driver | `apt-get update` then `apt-get install -y` |
| Fedora/RHEL | `dnf` | `akmod-nvidia-open`/`kmod-nvidia-open` when open modules are preferred and available, otherwise `akmod-nvidia`/`kmod-nvidia`/`xorg-x11-drv-nvidia`; needs RPM Fusion repositories | `mesa-dri-drivers` plus `mesa-vulkan-drivers`/`mesa-va-drivers` and available Intel media driver | `dnf install -y` |
| openSUSE/SLES | `zypper` | `nvidia-video-G06` (or G05/G04 variant) plus `nvidia-open-driver-G06-signed-kmp-default` or `nvidia-driver-G06-kmp-default`; needs the openSUSE NVIDIA repository | `Mesa-dri` with `Mesa-gallium`, Vulkan, and VA-API packages | `zypper --non-interactive install` |

- **NVIDIA module preference**: `nvidia_module = "auto"` (default) selects open kernel modules on Turing (RTX 20 / GTX 16) and newer GPUs, preserving an already-installed package flavour; `"open"` and `"proprietary"` force the preference where packages exist. The global `--nvidia-open` and `--nvidia-proprietary` flags override config for a run. The actual package chosen is shown by `gpupdate check`, `gpupdate install --dry-run`, and the TUI.
- Uses `sudo` when installed, then `doas`, or runs directly when effective UID is 0.
- `--silent` sets `DEBIAN_FRONTEND=noninteractive` for `apt-get` commands. Pacman always runs with `--noconfirm`; dnf/zypper use their non-interactive flags.
- `--clean` is Windows-only and returns a clear error on Linux.
- `--dry-run` shows the selected distro, package, extra packages, version, and package-manager commands without installing.
- Unsupported distributions are reported as unsupported for automatic package installation; use the vendor guide link printed by `check` or the TUI.
- Install attempts, successes, and failures are recorded in history.

> **Note:** Reboot after installing or updating a driver so the new kernel module is loaded. Silent NVIDIA installs pass `-noreboot`; interactive installs use the vendor's normal UI.

### Self-update

```powershell
gpupdate self-update
gpupdate self-update --check
```

- `gpupdate self-update --check` prints whether a newer GitHub Release is available and exits with code **100** when an update is available, **0** when up to date, or **1** on error.
- `gpupdate self-update` downloads the release asset for the current platform/architecture, verifies the Ed25519 signature of `SHA256SUMS.txt` using the public key compiled into the binary, verifies the binary's SHA-256 digest, replaces the running executable (using a staged `.update` file and the `.old` rename pattern on Windows), and records a `self_update` history event. It does not re-run the command.
- The automatic startup check runs before normal commands, at most once every 24 hours (the last-check timestamp is stored in the cache directory), and re-executes the updated binary with the same arguments after a successful update. It is skipped for `self-update`, `--help`/`--version`, `--no-self-update`, `self_update = false` in config, when `GPUPDATE_NO_SELF_UPDATE` is set, or when the re-execution guard `GPUPDATE_SELF_UPDATED` is present.
- Startup self-update checks are best effort: network failures while fetching the latest release are skipped silently, while missing assets, missing/invalid signatures, or checksum failures are reported as non-fatal warnings and the current version continues. Explicit `gpupdate self-update` reports errors and fails with a non-zero exit code. Releases without a valid `SHA256SUMS.txt.sig` are refused.
- Release assets per platform: `gpupdate-linux-x86_64`, `gpupdate-linux-aarch64`, `gpupdate-windows-x86_64.exe`, `gpupdate-windows-aarch64.exe`.
- `GPUPDATE_SELF_UPDATE_INTERVAL_SECS` overrides the startup interval in seconds (`0` checks on every run). `GPUPDATE_NO_SELF_UPDATE=1` disables the startup check.

### Scheduled checks and notifications

```powershell
gpupdate schedule install
gpupdate schedule install --time 08:30
gpupdate schedule status
gpupdate schedule remove
```

`schedule install` registers a daily task that runs the current executable with `check --quiet --notify` at the given 24-hour `HH:MM` time (default `09:00`).

- **Windows**: creates a Task Scheduler task named `gpupdate-check` via `schtasks /Create /SC DAILY`.
- **Linux**: writes `gpupdate-check.service` and `gpupdate-check.timer` to `$XDG_CONFIG_HOME/systemd/user` (or `~/.config/systemd/user`), then runs `systemctl --user daemon-reload` and `systemctl --user enable --now gpupdate-check.timer`. The timer uses `Persistent=true`.

`schedule status` shows the task/timer details, and `schedule remove` deletes it. If you move or replace the `gpupdate` executable, reinstall the schedule so the stored path stays valid. Notifications use Windows toast notifications or `notify-send`; install `libnotify` on Linux desktop environments where it is absent.

### Configuration

```powershell
gpupdate config
gpupdate config --path
gpupdate config --init
gpupdate config --init --force
```

`gpupdate config` prints the effective configuration; `--path` prints only the config file path; `--init` writes a commented `config.toml` template (refuses to overwrite unless `--force` is given).

Default locations:

- **Windows**: config `%APPDATA%\gpupdate\config.toml`, history `%APPDATA%\gpupdate\history.jsonl`, cache `%LOCALAPPDATA%\gpupdate\cache`.
- **Linux**: config `$XDG_CONFIG_HOME/gpupdate/config.toml` (or `~/.config/gpupdate/config.toml`), history in the same config directory as `history.jsonl`, cache `$XDG_CACHE_HOME/gpupdate` (or `~/.cache/gpupdate`).
- If the platform variables are unset, paths fall back to `.gpupdate` in the current directory.

`config.toml` keys (all optional; missing values use defaults):

| Key | Default | Description |
| --- | --- | --- |
| `download_dir` | `~/Downloads` | Directory where Windows driver installers are saved. `--output` overrides it for one run. |
| `default_gpu` | none | GPU index or name substring used when `--gpu` is omitted. |
| `nvidia_module` | `"auto"` | Linux NVIDIA kernel module preference: `"auto"`, `"open"`, or `"proprietary"`. |
| `self_update` | `true` | Enable the throttled automatic startup self-update check. |
| `cache_ttl_minutes` | `30` | Vendor HTTP cache lifetime in minutes; `0` forces network requests. |
| `auto_refresh_minutes` | `15` | TUI automatic refresh interval in minutes; `0` disables auto-refresh. |

Environment variables override paths and timings (and some behavior):

| Variable | Effect |
| --- | --- |
| `GPUPDATE_CONFIG_DIR` | Overrides the config directory (and default history directory). |
| `GPUPDATE_CACHE_DIR` | Overrides the cache directory. |
| `GPUPDATE_HISTORY_FILE` | Overrides the history file path. |
| `GPUPDATE_CACHE_TTL_SECS` | Overrides cache TTL in seconds (takes precedence over `cache_ttl_minutes`). |
| `GPUPDATE_AUTO_REFRESH_SECS` | Overrides TUI auto-refresh in seconds (takes precedence over `auto_refresh_minutes`). |
| `GPUPDATE_SELF_UPDATE_INTERVAL_SECS` | Overrides the startup self-update interval in seconds. |
| `GPUPDATE_NO_SELF_UPDATE` | When set, skips the automatic startup self-update check. |
| `NO_COLOR` | Disables colored output. |

If `config.toml` cannot be parsed or read, `gpupdate` prints a warning and uses defaults; `gpupdate doctor` reports the load error. CLI flags override config values (`--gpu`, `--output`, `--nvidia-open`/`--nvidia-proprietary`).

### History

```powershell
gpupdate history
gpupdate history --limit 50
gpupdate history --json
gpupdate history --clear
```

History is stored as JSON Lines (one JSON object per line) in `history.jsonl`. Events record checks (per GPU), downloads, installs (including launch/completion/failure), and explicit self-updates, with UTC timestamps, GPU/vendor, versions, status, and details. `gpupdate history` shows the newest events first (`--limit` defaults to 20), `--json` prints the structured events, and `--clear` removes the history file. Malformed lines are ignored. The TUI also records checks, downloads, and installs.

### Diagnostics

```powershell
gpupdate doctor
gpupdate doctor --json
```

`doctor` reports the application version, platform/architecture, config path and load error, effective download directory, default GPU, NVIDIA module preference, self-update setting, cache directory/entry count/TTL, history path/event count/size, detected GPUs, and availability of relevant tools (`powershell`, `schtasks`, `winget`, `notify-send`, `systemctl`, `pacman`, `apt-get`, `dnf`, `zypper`, `sudo`, `git`, and the detected package manager). `--json` prints the same report as JSON. The report ends with `ok` or `issues found` (issues means a config load error or zero detected GPUs).

### Caching

Vendor catalog/driver metadata HTTP responses are cached under the cache directory with a filename derived from the SHA-256 of the URL. The default TTL is 30 minutes (`cache_ttl_minutes = 30`). Requests retry transient network failures, HTTP 5xx, and HTTP 429 responses up to three times with short backoff. If a fresh entry expires and the network request fails, the last cached response is used as a stale offline fallback. `cache_ttl_minutes = 0` / `GPUPDATE_CACHE_TTL_SECS=0` forces network requests for every lookup while retaining stale fallback behavior. Deleting the cache directory is safe; `gpupdate doctor` shows its location and entry count.

Number of minutes -> seconds conversions use `saturating_mul(60)`. The cache stores vendor web/API responses only; driver installers and downloaded binaries are not stored in the cache.

### Interactive terminal UI

```powershell
gpupdate ui
# or
gpupdate tui
```

The UI requires an interactive terminal. It shows detected GPUs on the left and details, driver/package notes, last-install status, and an activity log on the right/bottom; the header shows the auto-refresh countdown.

| Key | Action |
| --- | --- |
| `↑`/`↓` or `j`/`k` | Select a GPU (within the active filter) |
| `Home`/`End` or `g`/`G` | Jump to first/last GPU |
| `/` | Start filtering GPUs by name or vendor (type to filter, `Enter` apply, `Esc` cancel editing) |
| `Esc` | Clear an active filter, cancel a download in progress, or quit when no filter is active |
| `r` | Refresh GPU and driver/package information |
| `x` | Cancel an in-progress download (also `Esc` while downloading) |
| `d` | Download the latest driver (Windows; on Linux shows a notice to use `i`) |
| `D` | Force re-download of the latest driver (Windows; on Linux shows a notice to use `i`) |
| `i` or `Enter` | Install the driver/package (with confirmation) |
| `o` | Open the release/package guide page in the browser (`xdg-open` on Linux) |
| `PgUp`/`PgDn` or `[`/`]` | Scroll release/package notes |
| `?` or `h` | Toggle help |
| `q` or `Ctrl+C` | Quit |

A confirmation dialog is shown before installing (`y`/`Enter` proceeds; `n`/`Esc` cancels). Downloads show a progress gauge with speed and can be cancelled, cleaning up their `.part` file; they obey the same free-space check as the CLI. On Windows the installer is signature-verified before launch with administrator permission. On Linux the TUI restores the terminal before running the package manager (which may prompt for credentials), waits for completion, and then re-enters the UI. Auto-refresh runs every `auto_refresh_minutes` (default 15) when idle and is paused during loading, downloads, confirmation dialogs, help, or filter editing.

## How it works

### Windows

1. Display adapters are queried with PowerShell `Get-CimInstance Win32_VideoController`.
2. Physical adapters are identified by PCI PNP device IDs (`VEN_`, `DEV_`, `SUBSYS_`); virtual adapters are filtered unless `--all` is used.
3. For NVIDIA GPUs, the device ID is mapped to NVIDIA's product family via `FeatureLookup`. The NVIDIA driver page catalog is parsed to resolve product series/product ids (`psid`, `pfid`) for the desktop/catalog lookup (64-bit Windows 10/11, `osID=57`), and `DriverManualLookup` returns the latest WHQL DCH driver, including download URL, size, release date, and release notes.
4. For AMD GPUs, the embedded product catalog on AMD's drivers page is parsed and matched against the adapter name (or the Ryzen CPU for integrated Radeon graphics). The product's Windows 11/10 download article supplies the installer URL, size, and date, and the linked release notes supply the Windows Driver Store version.
5. For Intel GPUs, the adapter name selects an Intel Download Center family page (Arc, Arc Pro, 6th–14th Gen processor graphics, or Core Ultra). The page supplies the driver version, release date, size, installer URL, and release notes.
6. Installed driver versions are normalized and compared numerically with the latest vendor versions.
7. The installer is streamed to disk with progress reporting, checked against available disk space, verified with Authenticode and publisher matching, optionally preceded by a System Restore point, then launched elevated with `Start-Process -Verb RunAs`.
8. Vendor metadata requests go through the TTL cache; self-updates verify the signed checksum file before replacing the executable.

### Linux

1. `/sys/bus/pci/devices/*` is scanned for display-class devices (`0x03xxxx`), reading vendor, device, subsystem IDs, driver, and uevent data. Results are sorted by PCI slot address.
2. `lspci -s <slot> -mm` supplies human-readable vendor/device names when `lspci` is installed; otherwise a vendor/device ID fallback is used.
3. Known virtual vendors (such as QEMU, Virtio, VMware, VirtualBox, Hyper-V, and Parallels) and virtual drivers/devices are marked non-physical and hidden unless `--all` is passed.
4. Installed NVIDIA driver versions are read from `/proc/driver/nvidia/version`, falling back to `/sys/module/nvidia/version` and `nvidia-smi`. The effective NVIDIA version for update comparisons and package-installed status combines the loaded driver version with the installed distribution package version when available. AMD and Intel installed versions come from the installed distribution graphics packages (Mesa/VA-API) via the package manager; they are never inferred from the kernel release.
5. `/etc/os-release` (with `/etc/arch-release` and `/etc/debian_version` fallbacks) determines whether the system is Arch, Debian/Ubuntu, Fedora/RHEL, openSUSE/SLES, or unsupported.
6. The package manager's candidate version is queried (`pacman -Si`, `apt-cache policy`/`apt-cache show`, `dnf info --available`, or `zypper info`) using the selected NVIDIA module flavour and the distribution's package stack.
7. The effective installed version and candidate version are normalized and compared; the distribution repository is the source of truth for available updates.
8. `gpupdate install` runs the corresponding non-interactive package command with privilege elevation as needed and records the result in history.

## Troubleshooting

- **"No supported GPU found"**: automatic updates are available for NVIDIA, AMD, and Intel adapters. Run `gpupdate gpus --all` to see all adapters, including virtual ones.
- **"Could not match ... to ... driver catalog"**: the vendor may have changed its download page or the GPU may be very new. Check `gpupdate check --json` for the error message and update the tool.
- **UAC prompt is declined or fails**: installation is cancelled and an error is printed. Run `gpupdate install` from an elevated terminal if needed.
- **Installer signature is not valid / unexpected publisher**: `gpupdate` refuses to launch the installer unless the Authenticode status is `Valid` and the signer matches the vendor. Re-download from the vendor; only pass `--skip-verify` if you trust the file through another channel.
- **System Restore point could not be created**: enable System Protection for the system drive and ensure you can approve the UAC prompt. `gpupdate` continues with the install after warning; use `--restore-point` only when you want the checkpoint attempt.
- **Not enough free disk space**: free space on the volume containing the download directory or choose another directory with `--output` / `download_dir`. `gpupdate` requires the advertised installer size plus a 256 MB margin.
- **Downloaded installer already exists**: pass `--force` to `download`/`install` or press `D` in the TUI to download it again.
- **Self-update fails with missing/invalid signature**: releases must publish both `SHA256SUMS.txt` and `SHA256SUMS.txt.sig`, and the signing secret must match the public key compiled into `gpupdate`. Startup failures are non-fatal warnings; explicit `gpupdate self-update` fails. Set `GPUPDATE_SIGNING_KEY` in GitHub Actions before releasing.
- **Desktop notifications are not available**: on Linux install `libnotify` (`notify-send`); on Windows ensure PowerShell toast support is available. `gpupdate check --notify` is always safe; `--quiet` suppresses the warning.
- **Scheduled check does not run**: on Windows inspect `gpupdate schedule status` and Task Scheduler; on Linux ensure a systemd user session is active (`systemctl --user status gpupdate-check.timer`). Re-run `gpupdate schedule install` after moving the executable.
- **Configuration errors**: `gpupdate doctor` shows the config path and parse error. Fix `config.toml` or re-create a template with `gpupdate config --init --force`.
- **Stale vendor data**: reduce `cache_ttl_minutes` or set it to `0`, or delete the cache directory shown by `gpupdate doctor`.
- **TUI cannot start**: `gpupdate ui` needs stdout and stdin to be a terminal. Use `gpupdate check` in scripts or non-interactive environments.
- **Linux distro not supported for install**: automatic package installation supports Arch, Debian/Ubuntu, Fedora/RHEL, and openSUSE/SLES families. Other distributions still support `gpus` and `check` reporting; install GPU drivers using the vendor or distribution guide.
- **Linux apt has no candidate**: enable the `non-free`/`non-free-firmware` (Debian) or `restricted`/multiverse (Ubuntu) repositories as appropriate, then run `sudo apt-get update` and retry.
- **Linux dnf/zypper cannot find NVIDIA packages**: enable RPM Fusion (Fedora/RHEL) or the openSUSE NVIDIA repository (openSUSE/SLES), refresh metadata (`sudo dnf makecache` or `sudo zypper refresh`), and retry. `gpupdate doctor` shows whether `dnf`/`zypper`/`rpm` are detected.
- **Linux pacman package database is stale**: run `sudo pacman -Syu` to refresh mirrors and package databases, then retry `gpupdate check`.
- **NVIDIA open module unavailable**: set `nvidia_module = "proprietary"` or pass `--nvidia-proprietary`; `auto` preserves an installed driver flavour and only prefers open modules on supported GPUs when the package set provides them.
- **No physical GPUs in WSL or a VM**: virtual adapters are hidden by default. Use `gpupdate gpus --all` to see them; driver installation inside a VM or WSL is managed by the host.
- **Linux install permission error**: run as root or install `sudo`/`doas`; `gpupdate install --dry-run` shows the exact package manager commands without running them.
- **ARM64 binary**: download the matching `gpupdate-linux-aarch64` or `gpupdate-windows-aarch64.exe` asset; self-update selects the correct asset automatically.

## License

`gpupdate` is released under the [MIT License](LICENSE).
