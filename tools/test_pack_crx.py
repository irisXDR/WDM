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

"""Verify a complete CRX3 with a disposable key and Chromium's signing context."""
import base64
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import pack_crx


def fields(message):
    stream = io.BytesIO(message)

    def varint():
        value = 0
        for shift in range(0, 64, 7):
            byte = stream.read(1)[0]
            value |= (byte & 127) << shift
            if byte < 128:
                return value
        raise ValueError("invalid varint")

    result = {}
    while stream.tell() < len(message):
        tag = varint()
        assert tag % 8 == 2
        result[tag >> 3] = stream.read(varint())
    return result


class PackageTest(unittest.TestCase):
    def test_browser_archives_have_browser_specific_manifests(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            script = Path(pack_crx.__file__).resolve()
            src = Path(pack_crx.SRC)
            license_text = (Path(pack_crx.ROOT) / "LICENSE").read_bytes()
            shared = json.loads((src / "manifest.json").read_text(encoding="utf-8"))
            for flag in ["--chrome-upload", "--chromium-unpacked", "--firefox-upload", "--firefox-test"]:
                with self.subTest(flag=flag):
                    archive_path = root / f"{flag[2:]}.zip"
                    subprocess.run([sys.executable, str(script), flag, str(archive_path)],
                                   check=True, capture_output=True)
                    with zipfile.ZipFile(archive_path) as archive:
                        self.assertIsNone(archive.testzip())
                        self.assertEqual(set(archive.namelist()), {"LICENSE"} | {
                            p.relative_to(src).as_posix() for p in src.rglob("*") if p.is_file()
                        })
                        self.assertEqual(archive.read("LICENSE"), license_text)
                        manifest = json.loads(archive.read("manifest.json"))
                        self.assertEqual(manifest["version"], shared["version"])
                        self.assertIn("nativeMessaging", manifest["permissions"])
                        if flag in ("--chrome-upload", "--chromium-unpacked"):
                            if flag == "--chrome-upload":
                                self.assertNotIn("key", manifest)
                            else:
                                self.assertEqual(manifest["key"], shared["key"])
                                public_key = base64.b64decode(manifest["key"], validate=True)
                                digest = hashlib.sha256(public_key).hexdigest()[:32]
                                extension_id = digest.translate(str.maketrans("0123456789abcdef", "abcdefghijklmnop"))
                                self.assertEqual(extension_id, "gbkjljobngjhhhnbkaefkogkjclifkha")
                            self.assertEqual(manifest["background"], {"service_worker": "background.js"})
                            self.assertNotIn("webRequestBlocking", manifest["permissions"])
                            self.assertNotIn("browser_specific_settings", manifest)
                        else:
                            self.assertNotIn("key", manifest)
                            self.assertNotIn("minimum_chrome_version", manifest)
                            self.assertEqual(manifest["background"], {"scripts": ["background.js"]})
                            self.assertIn("webRequestBlocking", manifest["permissions"])
                            gecko = manifest["browser_specific_settings"]["gecko"]
                            self.assertEqual(gecko["id"], shared["browser_specific_settings"]["gecko"]["id"])
                            self.assertEqual(gecko["strict_min_version"], "140.0" if flag == "--firefox-upload" else "128.0")
                            self.assertEqual(gecko["data_collection_permissions"], {
                                "required": ["browsingActivity", "websiteActivity", "websiteContent"],
                            })
                        self.assertEqual(archive.read("background.js"), (src / "background.js").read_bytes())

    def test_store_unpacked_rejects_missing_or_unrelated_key(self):
        script = Path(pack_crx.__file__).resolve()
        manifest_file = Path(pack_crx.SRC) / "manifest.json"
        legacy_key = json.loads(manifest_file.read_text(encoding="utf-8"))["key"]
        with tempfile.TemporaryDirectory() as tmp:
            output = Path(tmp) / "store-unpacked.zip"
            for key, message in [("", "Set WDM_CWS_PUBLIC_KEY"),
                                 ("not base64!", "must be the base64 body"),
                                 (legacy_key, "not iebehahadffajpchhejjmpcbbolemjph")]:
                with self.subTest(message=message):
                    result = subprocess.run(
                        [sys.executable, str(script), "--chrome-store-unpacked", str(output)],
                        env={**os.environ, "WDM_CWS_PUBLIC_KEY": key},
                        capture_output=True, text=True,
                    )
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn(message, result.stderr)
                    self.assertFalse(output.exists())

    def test_store_unpacked_embeds_the_validated_public_key(self):
        manifest_file = Path(pack_crx.SRC) / "manifest.json"
        legacy_key = json.loads(manifest_file.read_text(encoding="utf-8"))["key"]
        # The fixture has a known ID; the actual Store key is configured for release.
        with patch.object(pack_crx, "CHROME_STORE_ID", "gbkjljobngjhhhnbkaefkogkjclifkha"):
            result = json.loads(pack_crx.chrome_store_unpacked_manifest(
                str(manifest_file), public_key="\n ".join([legacy_key[:64], legacy_key[64:]])
            ))
        self.assertEqual(result["key"], legacy_key)
        self.assertEqual(result["background"], {"service_worker": "background.js"})
        self.assertNotIn("browser_specific_settings", result)

    def test_signature_and_payload(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "extension"
            shutil.copytree(pack_crx.SRC, src)
            key, public = root / "test.pem", root / "test.pub"
            subprocess.run([pack_crx.openssl(), "genrsa", "-out", str(key), "2048"], check=True, capture_output=True)
            def pub(fmt):
                return subprocess.check_output([pack_crx.openssl(), "pkey", "-in", str(key), "-pubout", "-outform", fmt])
            public.write_bytes(pub("PEM"))
            crx = root / "test.crx"
            with patch.multiple(pack_crx, KEY=str(key), SRC=str(src), OUT=str(crx)):
                with self.assertRaisesRegex(SystemExit, "does not match"):
                    pack_crx.main()
                manifest_file = src / "manifest.json"
                manifest = json.loads(manifest_file.read_text(encoding="utf-8"))
                manifest["key"] = base64.b64encode(pub("DER")).decode()
                manifest_file.write_text(json.dumps(manifest), encoding="utf-8")
                pack_crx.main()
            blob = crx.read_bytes()
            self.assertEqual(blob[:8], b"Cr24\x03\x00\x00\x00")
            end = 12 + int.from_bytes(blob[8:12], "little")
            header = fields(blob[12:end])
            proof = fields(header[2])
            self.assertEqual(proof[1], pub("DER"))
            signed = header[10000]
            self.assertEqual(fields(signed)[1], hashlib.sha256(pub("DER")).digest()[:16])
            signature = root / "signature"
            signature.write_bytes(proof[2])
            subprocess.run([pack_crx.openssl(), "dgst", "-sha256", "-verify", str(public), "-signature", str(signature)],
                           input=b"CRX3 SignedData\0" + len(signed).to_bytes(4, "little") + signed + blob[end:],
                           check=True, capture_output=True)
            with zipfile.ZipFile(io.BytesIO(blob[end:])) as archive:
                files = {p.relative_to(src).as_posix() for p in src.rglob("*") if p.is_file()}
                self.assertEqual(set(archive.namelist()), files | {"LICENSE"})
                self.assertEqual(archive.read("LICENSE"), (Path(pack_crx.ROOT) / "LICENSE").read_bytes())
                chrome = json.loads(archive.read("manifest.json"))
                self.assertEqual(chrome["background"], {"service_worker": "background.js"})
                self.assertNotIn("webRequestBlocking", chrome["permissions"])
                self.assertNotIn("browser_specific_settings", chrome)
                for name in files:
                    expected = pack_crx.chrome_manifest(manifest_file) if name == "manifest.json" else (src / name).read_bytes()
                    self.assertEqual(archive.read(name), expected, name)


if __name__ == "__main__":
    unittest.main()
