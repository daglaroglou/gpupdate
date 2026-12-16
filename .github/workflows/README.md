# Workflows and automation

This directory contains the GitHub Actions workflows and the Dependabot configuration for `gpupdate`. The goal is fast feedback on every pull request, reproducible cross-platform release builds, and low-maintenance dependency updates.

## Files at a glance

| File | Type | Triggers | Purpose |
| --- | --- | --- | --- |
| [`../dependabot.yml`](../dependabot.yml) | Dependabot config | Weekly schedule (Mondays, UTC) | Keeps Cargo dependencies and GitHub Actions up to date |
| [`ci.yml`](ci.yml) | GitHub Actions workflow | Push to `main`, PRs targeting `main`, weekly schedule, manual dispatch | Formatting, linting, tests, docs, coverage, and cross-platform build artifacts |
| [`dependabot-automerge.yml`](dependabot-automerge.yml) | GitHub Actions workflow | Dependabot PRs targeting `main` | Enables squash auto-merge for minor and patch Dependabot updates; major updates stay manual |
| [`release.yml`](release.yml) | GitHub Actions workflow | Tags matching `v*.*.*`, manual dispatch | Tests, builds, packages, checksums, and publishes a GitHub Release |

## CI workflow (`ci.yml`)

### Triggers

- **Push to `main`** — validates every merged change and refreshes build artifacts.
- **Pull requests to `main`** — validates proposed changes before merge.
- **Weekly schedule** — runs Mondays at `05:23 UTC` to catch toolchain, dependency, and external service drift.
- **Manual dispatch** — can be started from the Actions tab at any time.

Pull request runs are cancelled when new commits are pushed to the same PR, while push runs on `main` are allowed to finish. The workflow only has `contents: read` permission and requires no repository secrets.

### Jobs

| Job | Runner | What it verifies |
| --- | --- | --- |
| `format` | `ubuntu-latest` | `cargo fmt --all -- --check` |
| `clippy` | `ubuntu-latest`, `windows-latest` | `cargo clippy --locked --all-targets --all-features -- -D warnings` |
| `test` | `ubuntu-latest`, `windows-latest` | `cargo test --locked --all-targets --all-features` on stable Rust and MSRV `1.88.0` |
| `docs` | `ubuntu-latest` | `cargo doc --locked --no-deps --all-features` with `RUSTDOCFLAGS="-D warnings"` |
| `coverage` | `ubuntu-latest` | Runs the test suite under `cargo-llvm-cov` and uploads `lcov.info` as the `coverage-lcov` artifact |
| `build` | `ubuntu-latest`, `windows-latest` | `cargo build --locked --release --all-features`, then packages and uploads platform artifacts |

The test matrix is fail-fast disabled, so a failure on one platform does not hide results from the other. Clippy also runs on both operating systems because the project has platform-specific GPU detection, installation, and package-manager paths that a single platform would not lint.

### CI artifacts

Artifacts are retained for 14 days:

| Artifact | Contents |
| --- | --- |
| `gpupdate-windows-x86_64` | `gpupdate-windows-x86_64.zip` (contains `gpupdate.exe`) and `SHA256SUMS-windows.txt` |
| `gpupdate-linux-x86_64` | `gpupdate-linux-x86_64.tar.gz` (contains `gpupdate`) and `SHA256SUMS-linux.txt` |
| `coverage-lcov` | `lcov.info` from `cargo-llvm-cov` |

Download them from the **Summary** or **Artifacts** area of a workflow run.

### Permissions and security

- Workflow-level permissions are restricted to `contents: read`.
- All GitHub Actions are referenced by version tags and updated by Dependabot.
- No third-party tokens are required.
- Commands use `--locked` so CI and release builds use the committed `Cargo.lock`.
- MSRV is pinned to `1.88.0`, matching `rust-version` in `Cargo.toml`.

## Release workflow (`release.yml`)

### Triggers

