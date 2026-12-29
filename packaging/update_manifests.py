#!/usr/bin/env python3
"""Update winget, Scoop, and AUR package manifests for a gpupdate release.

Reads the four GitHub Release binaries from --assets-dir, computes their
SHA-256 digests, and rewrites the version and hash fields in the manifests
under packaging/.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
from pathlib import Path

ASSETS = {
    "windows_x64": "gpupdate-windows-x86_64.exe",
    "windows_arm64": "gpupdate-windows-aarch64.exe",
    "linux_x64": "gpupdate-linux-x86_64",
    "linux_arm64": "gpupdate-linux-aarch64",
}
HEX64 = re.compile(r"\b[0-9a-fA-F]{64}\b")


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def update_winget(root: Path, version: str, hashes: dict[str, str]) -> None:
    directory = root / "winget"
    version_file = directory / "Daglaroglou.gpupdate.yaml"
    text = version_file.read_text(encoding="utf-8")
    text = re.sub(r"(?m)^PackageVersion: .*$", f"PackageVersion: {version}", text)
    version_file.write_text(text, encoding="utf-8", newline="\n")

    installer_file = directory / "Daglaroglou.gpupdate.installer.yaml"
    text = installer_file.read_text(encoding="utf-8")
    text = re.sub(r"(?m)^PackageVersion: .*$", f"PackageVersion: {version}", text)
    text = re.sub(
        r"/releases/download/v[^/]+/",
        f"/releases/download/v{version}/",
        text,
    )
    hashes_iter = iter([hashes["windows_x64"], hashes["windows_arm64"]])
    text = re.sub(HEX64, lambda _: next(hashes_iter), text)
    installer_file.write_text(text, encoding="utf-8", newline="\n")

    locale_file = directory / "Daglaroglou.gpupdate.locale.en-US.yaml"
    text = locale_file.read_text(encoding="utf-8")
    text = re.sub(r"(?m)^PackageVersion: .*$", f"PackageVersion: {version}", text)
    text = re.sub(
        r"/releases/tag/v[^\s]+",
        f"/releases/tag/v{version}",
        text,
    )
    locale_file.write_text(text, encoding="utf-8", newline="\n")


def update_scoop(root: Path, version: str, hashes: dict[str, str]) -> None:
    path = root / "scoop" / "gpupdate.json"
    manifest = json.loads(path.read_text(encoding="utf-8"))
    manifest["version"] = version
    manifest["architecture"]["64bit"]["hash"] = hashes["windows_x64"]
    manifest["architecture"]["arm64"]["hash"] = hashes["windows_arm64"]
    for arch in ("64bit", "arm64"):
        manifest["architecture"][arch]["url"] = re.sub(
            r"/releases/download/v[^/]+/",
            f"/releases/download/v{version}/",
            manifest["architecture"][arch]["url"],
        )
        # Keep the `$version` placeholder so Scoop can autoupdate future releases.
        manifest["autoupdate"]["architecture"][arch]["url"] = re.sub(
            r"/releases/download/v[^/]+/",
            "/releases/download/v$version/",
            manifest["autoupdate"]["architecture"][arch]["url"],
        )
    path.write_text(
        json.dumps(manifest, indent=2) + "\n", encoding="utf-8", newline="\n"
    )


def update_aur(root: Path, version: str, hashes: dict[str, str]) -> None:
    path = root / "aur" / "PKGBUILD"
    text = path.read_text(encoding="utf-8")
    text = re.sub(r"(?m)^pkgver=.*$", f"pkgver={version}", text)
    text = re.sub(
        r"(?m)^sha256sums_x86_64=.*$",
        f"sha256sums_x86_64=('{hashes['linux_x64']}')",
        text,
    )
    text = re.sub(
        r"(?m)^sha256sums_aarch64=.*$",
        f"sha256sums_aarch64=('{hashes['linux_arm64']}')",
        text,
    )
    path.write_text(text, encoding="utf-8", newline="\n")

    # Keep in sync with metadata in PKGBUILD. Update this template when other
    # PKGBUILD fields change, or regenerate with `makepkg --printsrcinfo`.
    srcinfo = f"""pkgbase = gpupdate-bin
\tpkgdesc = Check for, download, and install GPU driver updates
\tpkgver = {version}
\tpkgrel = 1
\turl = https://github.com/daglaroglou/gpupdate
\tarch = x86_64
\tarch = aarch64
\tlicense = custom
\tdepends = glibc
\tdepends = gcc-libs
\tprovides = gpupdate
\tconflicts = gpupdate
\toptions = !strip
\tsource_x86_64 = gpupdate-linux-x86_64::https://github.com/daglaroglou/gpupdate/releases/download/v{version}/gpupdate-linux-x86_64
\tsha256sums_x86_64 = {hashes['linux_x64']}
\tsource_aarch64 = gpupdate-linux-aarch64::https://github.com/daglaroglou/gpupdate/releases/download/v{version}/gpupdate-linux-aarch64
\tsha256sums_aarch64 = {hashes['linux_arm64']}

pkgname = gpupdate-bin
"""
    path.with_name(".SRCINFO").write_text(srcinfo, encoding="utf-8", newline="\n")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--version",
        required=True,
        help="Release version without a leading v (for example 0.4.0)",
    )
    parser.add_argument(
        "--assets-dir",
        required=True,
        type=Path,
        help="Directory containing the four release binaries",
    )
    parser.add_argument(
        "--packaging-dir",
        type=Path,
        default=Path(__file__).resolve().parent,
        help="Packaging directory containing winget/, scoop/, and aur/ (default: script directory)",
    )
    args = parser.parse_args()

    version = args.version.lstrip("v")
    if not re.fullmatch(r"\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?", version):
        parser.error(f"invalid version: {args.version}")

    hashes: dict[str, str] = {}
    for key, filename in ASSETS.items():
        path = args.assets_dir / filename
        if not path.is_file():
            parser.error(f"missing release asset: {path}")
        hashes[key] = sha256_file(path)

    update_winget(args.packaging_dir, version, hashes)
    update_scoop(args.packaging_dir, version, hashes)
    update_aur(args.packaging_dir, version, hashes)
    print(f"Updated packaging manifests for gpupdate {version}:")
    for key, value in hashes.items():
        print(f"  {ASSETS[key]}: {value}")


if __name__ == "__main__":
    main()
