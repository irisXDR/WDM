#!/usr/bin/env python3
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

"""Pack extension/ into a signed CRX3 (dist/wdm_ext.crx) so Chromium-based
browsers accept it as an external extension (stable Chrome/Edge/Brave
ignore unpacked registry installs).

Signing key: WDM_EXT_KEY names an RSA private-key PEM kept OUT of the
repository (a committed key lets anyone mint a "genuine" WDM extension
update; the public half pinned in manifest.json's "key" is the only
authenticity check Chrome applies). Generate one with:
    openssl genrsa -out ext_key.pem 2048
then update extension/manifest.json's "key" and the native host's EXT_ID.
"""
import argparse
import base64
from functools import partial
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import zipfile

ROOT = os.path.join(os.path.dirname(__file__), "..")
SRC = os.path.join(ROOT, "extension")
KEY = os.environ.get("WDM_EXT_KEY", "")
OUT = os.path.join(ROOT, "dist", "wdm_ext.crx")
CHROME_STORE_ID = "iebehahadffajpchhejjmpcbbolemjph"


def openssl() -> str:
    executable = shutil.which("openssl")
    if executable:
        return executable
    git = shutil.which("git")
    if os.name == "nt" and git:
        bundled = Path(git).resolve().parent.parent / "usr" / "bin" / "openssl.exe"
        if bundled.is_file():
            return str(bundled)
    raise SystemExit("OpenSSL is required to sign or verify the browser extension.")


def varint(n: int) -> bytes:
    out = bytearray()
    while n > 0x7F:
        out.append((n & 0x7F) | 0x80)
        n >>= 7
    out.append(n)
    return bytes(out)


def field(num: int, wire: int, payload: bytes) -> bytes:
    return varint((num << 3) | wire) + payload


def lenfield(num: int, data: bytes) -> bytes:
    return field(num, 2, varint(len(data)) + data)


def chrome_manifest(path: str) -> bytes:
    """The shared manifest minus Firefox-only parts: blocking webRequest
    (Chrome's MV3 refuses it) and the gecko settings."""
    with open(path, encoding="utf-8") as manifest:
        m = json.load(manifest)
    m["permissions"] = [p for p in m.get("permissions", []) if p != "webRequestBlocking"]
    m.pop("browser_specific_settings", None)
    m["background"].pop("scripts", None)
    return (json.dumps(m, indent=4, ensure_ascii=False) + "\n").encode("utf-8")


def chrome_store_manifest(path: str) -> bytes:
    """The Chrome Web Store upload: the CRX payload minus the pinned key,
    which the store rejects. It assigns its own extension ID at first
    upload; record it in the native-host allowed_origins lists next to the
    CRX identity (see CWS_SUBMISSION.md)."""
    m = json.loads(chrome_manifest(path))
    m.pop("key", None)
    return (json.dumps(m, indent=4, ensure_ascii=False) + "\n").encode("utf-8")


def chrome_store_unpacked_manifest(path: str, *, public_key: str) -> bytes:
    key = "".join(public_key.split())
    if not key:
        raise ValueError("Set WDM_CWS_PUBLIC_KEY to the Chrome Web Store item's public key (base64 body).")
    try:
        der = base64.b64decode(key, validate=True)
    except ValueError as exc:
        raise ValueError("WDM_CWS_PUBLIC_KEY must be the base64 body, without PEM delimiters.") from exc
    digest = hashlib.sha256(der).hexdigest()[:32]
    extension_id = digest.translate(str.maketrans("0123456789abcdef", "abcdefghijklmnop"))
    if extension_id != CHROME_STORE_ID:
        raise ValueError(f"WDM_CWS_PUBLIC_KEY is for {extension_id}, not {CHROME_STORE_ID}.")
    m = json.loads(chrome_manifest(path))
    m["key"] = key
    return (json.dumps(m, indent=4, ensure_ascii=False) + "\n").encode("utf-8")


