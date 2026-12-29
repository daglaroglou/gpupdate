# Packaging manifests

This directory contains release packaging templates for package managers that
distribute the prebuilt `gpupdate` binaries from GitHub Releases:

- `winget/` - Windows Package Manager (`winget`) portable installer manifests
- `scoop/` - Scoop manifest (Windows x64 and arm64)
- `aur/PKGBUILD` - Arch User Repository `gpupdate-bin` package (x86_64 and aarch64)

The manifests are checked in with the version, download URLs, and SHA-256
hashes of the current published release. After publishing a new GitHub
Release, download its assets and refresh the manifests as described below
before updating a winget, Scoop, or AUR package.

## Refreshing manifests for a release

The helper script updates the version, download URLs, and SHA-256 hashes in
all three package definitions from a directory containing the release assets:

```bash
python3 packaging/update_manifests.py \
  --version 0.4.0 \
  --assets-dir ./release-assets
```

The directory must contain:

- `gpupdate-windows-x86_64.exe`
- `gpupdate-windows-aarch64.exe`
- `gpupdate-linux-x86_64`
- `gpupdate-linux-aarch64`

The script preserves the `$version` placeholders used by Scoop's
`autoupdate`. After running it, review the diff and run the validators below.

## winget

```powershell
winget validate --manifest packaging\winget
winget install --manifest packaging\winget
```

For upstream submission, copy the three manifest files into
`manifests/d/Daglaroglou/gpupdate/<version>/` in a fork of
`microsoft/winget-pkgs` and open a pull request. Update the `PackageVersion`,
URLs, hashes, and `ReleaseNotesUrl` for each release.

## Scoop

The manifest can be installed directly from a local path for testing:

```powershell
scoop install .\packaging\scoop\gpupdate.json
```

The project bucket is published at
`https://github.com/daglaroglou/scoop-bucket`. Users install with:

```powershell
scoop bucket add gpupdate https://github.com/daglaroglou/scoop-bucket
scoop install gpupdate
```

On Windows, the built-in Group Policy `gpupdate` command shadows the package on
`PATH`, so the manifest exposes a `gpupdate-driver` alias (the winget manifest
does the same).

The bucket contains `bucket/gpupdate.json` (a copy of
`packaging/scoop/gpupdate.json`). After refreshing the manifest for a new
release, copy it into the bucket repository. The manifest also provides
`checkver`/`autoupdate` metadata for automated updates. The upstream
`ScoopInstaller/Extras` bucket requires 100+ stars or 50+ forks, so it is not
an option for this repository yet.

## AUR

`packaging/aur/PKGBUILD` builds `gpupdate-bin`, which installs the prebuilt
Linux binary for x86_64 or aarch64. Before pushing to the AUR:

1. Refresh the version and SHA-256 values in both `PKGBUILD` and `.SRCINFO`
   (the update script updates both files).
2. If you change other `PKGBUILD` metadata, regenerate `.SRCINFO`:

   ```bash
   cd packaging/aur
   makepkg --printsrcinfo > .SRCINFO
   ```

3. Test the build with `makepkg -f` on each architecture, then commit both
   `PKGBUILD` and `.SRCINFO` to the AUR git repository.

The project is released under the MIT License, so the package manifests use
`MIT`. Update the `license` fields if the license changes.
