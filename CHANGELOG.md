# Changelog

All notable changes to `gpupdate` are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.4.0] - 2026-12-29

### Added

- **Linux driver support for Fedora/RHEL and openSUSE/SLES**: `dnf` (RPM Fusion)
  and `zypper` package workflows with vendor-specific NVIDIA, AMD, and Intel
  package selection, repository hints, and package-manager error messages.
- **NVIDIA open kernel module selection on Linux**: Turing (RTX 20 / GTX 16)
  and newer GPUs prefer open modules by default (`nvidia_module = "auto"`), with
  explicit `open` / `proprietary` choices via the TOML config, the new
  `--nvidia-open` / `--nvidia-proprietary` global flags, and `pacman`, `apt`,
  `dnf`, and `zypper` package stacks.
- **Windows installation safety checks**: downloaded installers are verified
  with Authenticode and must be signed by the expected vendor before launch
  (`--skip-verify` bypasses the check), free disk space is checked with a
  256 MB safety margin before downloading, and `install --restore-point` creates
  an elevated Windows System Restore point before running the installer.
- **Signed self-updates**: Ed25519 signatures for `SHA256SUMS.txt`
  (`SHA256SUMS.txt.sig`) are verified before applying updates; a new
  `gpupdate self-update` command supports `--check` (exit code 100 when an
  update is available). The automatic startup check is throttled to 24 hours
  and remains off for `--no-self-update`, `GPUPDATE_NO_SELF_UPDATE=1`, or
  `self_update = false`.
- **Linux and Windows ARM64 builds**: `gpupdate-linux-aarch64` and
  `gpupdate-windows-aarch64.exe` release assets, ARM64 CI and release builds,
  and platform-aware self-update asset selection for all four supported targets.
- **Automation-friendly checks and notifications**: `gpupdate check` gains
  `--exit-code` (exit 100 when updates are available), `--quiet`, and
  `--notify`. Desktop notifications use Windows toast notifications or
  `notify-send` on Linux.
- **Scheduled checks**: `gpupdate schedule install [--time HH:MM]`,
  `schedule status`, and `schedule remove` create and manage a daily
  `gpupdate check --quiet --notify` run with Windows Task Scheduler
  (`gpupdate-check`) or systemd user units (`gpupdate-check.service` and
  `gpupdate-check.timer`).
- **TOML configuration**: `gpupdate config` shows effective settings,
  `gpupdate config --path` prints the config path, and `gpupdate config --init`
  (optionally `--force`) writes a commented `config.toml` template supporting
  `download_dir`, `default_gpu`, `nvidia_module`, `self_update`,
  `cache_ttl_minutes`, and `auto_refresh_minutes`.
- **JSONL history**: check, download, install, and self-update events are
  appended to `history.jsonl` and can be inspected with `gpupdate history`
  (`--limit`, `--json`, `--clear`).
- **Vendor HTTP response cache**: vendor catalog and driver pages are cached on
  disk with a configurable TTL (default 30 minutes, `0` disables it), retried
  on transient failures, and served stale when the network is unavailable.
- **TUI improvements**: cancellable downloads (`x`/`Esc`) with `.part` cleanup,
  an activity log pane, `/` GPU filtering by name or vendor (`Esc` clears),
  configurable automatic refresh, and per-GPU last-install status in the detail
  pane. TUI downloads and installs now also enforce disk-space and installer
  verification checks and record history.
- **Packaging and diagnostics**: `gpupdate doctor` (text or `--json`) reports
  configuration, cache, history, GPU detection, and available tools; winget,
  Scoop, and AUR manifests plus `packaging/update_manifests.py` and packaging
  documentation are included for release publication.
- **Documentation and CI**: refreshed README, workflow reference, release
  signing helper, four-target CI/release matrices, and this changelog.

### Changed

- Linux AMD/Intel installed driver versions now come from the installed
  distribution packages (Mesa/graphics and VA-API stacks) instead of the kernel
  release, fixing false update results on Arch, Debian/Ubuntu, Fedora/RHEL, and
  openSUSE/SLES.
- Linux GPU checks now report distro package details and use the selected
  NVIDIA module flavour consistently in `check`, `install`, `download --dry-run`,
  the TUI, and JSON output.
- Environment overrides are available for configuration, cache, and history
  paths, cache TTL, TUI auto-refresh, and startup self-update interval:
  `GPUPDATE_CONFIG_DIR`, `GPUPDATE_CACHE_DIR`, `GPUPDATE_HISTORY_FILE`,
  `GPUPDATE_CACHE_TTL_SECS`, `GPUPDATE_AUTO_REFRESH_SECS`, and
  `GPUPDATE_SELF_UPDATE_INTERVAL_SECS`.
- CI and release workflows now build, test (where supported), and publish
  artifacts for Linux and Windows on x86_64 and aarch64. Release assets are the
  four raw executables plus `SHA256SUMS.txt` and `SHA256SUMS.txt.sig`.

### Fixed

- `check --quiet` suppresses normal output, while `--json`, `--exit-code`, and
  `--notify` can be combined for scripts and scheduled tasks.
- Installer downloads clean up incomplete `.part` files on failure or
  cancellation and are written to a `.part` file before replacing an existing
  installer.
- Configuration load errors are reported as warnings and fall back to defaults
  instead of aborting commands.
