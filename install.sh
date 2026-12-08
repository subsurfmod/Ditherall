#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Ditherall Linux Installer (APT / DNF / Pacman / Flatpak)
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/subsurfmod/Undithered/main/install.sh | sh
# Optional overrides (legacy UNDITHERED_* variables also supported):
#   DITHERALL_VERSION=v3.2.0  DITHERALL_METHOD=apt|dnf|pacman|flatpak  DITHERALL_DRY_RUN=1

set -eu

REPO="subsurfmod/Undithered"
ARCH="$(uname -m)"

if [ "$ARCH" != "x86_64" ]; then
    echo "Error: Prebuilt Linux packages are currently x86_64 only (detected: $ARCH)." >&2
    echo "Build from source instead: https://github.com/$REPO#build--run" >&2
    exit 1
fi

if ! command -v curl >/dev/null 2>&1; then
    echo "Error: 'curl' is required to run this installer." >&2
    exit 1
fi

# Resolve latest release tag from GitHub (or honor DITHERALL_VERSION / UNDITHERED_VERSION)
REQ_VERSION="${DITHERALL_VERSION:-${UNDITHERED_VERSION:-}}"
if [ -n "$REQ_VERSION" ]; then
    TAG="$REQ_VERSION"
else
    TAG="$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest" \
        | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' \
        | head -n 1)"
    TAG="${TAG:-v3.2.0}"
fi
VER="${TAG#v}"
BASE_URL="https://github.com/$REPO/releases/download/$TAG"

# Detect package manager (or honor DITHERALL_METHOD / UNDITHERED_METHOD)
METHOD="${DITHERALL_METHOD:-${UNDITHERED_METHOD:-}}"
if [ -z "$METHOD" ]; then
    if command -v apt-get >/dev/null 2>&1 && command -v dpkg >/dev/null 2>&1; then
        METHOD="apt"
    elif command -v dnf >/dev/null 2>&1; then
        METHOD="dnf"
    elif command -v pacman >/dev/null 2>&1; then
        METHOD="pacman"
    elif command -v flatpak >/dev/null 2>&1; then
        METHOD="flatpak"
    else
        echo "Error: Could not detect apt, dnf, pacman, or flatpak." >&2
        echo "Download a package manually from https://github.com/$REPO/releases/tag/$TAG" >&2
        exit 1
    fi
fi

case "$METHOD" in
    apt)     FILE="undithered_${VER}-1_amd64.deb" ;;
    dnf)     FILE="undithered-${VER}-1.x86_64.rpm" ;;
    pacman)  FILE="undithered-${VER}-1-x86_64.pkg.tar.zst" ;;
    flatpak) FILE="Undithered-${VER}-x86_64.flatpak" ;;
    *)
        echo "Error: Unsupported DITHERALL_METHOD '$METHOD' (use apt, dnf, pacman, or flatpak)." >&2
        exit 1
        ;;
esac

TMPDIR="$(mktemp -d)"
trap 'rm -rf "$TMPDIR"' EXIT INT TERM

echo "Installing Ditherall $TAG via $METHOD ($FILE)..."
curl -fL --progress-bar "$BASE_URL/$FILE" -o "$TMPDIR/$FILE"

ALLOW_UNVERIFIED="${DITHERALL_ALLOW_UNVERIFIED:-${UNDITHERED_ALLOW_UNVERIFIED:-0}}"
if [ "$ALLOW_UNVERIFIED" != "1" ]; then
    if ! command -v sha256sum >/dev/null 2>&1; then
        echo "Error: 'sha256sum' is required to verify download integrity (set DITHERALL_ALLOW_UNVERIFIED=1 to bypass)." >&2
        exit 1
    fi
    if ! curl -fsSL "$BASE_URL/SHA256SUMS.txt" -o "$TMPDIR/SHA256SUMS.txt"; then
        echo "Error: Failed to download SHA256SUMS.txt for $TAG (set DITHERALL_ALLOW_UNVERIFIED=1 to bypass)." >&2
        exit 1
    fi
    EXPECTED="$(grep "  $FILE\$" "$TMPDIR/SHA256SUMS.txt" | awk '{print $1}' | head -n 1 || true)"
    if [ -z "$EXPECTED" ]; then
        echo "Error: No SHA-256 checksum entry found for $FILE in SHA256SUMS.txt." >&2
        exit 1
    fi
    ACTUAL="$(sha256sum "$TMPDIR/$FILE" | awk '{print $1}')"
    if [ "$EXPECTED" != "$ACTUAL" ]; then
        echo "Error: SHA-256 checksum mismatch for $FILE!" >&2
        echo "  Expected: $EXPECTED" >&2
        echo "  Actual:   $ACTUAL" >&2
        exit 1
    fi
    echo "Verified SHA-256 checksum."
fi

DRY_RUN="${DITHERALL_DRY_RUN:-${UNDITHERED_DRY_RUN:-0}}"
if [ "$DRY_RUN" = "1" ]; then
    echo "Dry run complete: downloaded and verified $TMPDIR/$FILE ($METHOD)."
    exit 0
fi

SUDO=""
if [ "$(id -u)" -ne 0 ] && [ "$METHOD" != "flatpak" ]; then
    if command -v sudo >/dev/null 2>&1; then
        SUDO="sudo"
    elif command -v doas >/dev/null 2>&1; then
        SUDO="doas"
    else
        echo "Error: Root privileges required (install sudo or run as root)." >&2
        exit 1
    fi
fi

case "$METHOD" in
    apt)
        $SUDO apt-get update
        $SUDO apt-get install -y "$TMPDIR/$FILE"
        ;;
    dnf)
        $SUDO dnf install -y "$TMPDIR/$FILE"
        ;;
    pacman)
        if [ -r /dev/tty ]; then
            $SUDO pacman -U "$TMPDIR/$FILE" </dev/tty
        else
            $SUDO pacman -U --noconfirm "$TMPDIR/$FILE"
        fi
        ;;
    flatpak)
        flatpak install --user -y "$TMPDIR/$FILE"
        echo "Done! Launch with: flatpak run io.github.subsurfmod.Undithered"
        exit 0
        ;;
esac

echo "Done! Launch Ditherall from your app menu or run: undithered"