def firefox_manifest(path: str, *, for_store: bool = False) -> bytes:
    with open(path, encoding="utf-8") as manifest:
        m = json.load(manifest)
    m.pop("key", None)
    m.pop("minimum_chrome_version", None)
    m["background"].pop("service_worker", None)
    if for_store:
        # Firefox desktop 140 introduced the built-in data consent prompt.
        m["browser_specific_settings"]["gecko"]["strict_min_version"] = "140.0"
    return (json.dumps(m, indent=4, ensure_ascii=False) + "\n").encode("utf-8")


def make_zip(manifest_for=chrome_manifest) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as z:
        z.write(os.path.join(ROOT, "LICENSE"), "LICENSE")
        for base, _dirs, files in os.walk(SRC):
            for f in sorted(files):
                p = os.path.join(base, f)
                rel = os.path.relpath(p, SRC).replace(os.sep, "/")
                if rel == "manifest.json":
                    z.writestr(rel, manifest_for(p))
                else:
                    z.write(p, rel)
    return buf.getvalue()


def public_der() -> bytes:
    # SubjectPublicKeyInfo DER: the bytes Chrome hashes for the ext ID.
    p = subprocess.run(
        [openssl(), "rsa", "-in", KEY, "-pubout", "-outform", "DER"],
        check=True, capture_output=True,
    )
    return p.stdout


def main() -> None:
    if not KEY or not os.path.isfile(KEY):
        sys.exit(
            "WDM_EXT_KEY is not set to a readable private-key PEM — "
            "the CRX signing key stays outside the repo on purpose."
        )
    pub = public_der()
    manifest = json.loads(chrome_manifest(os.path.join(SRC, "manifest.json")))
    if pub != base64.b64decode(manifest["key"], validate=True):
        sys.exit("Signing key does not match the extension manifest")
    crx_id = hashlib.sha256(pub).digest()[:16]
    zip_bytes = make_zip()

    signed_header = lenfield(1, crx_id)  # SignedData { crx_id }
    signed_data = b"CRX3 SignedData\x00" + len(signed_header).to_bytes(4, "little") + signed_header + zip_bytes
    sig = subprocess.run(
        [openssl(), "dgst", "-sha256", "-sign", KEY],
        input=signed_data, check=True, capture_output=True,
    ).stdout

    # CrxFileHeader { sha256_with_rsa {public_key, signature}, signed_header_data }
    proof = lenfield(1, pub) + lenfield(2, sig)
    header = lenfield(2, proof) + lenfield(10000, signed_header)

    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    with open(OUT, "wb") as f:
        f.write(b"Cr24")
        f.write((3).to_bytes(4, "little"))
        f.write(len(header).to_bytes(4, "little"))
        f.write(header)
        f.write(zip_bytes)
    print(f"{OUT} ({os.path.getsize(OUT)} bytes)")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    target = parser.add_mutually_exclusive_group()
    target.add_argument("--chrome-upload", type=Path, metavar="ZIP", help="build a Chrome Web Store upload archive")
    target.add_argument("--chromium-unpacked", type=Path, metavar="ZIP", help="build a Chromium Load unpacked archive with a stable ID")
    target.add_argument("--chrome-store-unpacked", type=Path, metavar="ZIP", help="build a Chromium Load unpacked archive matching the Chrome Web Store ID")
    target.add_argument("--firefox-upload", type=Path, metavar="ZIP", help="build a Firefox Add-ons upload archive")
    target.add_argument("--firefox-test", type=Path, metavar="ZIP", help="build an archive for temporary Firefox testing")
    args = parser.parse_args()
    output = args.chrome_upload or args.chromium_unpacked or args.chrome_store_unpacked or args.firefox_upload or args.firefox_test
    if output is None:
        main()
    else:
        manifest_for = chrome_store_manifest if args.chrome_upload else chrome_manifest
        if args.chrome_store_unpacked:
            manifest_for = partial(chrome_store_unpacked_manifest, public_key=os.environ.get("WDM_CWS_PUBLIC_KEY", ""))
        if args.firefox_upload or args.firefox_test:
            manifest_for = partial(firefox_manifest, for_store=args.firefox_upload is not None)
        try:
            archive = make_zip(manifest_for)
        except ValueError as exc:
            parser.error(str(exc))
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_bytes(archive)
        print(f"{output} ({output.stat().st_size} bytes)")
