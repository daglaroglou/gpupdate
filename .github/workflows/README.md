# Workflows and automation

This directory contains the GitHub Actions workflows, the Dependabot
configuration, and the release signing helper for `gpupdate`. The goal is fast
feedback on every pull request, reproducible Linux/Windows and x86_64/aarch64
release builds, signed self-updates, and low-maintenance dependency updates.

## Files at a glance

| File | Type | Triggers | Purpose |
| --- | --- | --- | --- |
| [`../dependabot.yml`](../dependabot.yml) | Dependabot config | Weekly schedule (Mondays, UTC) | Keeps Cargo dependencies and GitHub Actions up to date |
| [`../scripts/sign_checksums.py`](../scripts/sign_checksums.py) | Python helper | Called by `release.yml` | Signs `SHA256SUMS.txt` with the Ed25519 release key (`SHA256SUMS.txt.sig`) |
| [`ci.yml`](ci.yml) | GitHub Actions workflow | Push to `main`, PRs targeting `main`, weekly schedule, manual dispatch | Formatting, linting, tests, docs, coverage, and four-target build artifacts |
| [`dependabot-automerge.yml`](dependabot-automerge.yml) | GitHub Actions workflow | Dependabot PRs targeting `main` | Enables squash auto-merge for minor and patch Dependabot updates; major updates stay manual |
| [`release.yml`](release.yml) | GitHub Actions workflow | Tags matching `v*.*.*`, manual dispatch | Tests, builds, signs checksums, and publishes raw binaries for all four targets in a GitHub Release |

## CI workflow (`ci.yml`)

### Triggers

- **Push to `main`** - validates every merged change and refreshes build artifacts.
- **Pull requests to `main`** - validates proposed changes before merge.
- **Weekly schedule** - runs Mondays at `05:23 UTC` to catch toolchain, dependency, and external service drift.
- **Manual dispatch** - can be started from the Actions tab at any time.

Pull request runs are cancelled when new commits are pushed to the same PR, while push runs on `main` are allowed to finish. The workflow only has `contents: read` permission and requires no repository secrets.

### Jobs

| Job | Runner | What it verifies |
| --- | --- | --- |
| `format` | `ubuntu-latest` | `cargo fmt --all -- --check` |
| `clippy` | `ubuntu-latest`, `windows-latest` | `cargo clippy --locked --all-targets --all-features -- -D warnings` |
| `test` | `ubuntu-latest`, `windows-latest`, `ubuntu-24.04-arm`, `windows-11-arm` | `cargo test --locked --all-targets --all-features` on stable Rust, plus MSRV `1.88.0` on Linux and Windows x64 |
| `docs` | `ubuntu-latest` | `cargo doc --locked --no-deps --all-features` with `RUSTDOCFLAGS="-D warnings"` |
| `coverage` | `ubuntu-latest` | Runs the test suite under `cargo-llvm-cov` and uploads `lcov.info` as the `coverage-lcov` artifact |
| `build` | `ubuntu-latest`, `ubuntu-24.04-arm`, `windows-latest`, `windows-11-arm` | `cargo build --locked --release --all-features --target ...`, then packages and uploads platform artifacts for x86_64 and aarch64 |

The test and build matrices are fail-fast disabled, so a failure on one platform does not hide results from the others. Clippy runs on both Linux and Windows because the project has platform-specific GPU detection, installation, and package-manager paths that a single platform would not lint.

ARM64 jobs use GitHub's native ARM64 runners (`ubuntu-24.04-arm` and
`windows-11-arm`) rather than cross-compiling. The TLS dependency stack pulls in
platform C code, so native runners avoid maintaining external cross toolchains.

### CI artifacts

Artifacts are retained for 14 days:

| Artifact | Contents |
| --- | --- |
| `gpupdate-windows-x86_64` | `gpupdate-windows-x86_64.zip` (contains `gpupdate.exe`) and `SHA256SUMS-windows-x86_64.txt` |
| `gpupdate-windows-aarch64` | `gpupdate-windows-aarch64.zip` (contains `gpupdate.exe`) and `SHA256SUMS-windows-aarch64.txt` |
| `gpupdate-linux-x86_64` | `gpupdate-linux-x86_64.tar.gz` (contains `gpupdate`) and `SHA256SUMS-linux-x86_64.txt` |
| `gpupdate-linux-aarch64` | `gpupdate-linux-aarch64.tar.gz` (contains `gpupdate`) and `SHA256SUMS-linux-aarch64.txt` |
| `coverage-lcov` | `lcov.info` from `cargo-llvm-cov` |

