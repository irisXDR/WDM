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

# Offline regression test for install.sh: fake uname/id/curl/apt-get/dpkg,
# real bash + sha256sum + OpenSSH signing. No network, no real installs,
# no real signing keys.
set -uo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
fails=0

check() { # <label> <condition result 0/1>
  if [ "$2" -eq 0 ]; then echo "ok: $1"; else echo "FAIL: $1"; fails=$((fails + 1)); fi
}

# ---- suite sandbox: throwaway release keys, copied installer + signer ----
sandbox="$(mktemp -d)"
trap 'rm -rf -- "$sandbox"' EXIT
ssh-keygen -q -t ed25519 -N '' -f "$sandbox/key" >/dev/null
ssh-keygen -q -t ed25519 -N '' -f "$sandbox/other-key" >/dev/null
mkdir -p "$sandbox/packaging"
cp "$repo/packaging/sign_checksums.sh" "$sandbox/packaging/"
read -r key_type key_blob _ < "$sandbox/key.pub"
# '|' delimiters: base64 key blobs can contain '/'.
sed "s|^RELEASE_SIGNER=.*|RELEASE_SIGNER='wdm-release $key_type $key_blob'|" \
  "$repo/install.sh" > "$sandbox/install.sh"

sign_sums() { # <fixture dir containing sums> [key]
  rm -f "$1/sums.sig"
  ssh-keygen -q -Y sign -f "${2:-$sandbox/key}" -n wdm-release "$1/sums" >/dev/null 2>&1
}

make_fixture() { # <test_dir>
  local test_dir="$1"
  mkdir -p "$test_dir/bin"
  printf 'packaged bytes\n' > "$test_dir/asset"
  printf '%s  %s\n' "$(sha256sum "$test_dir/asset" | awk '{print $1}')" ./wdm-0.9.0-linux-x86_64.deb \
    > "$test_dir/sums"
  : > "$test_dir/installed"

  cat > "$test_dir/bin/uname" <<'EOF'
#!/usr/bin/env bash
if [ "$1" = "-s" ]; then echo Linux; else echo x86_64; fi
EOF
  cat > "$test_dir/bin/id" <<'EOF'
#!/usr/bin/env bash
echo 0
EOF
  cat > "$test_dir/bin/curl" <<'EOF'
#!/usr/bin/env bash
# parse -o <out>; URL is the last argument
out=""
prev=""
for a in "$@"; do
  if [ "$prev" = "-o" ]; then out="$a"; fi
  prev="$a"
done
url="${!#}"
case "$url" in
  */wdm-0.9.0-linux-x86_64.deb)
    [ -n "$out" ] && cp "$WDM_INSTALL_TEST_TMP/asset" "$out" \
      && echo "$out" >> "$WDM_INSTALL_TEST_TMP/downloads"
    exit 0 ;;
  */SHA256SUMS.txt.sig)
    if [ -f "$WDM_INSTALL_TEST_TMP/sums.sig" ] && [ -n "$out" ]; then
      cp "$WDM_INSTALL_TEST_TMP/sums.sig" "$out"
      echo "$out" >> "$WDM_INSTALL_TEST_TMP/downloads"
      exit 0
    fi
    exit 22 ;;
  */SHA256SUMS.txt)
    if [ -f "$WDM_INSTALL_TEST_TMP/sums" ] && [ -n "$out" ]; then
      cp "$WDM_INSTALL_TEST_TMP/sums" "$out"
      echo "$out" >> "$WDM_INSTALL_TEST_TMP/downloads"
      exit 0
    fi
    exit 22 ;;
  *) exit 22 ;;
esac
EOF
  cat > "$test_dir/bin/apt-get" <<'EOF'
#!/usr/bin/env bash
echo "apt-get $*" >> "$WDM_INSTALL_TEST_TMP/installed"
exit 0
EOF
  cat > "$test_dir/bin/dpkg" <<'EOF'
#!/usr/bin/env bash
echo "dpkg $*" >> "$WDM_INSTALL_TEST_TMP/installed"
exit 0
EOF
  chmod 0755 "$test_dir/bin/uname" "$test_dir/bin/id" "$test_dir/bin/curl" \
    "$test_dir/bin/apt-get" "$test_dir/bin/dpkg"
}

