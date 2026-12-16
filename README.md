# gpupdate

[![CI](https://github.com/daglaroglou/gpupdate/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/daglaroglou/gpupdate/actions/workflows/ci.yml)
[![Release](https://github.com/daglaroglou/gpupdate/actions/workflows/release.yml/badge.svg)](https://github.com/daglaroglou/gpupdate/actions/workflows/release.yml)
[![Rust 1.88+](https://img.shields.io/badge/rust-1.88%2B-orange?logo=rust)](https://www.rust-lang.org/)
[![Dependabot](https://img.shields.io/badge/dependabot-enabled-025E8C?logo=dependabot&logoColor=white)](https://github.com/daglaroglou/gpupdate/blob/main/.github/dependabot.yml)

A Windows GPU driver updater written in Rust with a clean command-line interface and an interactive terminal UI.

`gpupdate` detects your display adapters, looks up the latest NVIDIA driver for each supported GPU, compares it with the installed driver version, downloads the installer, and can launch it with administrator rights.

## Features

- **GPU detection** via WMI/CIM (`Win32_VideoController`), including vendor and PCI device IDs.
- **NVIDIA driver lookup** using NVIDIA's official Feature Lookup, product catalog, and manual driver lookup services.
- **Version comparison** that normalises Windows driver versions such as `32.0.16.2147` to the NVIDIA marketing version `621.47`.
- **Installer download** to `%USERPROFILE%\Downloads` (or a custom folder) with a progress bar, `.part` safety, and resume-free re-use of existing files unless `--force` is given.
- **Elevated installation** through the Windows UAC prompt. Supports interactive and silent (`-s [-clean] -noreboot`) modes.
- **Interactive TUI** (`gpupdate ui`) with GPU list, driver details, scrollable release notes, download progress, and install confirmation.
- **Machine-readable output** via `--json` for `check` and `gpus`.
- **Other vendors**: AMD and Intel GPUs are detected and reported with their installed driver and a link to the vendor's driver page. Automatic lookup is NVIDIA-only. Virtual display adapters are hidden by default and can be shown with `--all`.

## Requirements

- Windows 10 or Windows 11 (64-bit)
- NVIDIA GPUs for automatic update checks (AMD/Intel are detected for manual updates)
- For building: Rust 1.88+ (edition 2024) with Cargo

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

The project compiles and runs its unit tests on Linux, and CI builds Linux artifacts alongside Windows artifacts. Runtime GPU detection, GPU driver lookup, and installer launching currently require Windows (`detect_gpus`, `launch_installer`, and `open_url` return a clear "Windows only" error on other platforms).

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
| **Release** | `.github/workflows/release.yml` | Tags matching `v*.*.*`, manual dispatch | Tests and builds both platforms, packages `gpupdate-linux-x86_64.tar.gz` and `gpupdate-windows-x86_64.zip`, generates `SHA256SUMS.txt`, and publishes a GitHub Release with generated notes |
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

The release workflow publishes the artifacts and checksums on the GitHub Releases page. Tags containing a hyphen (for example `v0.2.0-beta.1`) are marked as prereleases. Maintainers can also start the workflow manually with a tag name from the Actions tab.

### Build artifacts

Every CI run uploads:

- `gpupdate-windows-x86_64` — `gpupdate-windows-x86_64.zip` and `SHA256SUMS-windows.txt`
- `gpupdate-linux-x86_64` — `gpupdate-linux-x86_64.tar.gz` and `SHA256SUMS-linux.txt`
- `coverage-lcov` — `lcov.info` coverage report from Linux

Verify downloads with `Get-FileHash` on Windows or `sha256sum -c SHA256SUMS.txt` on Linux.

## Project layout

```text
src/
  main.rs      CLI entry point, commands, and terminal output
  tui.rs       Interactive terminal UI (ratatui)
  updater.rs   Check, download, install, and GPU selection logic
  nvidia.rs    NVIDIA catalog and driver lookup
  gpu.rs       Windows display adapter detection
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

Running `gpupdate` with no command performs a driver update check.

```text
gpupdate [OPTIONS] [COMMAND]

Commands:
  check     Check installed GPUs for driver updates (default)
  gpus      List detected display adapters
  download  Download the latest driver for a GPU
  install   Download (if needed) and launch the latest driver installer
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
- `--json` prints the full result list as JSON.
- `--all` includes virtual/software display adapters.

Exit status is non-zero if any GPU check ended in an error. Unsupported (non-NVIDIA) GPUs do not cause a failure.

### List GPUs

```powershell
gpupdate gpus
gpupdate gpus --all
gpupdate gpus --json
```

### Download a driver

```powershell
gpupdate download
gpupdate download --gpu 2
gpupdate download --gpu "GTX 1660" --output D:\Drivers
gpupdate download --force
gpupdate download --dry-run
```

Without `--gpu`, the first NVIDIA GPU with an update is selected (or the first NVIDIA GPU if none has an update). Existing installers in the download folder are re-used unless `--force` / `-f` is passed. `--dry-run` prints the URL and destination without downloading.

### Install a driver

```powershell
gpupdate install
gpupdate install --gpu 1
gpupdate install --yes
gpupdate install --silent --yes
gpupdate install --silent --clean --yes
gpupdate install --dry-run
```

The installer is downloaded first if it is not already present, then launched via Windows UAC elevation.

- Without `--yes` / `-y`, `gpupdate` asks for confirmation. If stdin is not an interactive terminal, it refuses to launch the installer.
- Default mode runs the normal NVIDIA installer UI.
- `--silent` runs the installer with `-s -noreboot` and waits for completion.
- `--clean` adds `-clean` (only has an effect in silent mode).
- `--dry-run` shows what would be downloaded and launched without doing it.

> **Note:** Installers are launched with `-noreboot`. Reboot Windows if the installer requests it. Driver files are downloaded from NVIDIA's official download servers.

### Interactive terminal UI

```powershell
gpupdate ui
# or
gpupdate tui
```

The UI requires an interactive terminal. It shows detected GPUs on the left and details plus release notes on the right.

| Key | Action |
| --- | --- |
| `↑`/`↓` or `j`/`k` | Select a GPU |
| `Home`/`End` or `g`/`G` | Jump to first/last GPU |
| `r` | Refresh GPU and driver information |
| `d` | Download the latest driver for the selected GPU |
| `D` | Force re-download of the latest driver |
| `i` or `Enter` | Download (if needed) and launch the installer (with confirmation) |
| `o` | Open release/download page in the browser |
| `PgUp`/`PgDn` or `[`/`]` | Scroll release notes |
| `?` or `h` | Toggle help |
| `q`, `Esc`, or `Ctrl+C` | Quit |

A confirmation dialog is shown before launching an installer. Sending `y` proceeds and requests administrator permission; `n` or `Esc` cancels.

## How it works

1. Display adapters are queried with PowerShell `Get-CimInstance Win32_VideoController`.
2. Physical adapters are identified by PCI PNP device IDs (`VEN_`, `DEV_`, `SUBSYS_`); virtual adapters are filtered unless `--all` is used.
3. For NVIDIA GPUs, the device ID is mapped to NVIDIA's product family via `FeatureLookup`.
4. The NVIDIA driver page catalog is parsed to resolve product series/product ids (`psid`, `pfid`) for the desktop/catalog lookup (64-bit Windows 10/11, `osID=57`).
5. `DriverManualLookup` returns the latest WHQL DCH driver, including download URL, size, release date, and release notes.
6. The installed Windows driver version is converted to the NVIDIA marketing version and compared numerically with the latest version.
7. The installer is streamed to disk with progress reporting, then launched elevated with `Start-Process -Verb RunAs`.

## Troubleshooting

- **"No NVIDIA GPU found"**: automatic updates are only available for NVIDIA adapters. Run `gpupdate gpus --all` to see all adapters, including virtual ones.
- **"Could not match ... to NVIDIA's driver lookup catalog"**: NVIDIA may have changed its lookup page or the GPU may be very new. Check `gpupdate check --json` for the error message and update the tool.
- **UAC prompt is declined or fails**: installation is cancelled and an error is printed. Run `gpupdate install` from an elevated terminal if needed.
- **Downloaded installer already exists**: pass `--force` to `download`/`install` or press `D` in the TUI to download it again.
- **TUI cannot start**: `gpupdate ui` needs stdout and stdin to be a terminal. Use `gpupdate check` in scripts or non-interactive environments.