Download them from the **Summary** or **Artifacts** area of a workflow run. CI
artifacts are archives for convenience; GitHub Release assets are the raw
executables described below.

### Permissions and security

- Workflow-level permissions are restricted to `contents: read`.
- All GitHub Actions are referenced by version tags and updated by Dependabot.
- No third-party tokens are required.
- Commands use `--locked` so CI and release builds use the committed `Cargo.lock`.
- MSRV is pinned to `1.88.0`, matching `rust-version` in `Cargo.toml`.

## Release workflow (`release.yml`)

### Triggers

- **Version tags** matching `v*.*.*` (for example `v0.3.2`, `v0.4.0-beta.1`).
- **Manual dispatch** with a tag input, available from the Actions tab.

The workflow has `contents: write` permission so the publish job can create the
GitHub Release, and reads one repository secret, **`GPUPDATE_SIGNING_KEY`**, to
sign the checksum file. It uses the automatically provided `GITHUB_TOKEN` for
the release itself.

### Required repository secret

Configure **Settings -> Secrets and variables -> Actions -> New repository
secret**:

- **Name:** `GPUPDATE_SIGNING_KEY`
- **Value:** base64-encoded 32-byte Ed25519 private seed (no whitespace or
  surrounding quotes).

The seed must correspond to the public key embedded in
`src/self_update.rs` (`RELEASE_PUBLIC_KEY_BASE64`). The signing script also
checks this pairing against `EXPECTED_PUBLIC_KEY_BASE64` and fails the release if
the secret is missing, malformed, or does not match the embedded public key, so
an unsigned or unverifiable release cannot be published accidentally.

The current development keypair was generated for this change:

- Public key (embedded in `src/self_update.rs`):
  `d7cKK/VNAIydB7Szmj4VyHO5B/KfeOjZdG1Z2QezJUU=`
- Private seed: stored outside the repository in the maintainer's temporary
  key file; **never commit it**. Install it as the `GPUPDATE_SIGNING_KEY` secret
  or replace it with a key you control.

To rotate or replace the keypair, generate a new Ed25519 keypair with PyNaCl:

```python
import base64
from nacl.signing import SigningKey

key = SigningKey.generate()
print("public:", base64.b64encode(bytes(key.verify_key)).decode())
print("secret:", base64.b64encode(bytes(key)).decode())
```

Then:

1. Update `RELEASE_PUBLIC_KEY_BASE64` in `src/self_update.rs`.
2. Update `EXPECTED_PUBLIC_KEY_BASE64` in `.github/scripts/sign_checksums.py`.
3. Set the new seed as `GPUPDATE_SIGNING_KEY`.
4. Commit and ship a release built from the updated source. Previously
   released binaries only trust the public key they were built with.

### Jobs

1. **`build`** - a matrix over four native targets:

   | Runner | Rust target | Release asset |
   | --- | --- | --- |
   | `ubuntu-latest` | `x86_64-unknown-linux-gnu` | `gpupdate-linux-x86_64` |
   | `ubuntu-24.04-arm` | `aarch64-unknown-linux-gnu` | `gpupdate-linux-aarch64` |
   | `windows-latest` | `x86_64-pc-windows-msvc` | `gpupdate-windows-x86_64.exe` |
   | `windows-11-arm` | `aarch64-pc-windows-msvc` | `gpupdate-windows-aarch64.exe` |

   Each matrix job installs stable Rust with the target, caches Cargo
   artifacts, runs the test suite with `--locked`, builds the optimized binary
   for the target, and uploads the raw executable into `dist/`:

   - Linux: `gpupdate-linux-x86_64` / `gpupdate-linux-aarch64` (stripped when `strip` is available).
   - Windows: `gpupdate-windows-x86_64.exe` / `gpupdate-windows-aarch64.exe`.