run_installer() { # <test_dir> [extra args...]
  local test_dir="$1"; shift
  PATH="$test_dir/bin:/usr/bin:/bin" WDM_INSTALL_TEST_TMP="$test_dir" \
    bash "$sandbox/install.sh" "$@" 2>&1
}

# ---- happy path ----
t1="$(mktemp -d)"
make_fixture "$t1"
sign_sums "$t1"
out="$(run_installer "$t1" --version v0.9.0)"
rc=$?
echo "$out" | grep -q 'integrity ok: wdm-0.9.0-linux-x86_64.deb'
check "happy path logs integrity ok with versioned package name" $?
[ "$rc" -eq 0 ]
check "happy path exits 0" $?
grep -q 'wdm-0.9.0-linux-x86_64.deb' "$t1/installed"
check "apt/dpkg mock invoked with the real versioned package" $?
gone=0
if [ -f "$t1/downloads" ]; then
  while IFS= read -r p; do
    [ -e "$p" ] && gone=1
  done < "$t1/downloads"
fi
[ "$gone" -eq 0 ]
check "downloaded package paths removed after cleanup" $?
rm -rf "$t1"

# ---- tampered checksum must abort before any installer invocation ----
t2="$(mktemp -d)"
make_fixture "$t2"
printf '%064d  %s\n' 0 ./wdm-0.9.0-linux-x86_64.deb > "$t2/sums"
sign_sums "$t2"
out="$(run_installer "$t2" --version v0.9.0)"
rc=$?
[ "$rc" -ne 0 ]
check "zeroed checksum fails" $?
echo "$out" | grep -q 'integrity check failed for wdm-0.9.0-linux-x86_64.deb'
check "reports the integrity failure" $?
[ ! -s "$t2/installed" ]
check "no installer invocation on checksum failure" $?
rm -rf "$t2"

# ---- manifest missing the asset name must abort ----
t3="$(mktemp -d)"
make_fixture "$t3"
printf '%s  %s\n' "$(sha256sum "$t3/asset" | awk '{print $1}')" ./wdm-0.9.0-linux-x86_64.rpm > "$t3/sums"
sign_sums "$t3"
out="$(run_installer "$t3" --version v0.9.0)"
rc=$?
[ "$rc" -ne 0 ]
check "mismatched manifest name fails" $?
echo "$out" | grep -q 'missing or invalid checksum'
check "reports the missing checksum entry" $?
[ ! -s "$t3/installed" ]
check "no installer invocation on manifest mismatch" $?
rm -rf "$t3"

# ---- missing checksum manifest must abort ----
t4="$(mktemp -d)"
make_fixture "$t4"
rm "$t4/sums"
out="$(run_installer "$t4" --version v0.9.0)"
rc=$?
[ "$rc" -ne 0 ]
check "missing SHA256SUMS fixture fails" $?
echo "$out" | grep -q 'download failed: .*SHA256SUMS.txt'
check "reports the checksum download failure" $?
[ ! -s "$t4/installed" ]
check "no installer invocation without checksums" $?
rm -rf "$t4"

# ---- missing checksum signature must abort ----
t4b="$(mktemp -d)"
make_fixture "$t4b"
sign_sums "$t4b"
rm "$t4b/sums.sig"
out="$(run_installer "$t4b" --version v0.9.0)"
rc=$?
[ "$rc" -ne 0 ]
check "missing SHA256SUMS.txt.sig fixture fails" $?
echo "$out" | grep -q 'download failed: .*SHA256SUMS.txt.sig'
check "reports the signature download failure" $?
[ ! -s "$t4b/installed" ]
check "no installer invocation without signature" $?
rm -rf "$t4b"

# ---- checksum and asset replaced after signing must abort at the signature ----
t4c="$(mktemp -d)"
make_fixture "$t4c"
sign_sums "$t4c"
printf 'tampered bytes\n' > "$t4c/asset"
printf '%s  %s\n' "$(sha256sum "$t4c/asset" | awk '{print $1}')" ./wdm-0.9.0-linux-x86_64.deb \
  > "$t4c/sums"
out="$(run_installer "$t4c" --version v0.9.0)"
rc=$?
[ "$rc" -ne 0 ]
check "post-signing tampering fails" $?
echo "$out" | grep -q 'release checksum signature verification failed'
check "reports the signature verification failure" $?
[ ! -s "$t4c/installed" ]
check "no installer invocation on signature failure" $?
rm -rf "$t4c"

