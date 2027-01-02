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

"""Sign a programmatic media-rule catalog with its Ed25519 private key.

The input bytes are signed exactly as served. WDM looks for the raw 64-byte
signature beside the catalog URL as `<catalog path>.sig`.
"""

import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile

SPKI_ED25519_PREFIX = "302a300506032b6570032100"


def main():
    if len(sys.argv) != 2:
        raise SystemExit("usage: python packaging/sign_media_rules.py <catalog.json>")
    catalog = pathlib.Path(sys.argv[1])
    data = catalog.read_bytes()
    if not 0 < len(data) <= 256 * 1024:
        raise SystemExit("A media rule catalog must be 1..262144 bytes.")
    try:
        json.loads(data)
    except ValueError as error:
        raise SystemExit(f"The media rule catalog is not valid JSON: {error}") from error

    secret = os.environ.get("WDM_RULES_SIGNING_KEY") or os.environ.get("WDM_UPDATE_SIGNING_KEY")
    public = os.environ.get("WDM_RULES_PUBLIC_KEY") or os.environ.get("WDM_UPDATE_PUBLIC_KEY")
    if not secret:
        raise SystemExit("Set WDM_RULES_SIGNING_KEY (or WDM_UPDATE_SIGNING_KEY) to the PEM private key.")
    if public and not re.fullmatch(r"[0-9a-fA-F]{64}", public):
        raise SystemExit("The media rule public key must be 64 hexadecimal characters.")

    signature = catalog.with_name(catalog.name + ".sig")
    with tempfile.TemporaryDirectory() as path:
        key = pathlib.Path(path) / "ed25519.pem"
        key.write_text(secret, encoding="ascii")
        if public:
            der = subprocess.check_output(
                ["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"]
            )
            if der != bytes.fromhex(SPKI_ED25519_PREFIX + public):
                raise SystemExit("The media rule private key does not match its pinned public key.")
        subprocess.run(
            ["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", key,
             "-in", catalog, "-out", signature],
            check=True,
        )
    if signature.stat().st_size != 64:
        raise SystemExit("OpenSSL did not produce a raw Ed25519 signature.")
    print(signature)


if __name__ == "__main__":
    main()
