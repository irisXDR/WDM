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

# WDM - Web Download Manager installer
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/irisXDR/WDM/master/install.sh | bash
#   curl -fsSL https://raw.githubusercontent.com/irisXDR/WDM/master/install.sh | bash -s -- --help
#
# Per platform:
#   Linux  x86_64/aarch64 : .deb via apt-get/dpkg | .rpm via rpm | AppImage | tar.gz fallback
#   macOS  arm64/x86_64   : .dmg -> hdiutil -> WDM.app to /Applications
#   FreeBSD x86_64        : tar.gz into ${PREFIX:-/usr/local}
#   Windows (Git Bash)    : downloads the .msi and runs msiexec
#
# Assets are published by .github/workflows/release.yml under
# https://github.com/irisXDR/WDM/releases with SHA256SUMS.txt and its detached signature.
set -euo pipefail

REPO="irisXDR/WDM"
RELEASE_SIGNER='wdm-release ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIIpkvrZBQ8CTEB4h64NnFfb2UdZo51rHzB32mBcRpHyd'
VERSION=""                       # empty = latest release tag
PREFIX="${WDM_INSTALL_DIR:-}"
ASSUME_YES="${WDM_YES:-0}"

while [ $# -gt 0 ]; do
  case "$1" in
    --version)
      [ $# -ge 2 ] || { echo "missing value for $1" >&2; exit 2; }
      VERSION="$2"; shift 2 ;;
    --prefix)
      [ $# -ge 2 ] || { echo "missing value for $1" >&2; exit 2; }
      PREFIX="$2"; shift 2 ;;
    -y|--yes)  ASSUME_YES=1; shift ;;
    -h|--help)
      cat <<'EOF'
Usage: bash install.sh [--version X.Y.Z] [--prefix DIR] [-y|--yes]
Without --version, install the latest stable release.
Use --version for prereleases. --yes skips APT's confirmation prompt.
Requires ssh-keygen with -Y support; unsigned releases are not installed.
EOF
      exit 0 ;;
    *) echo "unknown arg: $1" >&2; exit 2 ;;
  esac
done

log()  { printf '\033[1;34m[wdm]\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[wdm]\033[0m %s\n' "$*" >&2; }
die()  { printf '\033[1;31m[wdm]\033[0m %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

sudo_cmd() {
  if [ "$(id -u)" -eq 0 ]; then "$@"; elif have sudo; then sudo "$@";
  else die "need root (or sudo) for: $*"; fi
}

cleanup() {
  if [ -n "$MOUNT_POINT" ]; then
    if ! hdiutil detach "$MOUNT_POINT" -quiet; then
      warn "could not detach $MOUNT_POINT; leaving temporary files in $TMP_DIR"
      return
    fi
  fi
  [ -z "$TMP_DIR" ] || rm -rf -- "$TMP_DIR"
}

resolve_version() {
  have curl || die "curl is required"
  if [ -z "$VERSION" ]; then
    VERSION="$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest" \
      | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -1)" ||
      die "no stable release found; pass --version X.Y.Z to install a prerelease"
  fi
  VERSION="${VERSION#v}"
  [[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "expected --version X.Y.Z"
  log "release: v$VERSION"
}

asset_url() { # <filename>
  echo "https://github.com/$REPO/releases/download/v$VERSION/$1"
}

dl() { # <url> <out>
  log "downloading $1"
  curl -fSL --retry 3 -o "$2" "$1" || die "download failed: $1"
}

# Authenticate the checksum list before trusting the downloaded package.
verify_sum() { # <downloaded file> <release asset name>
  local sumfile="$TMP_DIR/SHA256SUMS.txt" sigfile="$TMP_DIR/SHA256SUMS.txt.sig"
  local signers="$TMP_DIR/release.allowed-signers" want got
  dl "$(asset_url SHA256SUMS.txt)" "$sumfile"
  dl "$(asset_url SHA256SUMS.txt.sig)" "$sigfile"
  printf '%s\n' "$RELEASE_SIGNER" > "$signers"
  ssh-keygen -Y verify -f "$signers" -I wdm-release -n wdm-release \
    -s "$sigfile" < "$sumfile" >/dev/null \
    || die "release checksum signature verification failed; refusing to install"
  want="$(awk -v b="$2" '$2 == b || $2 == "./" b {print $1; exit}' "$sumfile")"
  [[ "$want" =~ ^[0-9a-f]{64}$ ]] || die "missing or invalid checksum for $2"
  if have sha256sum; then got="$(sha256sum "$1" | awk '{print $1}')"
  elif have shasum; then got="$(shasum -a 256 "$1" | awk '{print $1}')"
  elif have sha256; then got="$(sha256 -q "$1")"
  else die "a SHA-256 tool is required to verify $2"; fi
  [ "$got" = "$want" ] || die "integrity check failed for $2; refusing to install"
  log "integrity ok: $2"
}

# ---------- platform detect ----------
OS="$(uname -s)"
ARCH="$(uname -m)"
case "$ARCH" in
  x86_64|amd64) ARCH=x86_64 ;;
  aarch64|arm64) ARCH=aarch64 ;;
  riscv64) ARCH=riscv64 ;;