- **Version tags** matching `v*.*.*` (for example `v0.1.0`, `v0.2.0-beta.1`).
- **Manual dispatch** with a tag input, available from the Actions tab.

The workflow has `contents: write` permission so the publish job can create the GitHub Release. It uses the automatically provided `GITHUB_TOKEN` and no custom secrets.

### Jobs

1. **`build`** — a matrix over:
   - `ubuntu-latest` targeting `x86_64-unknown-linux-gnu`
   - `windows-latest` targeting `x86_64-pc-windows-msvc`

   Each matrix job installs stable Rust with the target, caches Cargo artifacts, runs the test suite with `--locked`, builds the optimized binary, and packages it with `README.md`:

   - Linux: `gpupdate-linux-x86_64.tar.gz` containing `gpupdate-linux-x86_64/gpupdate` and `gpupdate-linux-x86_64/README.md` (the binary is stripped when `strip` is available).
   - Windows: `gpupdate-windows-x86_64.zip` containing `gpupdate-windows-x86_64/gpupdate.exe` and `gpupdate-windows-x86_64/README.md`.

2. **`publish`** — downloads both packaged artifacts, generates `SHA256SUMS.txt` for every file in `dist/`, resolves the tag, and creates or updates a GitHub Release using `softprops/action-gh-release`.

   Release assets are:

   - `gpupdate-linux-x86_64.tar.gz`
   - `gpupdate-windows-x86_64.zip`
   - `SHA256SUMS.txt`

   Release notes are generated automatically from commits and merged pull requests. Tags containing a hyphen (for example `v0.2.0-beta.1`) are published as prereleases.

### Publishing a release

```powershell
# 1. Update version in Cargo.toml (and refresh Cargo.lock)
cargo check --locked

# 2. Commit and push the version bump
git add Cargo.toml Cargo.lock
git commit -m "chore(release): v0.1.0"
git push origin main

# 3. Tag and push the release tag
git tag v0.1.0
git push origin v0.1.0
```

Alternatively, run the **Release** workflow manually from the GitHub Actions tab and provide a tag such as `v0.1.0`. If the tag does not exist yet, the release action creates it from the workflow ref.

After the release finishes, verify the downloaded assets:

```powershell
# Windows
Get-FileHash .\gpupdate-windows-x86_64.zip -Algorithm SHA256
```

```bash
# Linux
sha256sum -c SHA256SUMS.txt
```

## Dependabot (`../dependabot.yml`)

Dependabot monitors two ecosystems every Monday (UTC):

| Ecosystem | Directory | Schedule | Behavior |
| --- | --- | --- | --- |
| `cargo` | `/` | Mondays at `06:00 UTC` | Up to 10 open PRs; minor and patch updates grouped into `rust-minor-patch`; major updates opened individually; commit prefix `deps` (dev dependencies `deps-dev`) |
| `github-actions` | `/` | Mondays at `06:30 UTC` | Up to 5 open PRs; minor and patch Action updates grouped into `github-actions`; major updates opened individually; commit prefix `ci` |

Pull requests are labeled with `dependencies` plus the relevant ecosystem label (`rust` or `github-actions`). Dependabot PRs automatically run the full CI workflow. Patch and minor updates are auto-merged once required checks pass (see below). Major Cargo updates should be reviewed carefully, especially for `reqwest`, `ratatui`, and `clap`, and may require updating `rust-version` and the MSRV test matrix in `ci.yml`.

