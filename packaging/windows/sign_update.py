#  WDM - Web Download Manager, an open sourced
#  multi platform Download Manager written in RUST
#
#  Copyright (C) 2026-present irisXDR <https://github.com/irisXDR>
#
#  This file is part of WDM.
#
#  WDM is free software: you can redistribute it and/or modify
#  it under the terms of the GNU Affero General Public License v3.0 as published
#  by the Free Software Foundation, either version 3 of the License, or
#  (at your option) any later version.
#
#  WDM is distributed in the hope that it will be useful,
#  but WITHOUT ANY WARRANTY; without even the implied warranty of
#  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
#  GNU Affero General Public License v3.0 for more details.
#
#  WDM is inspired from IDM
#
#  You should have received a copy of the GNU Affero General Public License v3.0
#  along with WDM.  If not, see <http://www.gnu.org/licenses/>.

"""Publish an Ed25519-signed manifest for WDM's Windows installer."""

import hashlib
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile


def main():
    artifacts = pathlib.Path(sys.argv[1])
    version = sys.argv[2]
    public = os.environ.get("WDM_UPDATE_PUBLIC_KEY", "")
    secret = os.environ.get("WDM_UPDATE_SIGNING_KEY", "")
    if not public and not secret:
        return
    if not re.fullmatch(r"[0-9a-fA-F]{64}", public) or not secret:
        raise SystemExit("Configure both WDM update signing values in the release settings.")
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise SystemExit("An MSI update requires a stable numeric release version.")

    asset = artifacts / f"wdm-{version}-windows-x86_64.msi"
    size = asset.stat().st_size
    if not 0 < size <= 256 * 1024 * 1024:
        raise SystemExit("Invalid size for a WDM update installer.")
    with asset.open("rb") as file:
        checksum = hashlib.file_digest(file, "sha256").hexdigest()

    manifest = artifacts / "wdm-update-windows-x86_64.json"
    signature = manifest.with_suffix(".json.sig")
    with tempfile.TemporaryDirectory() as path:
        key = pathlib.Path(path) / "ed25519.pem"
        key.write_text(secret, encoding="ascii")
        der = subprocess.check_output(
            ["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"]
        )
        # The Ed25519 SubjectPublicKeyInfo header precedes the raw public key.
        if der != bytes.fromhex("302a300506032b6570032100" + public):
            raise SystemExit("The release key does not match the pinned Ed25519 public key.")
        manifest.write_text(
            json.dumps(
                {"version": version, "asset": asset.name, "size": size, "sha256": checksum}
            ),
            encoding="utf-8",
        )
        subprocess.run(
            ["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", key,
             "-in", manifest, "-out", signature],
            check=True,
        )


if __name__ == "__main__":
    main()
