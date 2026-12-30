#!/usr/bin/env bash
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

# Publish only a manifest signed by the key pinned in install.sh.
set -euo pipefail
umask 077

[[ $# -eq 1 && -d "$1" ]] || { echo 'Usage: bash packaging/sign_checksums.sh ARTIFACT_DIR' >&2; exit 2; }
: "${WDM_RELEASE_SIGNING_KEY:?Configure the WDM_RELEASE_SIGNING_KEY Actions secret}"
root="$(cd "$(dirname "$0")/.." && pwd)"
artifacts="$(cd "$1" && pwd)"
for name in SHA256SUMS.txt SHA256SUMS.txt.sig; do
  [[ ! -e "$artifacts/$name" && ! -L "$artifacts/$name" ]] || {
    echo "Refusing to overwrite $artifacts/$name" >&2; exit 1;
  }
done

tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT
sed -n "s/^RELEASE_SIGNER='\(.*\)'$/\1/p" "$root/install.sh" > "$tmp/allowed-signers"
[[ -s "$tmp/allowed-signers" ]] || { echo 'No release signer pinned in install.sh' >&2; exit 1; }
printf '%s\n' "$WDM_RELEASE_SIGNING_KEY" > "$tmp/key"
unset WDM_RELEASE_SIGNING_KEY
(
  cd "$artifacts"
  find . -type f -print0 | LC_ALL=C sort -z | xargs -0 -r sha256sum
) > "$tmp/SHA256SUMS.txt"
[[ -s "$tmp/SHA256SUMS.txt" ]] || { echo 'No release artifacts to sign' >&2; exit 1; }
ssh-keygen -Y sign -f "$tmp/key" -n wdm-release "$tmp/SHA256SUMS.txt"
ssh-keygen -Y verify -f "$tmp/allowed-signers" -I wdm-release -n wdm-release \
  -s "$tmp/SHA256SUMS.txt.sig" < "$tmp/SHA256SUMS.txt"
# umask kept the private key private; make the two public files readable for upload/use.
chmod 0644 "$tmp/SHA256SUMS.txt" "$tmp/SHA256SUMS.txt.sig"
mv -- "$tmp/SHA256SUMS.txt" "$tmp/SHA256SUMS.txt.sig" "$artifacts/"