To change the schedule, grouping, or limits, edit `.github/dependabot.yml`; Dependabot picks up the new configuration on the next run (or immediately from the repository's Dependabot settings page).

## Dependabot auto-merge (`dependabot-automerge.yml`)

### Triggers and behavior

The workflow runs on `pull_request_target` for pull requests targeting `main` that are opened, reopened, synchronized, or marked ready for review. A job-level condition limits it to PRs authored by `dependabot[bot]` in `daglaroglou/gpupdate`.

1. [`dependabot/fetch-metadata@v3`](https://github.com/dependabot/fetch-metadata) reads the Dependabot metadata.
2. For `version-update:semver-patch` and `version-update:semver-minor` PRs, `gh pr merge --auto --squash` enables GitHub's native auto-merge. The PR merges only after every requirement in the target branch's branch protection rule is satisfied.
3. For `version-update:semver-major` PRs, the workflow writes a notice and leaves the PR for manual review.
4. Concurrency is grouped per PR so a new push cancels a superseded run.

For grouped updates, `fetch-metadata` reports the highest semver change in the PR. Minor and patch groups are auto-merged; any group or single-dependency PR containing a major update is not.

### Required repository settings

Configure these before relying on auto-merge:

1. **Allow auto-merge** — Settings → General → Pull requests → check **Allow auto-merge**.
2. **Branch protection on `main`** — require status checks for the CI jobs in `ci.yml` before merging. Without required checks, GitHub has nothing to wait for and auto-merge can merge the PR immediately.
3. Optional but recommended: enable **Automatically delete head branches** so merged Dependabot branches are removed.

If **Allow auto-merge** is disabled, the `gh pr merge --auto` step fails with an actionable error annotation instead of silently skipping the update.

### Permissions and security

- `contents: write` and `pull-requests: write` are declared only in this workflow; CI and release permissions are unchanged.
- No custom secrets, PATs, or GitHub App tokens are required — the built-in `GITHUB_TOKEN` is sufficient.
- `pull_request_target` is used because workflows triggered by Dependabot on `pull_request` receive a read-only `GITHUB_TOKEN`. The workflow never checks out or executes pull request code; it only reads Dependabot metadata and calls GitHub APIs.
- The job condition checks both the PR author and repository name to prevent forks or non-Dependabot PRs from reaching the write steps.

### Opting out for an individual PR

Disable auto-merge on the pull request, convert it to a draft, or close it. The workflow only re-enables auto-merge when a new `opened`, `reopened`, `synchronize`, or `ready_for_review` event runs.

## Reproducing CI locally

### Windows (PowerShell)

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets --all-features
$env:RUSTDOCFLAGS = "-D warnings"; cargo doc --locked --no-deps --all-features
cargo build --locked --release --all-features
```

### Linux / macOS (bash)

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --all-features
cargo build --locked --release --all-features
```

To reproduce the Linux coverage job:

```bash
cargo install cargo-llvm-cov --locked
cargo llvm-cov --locked --all-targets --all-features --lcov --output-path lcov.info
```

## Notes and troubleshooting

- **MSRV failures** — the minimum supported Rust version is defined by `rust-version` in `Cargo.toml` and tested with `1.88.0` in CI. If a dependency update raises its MSRV, update `Cargo.toml`, the test matrix in `ci.yml`, and the requirement listed in the top-level `README.md`.
- **Linux build failures** — the Linux target builds with `rustls` and `aws-lc-rs`; GitHub's `ubuntu-latest` image already includes the C compiler and CMake required by `aws-lc-sys`.
- **Windows path differences** — PowerShell packaging steps use Windows paths and `Compress-Archive`; do not switch those steps to `bash` on Windows runners.
- **Release tag permissions** — if a release fails with a permissions error, confirm the repository allows GitHub Actions to create releases and that the workflow still has `contents: write`.
- **Missing labels** — if custom labels such as `rust` or `github-actions` do not exist yet, create them in the repository's Issues settings or adjust `.github/dependabot.yml`.
- **Auto-merge did not merge a Dependabot PR** — confirm **Allow auto-merge** is enabled, branch protection on `main` requires the CI status checks, and the PR is a patch or minor update. Check the **Dependabot Auto-merge** workflow run log for the metadata output and API error. If a grouped PR contains a major update, it is intentionally left for manual review.
- **Auto-merge merged before CI finished** — branch protection has no required status checks. Add the CI jobs as required checks for `main` so auto-merge waits for them.
- **Artifacts missing** — upload steps use `if-no-files-found: error`, so a packaging failure fails the job instead of silently uploading nothing.