# ---- signature from the wrong key must abort ----
t4d="$(mktemp -d)"
make_fixture "$t4d"
sign_sums "$t4d" "$sandbox/other-key"
out="$(run_installer "$t4d" --version v0.9.0)"
rc=$?
[ "$rc" -ne 0 ]
check "wrong-key signature fails" $?
echo "$out" | grep -q 'release checksum signature verification failed'
check "reports the wrong-key failure" $?
[ ! -s "$t4d/installed" ]
check "no installer invocation with wrong signer" $?
rm -rf "$t4d"

# ---- --help works when piped (bash -s -- --help) ----
out="$(bash -s -- --help < "$repo/install.sh" 2>&1)"
rc=$?
echo "$out" | grep -q 'Usage: bash install.sh'
check "--help prints usage when piped" $?
[ "$rc" -eq 0 ]
check "--help exits successfully when piped" $?

# ---- --version with no value exits 2 with a meaningful error ----
out="$(bash "$repo/install.sh" --version 2>&1)"
rc=$?
[ "$rc" -eq 2 ]
check "--version without value exits 2" $?
echo "$out" | grep -q 'missing value for --version'
check "missing-value error is meaningful" $?

# ---- offline Darwin smoke: attach -> copy -> detach with explicit mount ----
t5="$(mktemp -d)"
mkdir -p "$t5/bin"
printf 'dmg bytes\n' > "$t5/asset"
printf '%s  %s\n' "$(sha256sum "$t5/asset" | awk '{print $1}')" ./wdm-0.9.0-macos-x86_64.dmg \
  > "$t5/sums"
sign_sums "$t5"

cat > "$t5/bin/uname" <<'EOF'
#!/usr/bin/env bash
if [ "$1" = "-s" ]; then echo Darwin; else echo x86_64; fi
EOF
cat > "$t5/bin/id" <<'EOF'
#!/usr/bin/env bash
echo 0
EOF
cat > "$t5/bin/curl" <<'EOF'
#!/usr/bin/env bash
out=""
prev=""
for a in "$@"; do
  if [ "$prev" = "-o" ]; then out="$a"; fi
  prev="$a"
done
url="${!#}"
case "$url" in
  */wdm-0.9.0-macos-x86_64.dmg)
    cp "$WDM_INSTALL_TEST_TMP/asset" "$out"; exit 0 ;;
  */SHA256SUMS.txt.sig)
    if [ -f "$WDM_INSTALL_TEST_TMP/sums.sig" ]; then
      cp "$WDM_INSTALL_TEST_TMP/sums.sig" "$out"; exit 0
    fi
    exit 22 ;;
  */SHA256SUMS.txt)
    cp "$WDM_INSTALL_TEST_TMP/sums" "$out"; exit 0 ;;
  *) exit 22 ;;
esac
EOF
cat > "$t5/bin/hdiutil" <<'EOF'
#!/usr/bin/env bash
echo "hdiutil $1" >> "$WDM_INSTALL_TEST_TMP/ops"
if [ "$1" = "attach" ]; then
  mp=""
  prev=""
  for a in "$@"; do
    if [ "$prev" = "-mountpoint" ]; then mp="$a"; fi
    prev="$a"
  done
  [ -n "$mp" ] && mkdir -p "$mp/WDM.app"
fi
exit 0
EOF
cat > "$t5/bin/ditto" <<'EOF'
#!/usr/bin/env bash
echo "ditto $*" >> "$WDM_INSTALL_TEST_TMP/ops"
exit 0
EOF
chmod 0755 "$t5/bin/uname" "$t5/bin/id" "$t5/bin/curl" "$t5/bin/hdiutil" "$t5/bin/ditto"

out="$(PATH="$t5/bin:/usr/bin:/bin" WDM_INSTALL_TEST_TMP="$t5" bash "$sandbox/install.sh" --version v0.9.0 2>&1)"
rc=$?
echo "$out" | grep -q 'integrity ok: wdm-0.9.0-macos-x86_64.dmg'
check "darwin smoke verifies the dmg" $?
[ "$rc" -eq 0 ]
check "darwin smoke exits 0" $?
attach_ln=$(grep -n 'hdiutil attach' "$t5/ops" | cut -d: -f1)
ditto_ln=$(grep -n '^ditto ' "$t5/ops" | cut -d: -f1)
detach_ln=$(grep -n 'hdiutil detach' "$t5/ops" | cut -d: -f1)
[ -n "$attach_ln" ] && [ -n "$ditto_ln" ] && [ -n "$detach_ln" ] \
  && [ "$attach_ln" -lt "$ditto_ln" ] && [ "$ditto_ln" -lt "$detach_ln" ]
