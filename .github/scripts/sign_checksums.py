#!/usr/bin/env python3
"""Sign gpupdate's SHA256SUMS.txt with the Ed25519 release key.

Reads the base64-encoded 32-byte Ed25519 private seed from the
GPUPDATE_SIGNING_KEY environment variable, signs the exact bytes of the
checksum file, and writes the base64-encoded signature to the output path.
The resulting file is published as SHA256SUMS.txt.sig and verified by
gpupdate's self-updater.
"""

from __future__ import annotations

import argparse
import base64
import binascii
import os
import sys
from pathlib import Path

# Must match RELEASE_PUBLIC_KEY_BASE64 in src/self_update.rs.
EXPECTED_PUBLIC_KEY_BASE64 = "d7cKK/VNAIydB7Szmj4VyHO5B/KfeOjZdG1Z2QezJUU="


def fail(message: str) -> None:
    print(f"error: {message}", file=sys.stderr)
    raise SystemExit(1)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--checksum-file",
        required=True,
        type=Path,
        help="Path to SHA256SUMS.txt",
    )
    parser.add_argument(
        "--signature-file",
        required=True,
        type=Path,
        help="Output path for the base64 Ed25519 signature (SHA256SUMS.txt.sig)",
    )
    args = parser.parse_args()

    key_text = os.environ.get("GPUPDATE_SIGNING_KEY", "").strip()
    if not key_text:
        fail(
            "GPUPDATE_SIGNING_KEY is not set. Configure the release signing "
            "secret in the repository settings."
        )
    try:
        seed = base64.b64decode(key_text, validate=True)
    except (binascii.Error, ValueError) as err:
        fail(f"GPUPDATE_SIGNING_KEY is not valid base64: {err}")
    if len(seed) != 32:
        fail(
            "GPUPDATE_SIGNING_KEY must decode to a 32-byte Ed25519 seed "
            f"(got {len(seed)} bytes)."
        )

    try:
        from nacl.exceptions import BadSignatureError
        from nacl.signing import SigningKey
    except ImportError:
        fail("PyNaCl is required: python3 -m pip install pynacl==1.6.2")

    signing_key = SigningKey(seed)
    public_key_base64 = base64.b64encode(bytes(signing_key.verify_key)).decode("ascii")
    if public_key_base64 != EXPECTED_PUBLIC_KEY_BASE64:
        fail(
            "GPUPDATE_SIGNING_KEY does not match the release public key embedded "
            f"in gpupdate (expected {EXPECTED_PUBLIC_KEY_BASE64}, got "
            f"{public_key_base64}). Update src/self_update.rs and "
            "EXPECTED_PUBLIC_KEY_BASE64 together when rotating the key."
        )

    if not args.checksum_file.is_file():
        fail(f"Checksum file not found: {args.checksum_file}")
    checksum_bytes = args.checksum_file.read_bytes()
    if not checksum_bytes.strip():
        fail(f"Checksum file is empty: {args.checksum_file}")

    signature = signing_key.sign(checksum_bytes).signature
    try:
        signing_key.verify_key.verify(checksum_bytes, signature)
    except BadSignatureError:
        fail("Internal error: generated signature did not verify.")

    if args.signature_file.parent != Path(""):
        args.signature_file.parent.mkdir(parents=True, exist_ok=True)
    args.signature_file.write_text(
        base64.b64encode(signature).decode("ascii") + "\n",
        encoding="ascii",
    )
    print(
        f"Signed {args.checksum_file} -> {args.signature_file} "
        f"(Ed25519 key {public_key_base64})"
    )


if __name__ == "__main__":
    main()