2. **`publish`** - downloads all four executable artifacts, generates
   `SHA256SUMS.txt` for the four released binaries, installs PyNaCl, and runs
   the signing helper:

   ```bash
   python3 .github/scripts/sign_checksums.py \
     --checksum-file dist/SHA256SUMS.txt \
     --signature-file dist/SHA256SUMS.txt.sig
   ```

   The helper signs the exact bytes of `SHA256SUMS.txt` with Ed25519 and writes
   the base64-encoded 64-byte signature to `SHA256SUMS.txt.sig`. It then resolves
   the tag and creates or updates a GitHub Release using
   `softprops/action-gh-release`.

   Release assets are:

   - `gpupdate-linux-x86_64`
   - `gpupdate-linux-aarch64`
   - `gpupdate-windows-x86_64.exe`
   - `gpupdate-windows-aarch64.exe`
   - `SHA256SUMS.txt`
   - `SHA256SUMS.txt.sig`

   No archives or README files are attached to the release. Release notes are
   generated automatically from commits and merged pull requests. Tags
   containing a hyphen (for example `v0.4.0-beta.1`) are published as
   prereleases.

### Self-update signature format

`gpupdate` expects:

- `SHA256SUMS.txt`: standard `sha256sum` output, one `<hex digest>  <asset name>`
  line per released binary.
- `SHA256SUMS.txt.sig`: base64 text of the 64-byte Ed25519 signature over the
  exact bytes of `SHA256SUMS.txt` (a trailing newline in the `.sig` text is
  ignored).

The embedded public key in the released binary verifies `SHA256SUMS.txt.sig`
first, then the updater looks up the matching asset line and verifies the
downloaded binary's SHA-256 digest before replacing the running executable.
Releases missing either checksum file are refused by `gpupdate self-update`.

### Publishing a release

```powershell
# 1. Update version in Cargo.toml, refresh Cargo.lock, update CHANGELOG.md,
#    and refresh packaging manifests if needed
cargo check --locked

# 2. Commit and push the changes
git add Cargo.toml Cargo.lock CHANGELOG.md
git commit -m "chore(release): v0.3.2"
git push origin main

# 3. Tag and push the release tag
git tag v0.3.2
git push origin v0.3.2
```

Alternatively, run the **Release** workflow manually from the GitHub Actions
tab and provide a tag such as `v0.3.2`. If the tag does not exist yet, the
release action creates it from the workflow ref. Make sure the
`GPUPDATE_SIGNING_KEY` secret is configured first; without it the publish job
fails before creating the release.

After the release finishes, verify the downloaded assets.

Linux:

```bash
chmod +x gpupdate-linux-x86_64
sha256sum -c SHA256SUMS.txt
```

Windows (PowerShell):

```powershell
Get-FileHash .\gpupdate-windows-x86_64.exe -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```

Compare the digest and `SHA256SUMS.txt` line, and note that `gpupdate
self-update` performs the same checksum verification plus Ed25519 signature
verification automatically. To verify the signature manually with Python and
PyNaCl:

```bash
python3 -m pip install pynacl==1.6.2
python3 - <<'PY'
import base64, pathlib
from nacl.signing import VerifyKey

key = VerifyKey(base64.b64decode("d7cKK/VNAIydB7Szmj4VyHO5B/KfeOjZdG1Z2QezJUU="))
data = pathlib.Path("SHA256SUMS.txt").read_bytes()
sig = base64.b64decode(pathlib.Path("SHA256SUMS.txt.sig").read_text().strip())
key.verify(data, sig)
print("signature OK")
PY
```

### Release packaging manifests

The repository includes winget, Scoop, and AUR manifest templates under
`packaging/`. Their SHA-256 values are zero placeholders until a release is
published; after downloading the four release binaries, run
`python3 packaging/update_manifests.py --version <version> --assets-dir
./release-assets` to fill in the version, URLs, and hashes. See
[`packaging/README.md`](../../packaging/README.md) for validation and submission
steps. Publishing to those package repositories is an external maintainer step
and is not automated by this workflow.

## Dependabot (`../dependabot.yml`)

Dependabot monitors two ecosystems every Monday (UTC):

| Ecosystem | Directory | Schedule | Behavior |
| --- | --- | --- | --- |
| `cargo` | `/` | Mondays at `06:00 UTC` | Up to 10 open PRs; minor and patch updates grouped into `rust-minor-patch`; major updates opened individually; commit prefix `deps` (dev dependencies `deps-dev`) |
| `github-actions` | `/` | Mondays at `06:30 UTC` | Up to 5 open PRs; minor and patch Action updates grouped into `github-actions`; major updates opened individually; commit prefix `ci` |