esac

install_targz() { # <file> <prefix>
  local f="$1" p="${2:-/usr/local}"
  sudo_cmd mkdir -p "$p"
  sudo_cmd tar -xzf "$f" -C "$p" --strip-components=1
  log "installed to $p/bin/wdm"
}

install_linux() {
  local base="wdm-$VERSION-linux-$ARCH" asset dest
  # prefer native package managers, then AppImage, then tarball
  if have dpkg; then
    asset="$base.deb"
    dl "$(asset_url "$asset")" "$TMP_DIR/$asset"
    verify_sum "$TMP_DIR/$asset" "$asset"
    local apt_args=(); [ "$ASSUME_YES" != 1 ] || apt_args+=(-y)
    if have apt-get; then sudo_cmd apt-get install "${apt_args[@]}" "$TMP_DIR/$asset"
    else sudo_cmd dpkg -i "$TMP_DIR/$asset"; fi
  elif have rpm; then
    asset="$base.rpm"
    dl "$(asset_url "$asset")" "$TMP_DIR/$asset"
    verify_sum "$TMP_DIR/$asset" "$asset"
    sudo_cmd rpm -Uvh "$TMP_DIR/$asset"
  elif curl -fsIL "$(asset_url "$base.AppImage")" >/dev/null 2>&1; then
    asset="$base.AppImage"
    dl "$(asset_url "$asset")" "$TMP_DIR/$asset"
    verify_sum "$TMP_DIR/$asset" "$asset"
    dest="${PREFIX:-$HOME/.local/bin}"
    mkdir -p "$dest"
    install -m 0755 "$TMP_DIR/$asset" "$dest/wdm"
    log "installed AppImage to $dest/wdm"
    return
  else
    asset="$base.tar.gz"
    dl "$(asset_url "$asset")" "$TMP_DIR/$asset"
    verify_sum "$TMP_DIR/$asset" "$asset"
    install_targz "$TMP_DIR/$asset" "$PREFIX"
  fi
  log "done — run: wdm"
}

install_macos() {
  [ "$ARCH" = "aarch64" ] && ARCH=arm64
  local asset="wdm-$VERSION-macos-$ARCH.dmg" mount="$TMP_DIR/mount"
  dl "$(asset_url "$asset")" "$TMP_DIR/$asset"
  verify_sum "$TMP_DIR/$asset" "$asset"
  mkdir -p "$mount"
  hdiutil attach -nobrowse -readonly -mountpoint "$mount" "$TMP_DIR/$asset" >/dev/null
  MOUNT_POINT="$mount"
  sudo_cmd ditto "$MOUNT_POINT/WDM.app" /Applications/WDM.app
  log "installed /Applications/WDM.app"
}

install_freebsd() {
  local asset="wdm-$VERSION-freebsd-$ARCH.tar.gz"
  dl "$(asset_url "$asset")" "$TMP_DIR/$asset"
  verify_sum "$TMP_DIR/$asset" "$asset"
  install_targz "$TMP_DIR/$asset" "$PREFIX"
}

install_windows() {
  local asset="wdm-$VERSION-windows-x86_64.msi"
  dl "$(asset_url "$asset")" "$TMP_DIR/$asset"
  verify_sum "$TMP_DIR/$asset" "$asset"
  log "running installer: $asset"
  WDM_MSI_PATH="$(cygpath -w "$TMP_DIR/$asset")" powershell.exe -NoProfile -NonInteractive -Command '
    $ErrorActionPreference = "Stop"
    $p = Start-Process msiexec.exe -ArgumentList ("/i `"" + $env:WDM_MSI_PATH + "`"") -Wait -PassThru
    if ($p.ExitCode -eq 3010) { Write-Host "Installation succeeded; restart required."; exit 0 }
    exit $p.ExitCode
  '
}

TMP_DIR=""
MOUNT_POINT=""
have ssh-keygen || die "ssh-keygen with -Y support is required to verify release signatures"
resolve_version
TMP_DIR="$(mktemp -d)"
trap cleanup EXIT
log "platform: $OS/$ARCH"
case "$OS" in
  Linux)   install_linux ;;
  Darwin)  install_macos ;;
  FreeBSD) install_freebsd ;;
  MINGW*|MSYS*|CYGWIN*) install_windows ;;
  *) die "unsupported OS: $OS — grab a manual build from https://github.com/$REPO/releases" ;;
esac