check "attach -> copy -> detach ordering" $?
grep -q '^ditto .*/mount/WDM.app /Applications/WDM.app' "$t5/ops"
check "ditto copies from the installer-owned mountpoint" $?
rm -rf "$t5"

# ---- sign_checksums.sh produces a verifiable signed manifest ----
t6="$sandbox/stage-ok"
mkdir -p "$t6"
printf 'msi bytes\n' > "$t6/wdm-0.9.0-windows-x86_64.msi"
printf 'dmg bytes\n' > "$t6/wdm-0.9.0-macos-arm64.dmg"
printf 'deb bytes\n' > "$t6/wdm-0.9.0-linux-x86_64.deb"
WDM_RELEASE_SIGNING_KEY="$(cat "$sandbox/key")" \
  bash "$sandbox/packaging/sign_checksums.sh" "$t6" >/dev/null 2>&1
rc=$?
[ "$rc" -eq 0 ]
check "signer helper exits 0 with the matching key" $?
[ -f "$t6/SHA256SUMS.txt" ] && [ -f "$t6/SHA256SUMS.txt.sig" ]
check "signer helper writes both checksum files" $?
grep -q 'wdm-0.9.0-windows-x86_64.msi' "$t6/SHA256SUMS.txt" \
  && grep -q 'wdm-0.9.0-macos-arm64.dmg' "$t6/SHA256SUMS.txt" \
  && grep -q 'wdm-0.9.0-linux-x86_64.deb' "$t6/SHA256SUMS.txt"
check "manifest lists every artifact" $?
grep -q 'SHA256SUMS' "$t6/SHA256SUMS.txt"
[ "$?" -ne 0 ]
check "neither checksum file hashes itself" $?
printf '%s\n' "wdm-release $key_type $key_blob" > "$t6/allowed-signers"
ssh-keygen -Y verify -f "$t6/allowed-signers" -I wdm-release -n wdm-release \
  -s "$t6/SHA256SUMS.txt.sig" < "$t6/SHA256SUMS.txt" >/dev/null 2>&1
check "published signature verifies against the pinned signer" $?
first_sum="$(sha256sum "$t6/SHA256SUMS.txt" | awk '{print $1}')"
WDM_RELEASE_SIGNING_KEY="$(cat "$sandbox/key")" \
  bash "$sandbox/packaging/sign_checksums.sh" "$t6" >/dev/null 2>&1
[ "$?" -ne 0 ] && [ "$(sha256sum "$t6/SHA256SUMS.txt" | awk '{print $1}')" = "$first_sum" ]
check "signer helper refuses to overwrite existing outputs" $?

# ---- signer helper rejects the wrong key and a missing secret ----
t7="$sandbox/stage-wrongkey"
mkdir -p "$t7"
printf 'deb bytes\n' > "$t7/wdm-0.9.0-linux-x86_64.deb"
WDM_RELEASE_SIGNING_KEY="$(cat "$sandbox/other-key")" \
  bash "$sandbox/packaging/sign_checksums.sh" "$t7" >/dev/null 2>&1
[ "$?" -ne 0 ]
check "signer helper fails with the wrong key" $?
[ ! -e "$t7/SHA256SUMS.txt" ] && [ ! -e "$t7/SHA256SUMS.txt.sig" ]
check "wrong key leaves no output files" $?

t8="$sandbox/stage-nosecret"
mkdir -p "$t8"
printf 'deb bytes\n' > "$t8/wdm-0.9.0-linux-x86_64.deb"
env -u WDM_RELEASE_SIGNING_KEY bash "$sandbox/packaging/sign_checksums.sh" "$t8" >/dev/null 2>&1
[ "$?" -ne 0 ]
check "signer helper fails without the secret" $?
[ ! -e "$t8/SHA256SUMS.txt" ] && [ ! -e "$t8/SHA256SUMS.txt.sig" ]
check "missing secret leaves no output files" $?

echo
if [ "$fails" -eq 0 ]; then
  echo "test_install.sh: all checks passed"
else
  echo "test_install.sh: $fails check(s) FAILED"
  exit 1
fi
