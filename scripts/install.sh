#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Miguel Rincon
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Build Slipmat and install it for this user, under ~/.local — no sudo.
#
#   scripts/install.sh [--prefix DIR] [--enable-service]
#
# The Makefile does the installing; this checks what it needs first, so a
# missing tool fails here in one line rather than ten minutes into a build,
# and puts a running daemon down so the new one is what starts next.

set -euo pipefail

prefix="$HOME/.local"
enable_service=false

usage() {
    sed -n '5,7p' "$0" | sed 's/^# \{0,1\}//'
}

while [ $# -gt 0 ]; do
    case "$1" in
        --prefix) prefix="${2:?--prefix needs a directory}"; shift 2 ;;
        --prefix=*) prefix="${1#*=}"; shift ;;
        --enable-service) enable_service=true; shift ;;
        -h|--help) usage; exit 0 ;;
        *) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
    esac
done

cd "$(dirname "$0")/.."

missing=()
for tool in cargo node npm make; do
    command -v "$tool" >/dev/null 2>&1 || missing+=("$tool")
done
for lib in gtk4 libadwaita-1; do
    pkg-config --exists "$lib" 2>/dev/null || missing+=("$lib (pkg-config)")
done
if [ ${#missing[@]} -gt 0 ]; then
    echo "Missing: ${missing[*]}" >&2
    echo "On Arch: sudo pacman -S --needed base-devel pkgconf rust gtk4 libadwaita librsvg nodejs npm" >&2
    exit 1
fi
command -v rsvg-convert >/dev/null 2>&1 ||
    echo "note: rsvg-convert not found — only the SVG icon will be installed."

# A daemon left running is the *old* binary, and every client would attach to
# it rather than start the new one.
if pgrep -x slipmatd >/dev/null 2>&1; then
    echo "Stopping the running daemon so the new one starts next…"
    systemctl --user stop slipmatd.service 2>/dev/null || true
    pkill -TERM -x slipmatd 2>/dev/null || true
fi

make install PREFIX="$prefix"

if command -v systemctl >/dev/null 2>&1; then
    systemctl --user daemon-reload 2>/dev/null || true
    if $enable_service; then
        systemctl --user enable --now slipmatd.service
        echo "slipmatd enabled: playback outlives every window."
    fi
fi

case ":$PATH:" in
    *":$prefix/bin:"*) ;;
    *) echo "note: $prefix/bin is not on PATH — the launcher entries still work." ;;
esac

echo
echo "Done. Uninstall with scripts/uninstall.sh."