Pull requests are labeled with `dependencies` plus the relevant ecosystem label (`rust` or `github-actions`). Dependabot PRs automatically run the full CI workflow. Patch and minor updates are auto-merged once required checks pass (see below). Major Cargo updates should be reviewed carefully, especially for `reqwest`, `ratatui`, `clap`, and `toml`, and may require updating `rust-version` and the MSRV test matrix in `ci.yml`.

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

1. **Allow auto-merge** - Settings -> General -> Pull requests -> check **Allow auto-merge**.
2. **Branch protection on `main`** - require status checks for the CI jobs in `ci.yml` before merging. Without required checks, GitHub has nothing to wait for and auto-merge can merge the PR immediately.
3. Optional but recommended: enable **Automatically delete head branches** so merged Dependabot branches are removed.

If **Allow auto-merge** is disabled, the `gh pr merge --auto` step fails with an actionable error annotation instead of silently skipping the update.

### Permissions and security

- `contents: write` and `pull-requests: write` are declared only in this workflow; CI and release permissions are unchanged.
- No custom secrets, PATs, or GitHub App tokens are required - the built-in `GITHUB_TOKEN` is sufficient.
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

To test the checksum signing helper locally without creating a release:

```bash
export GPUPDATE_SIGNING_KEY="<base64 private seed>"
python3 -m pip install pynacl==1.6.2
python3 .github/scripts/sign_checksums.py \
  --checksum-file path/to/SHA256SUMS.txt \
  --signature-file path/to/SHA256SUMS.txt.sig
```

## Notes and troubleshooting

- **MSRV failures** - the minimum supported Rust version is defined by `rust-version` in `Cargo.toml` and tested with `1.88.0` in CI. If a dependency update raises its MSRV, update `Cargo.toml`, the test matrix in `ci.yml`, and the requirement listed in the top-level `README.md`.
- **ARM64 runner failures** - ARM64 jobs use `ubuntu-24.04-arm` and `windows-11-arm`. If a repository plan cannot use these runners, replace those matrix entries with cross-compilation or a self-hosted ARM64 runner; do not silently drop the aarch64 release assets because the self-updater expects all four target names.
- **Release signing fails** - check that `GPUPDATE_SIGNING_KEY` is configured on the repository (not only an environment), is the base64 of the 32-byte seed, and matches `RELEASE_PUBLIC_KEY_BASE64` in `src/self_update.rs` and `EXPECTED_PUBLIC_KEY_BASE64` in `.github/scripts/sign_checksums.py`. The publish job installs `pynacl==1.6.2`; if that step fails, check the runner's Python/pip setup.
- **Self-update rejects a release** - confirm the release includes both `SHA256SUMS.txt` and `SHA256SUMS.txt.sig`, the `.sig` file is base64 text (not raw bytes), and the checksums cover the exact asset filename for the current platform and architecture.
- **Linux build failures** - the Linux target builds with `rustls` and `aws-lc-rs`; GitHub's `ubuntu-latest` and `ubuntu-24.04-arm` images include the C compiler and CMake required by `aws-lc-sys`.
- **Windows path differences** - PowerShell packaging steps use Windows paths, and the CI packaging step uses `Compress-Archive`; do not switch those steps to `bash` on Windows runners.
- **Release tag permissions** - if a release fails with a permissions error, confirm the repository allows GitHub Actions to create releases and that the workflow still has `contents: write`.
- **Missing labels** - if custom labels such as `rust` or `github-actions` do not exist yet, create them in the repository's Issues settings or adjust `.github/dependabot.yml`.
- **Auto-merge did not merge a Dependabot PR** - confirm **Allow auto-merge** is enabled, branch protection on `main` requires the CI status checks, and the PR is a patch or minor update. Check the **Dependabot Auto-merge** workflow run log for the metadata output and API error. If a grouped PR contains a major update, it is intentionally left for manual review.
- **Auto-merge merged before CI finished** - branch protection has no required status checks. Add the CI jobs as required checks for `main` so auto-merge waits for them.
- **Artifacts missing** - upload steps use `if-no-files-found: error`, so a packaging failure fails the job instead of silently uploading nothing.
