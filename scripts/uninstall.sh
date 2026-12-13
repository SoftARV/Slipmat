#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Miguel Rincon
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Remove what scripts/install.sh put under ~/.local.
#
#   scripts/uninstall.sh [--prefix DIR] [--purge] [--yes]
#
# --purge also deletes what Slipmat kept for you: preferences, the chosen
# icon, caches, the last session, and the sign-in (the Chromium profile).
# Without it those stay, so installing again picks up where you left off.

set -euo pipefail

prefix="$HOME/.local"
purge=false
assume_yes=false

usage() {
    sed -n '5,11p' "$0" | sed 's/^# \{0,1\}//'
}

while [ $# -gt 0 ]; do
    case "$1" in
        --prefix) prefix="${2:?--prefix needs a directory}"; shift 2 ;;
        --prefix=*) prefix="${1#*=}"; shift ;;
        --purge) purge=true; shift ;;
        -y|--yes) assume_yes=true; shift ;;
        -h|--help) usage; exit 0 ;;
        *) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
    esac
done

cd "$(dirname "$0")/.."

config="${XDG_CONFIG_HOME:-$HOME/.config}"
cache="${XDG_CACHE_HOME:-$HOME/.cache}"
state="${XDG_STATE_HOME:-$HOME/.local/state}"
# Lower case is ours; `Slipmat` is the sidecar's Chromium profile, which holds
# the Apple session and the Widevine CDM.
data=("$config/slipmat" "$config/Slipmat" "$cache/slipmat" "$state/slipmat")

if $purge && ! $assume_yes; then
    echo "--purge will delete, and sign you out of Apple Music:"
    for d in "${data[@]}"; do [ -e "$d" ] && echo "  $d"; done
    read -r -p "Continue? [y/N] " answer
    case "$answer" in [yY]*) ;; *) echo "Nothing removed."; exit 1 ;; esac
fi

if command -v systemctl >/dev/null 2>&1 &&
    [ -f "$prefix/share/systemd/user/slipmatd.service" ]; then
    systemctl --user disable --now slipmatd.service 2>/dev/null || true
fi
# Only the copy this prefix installed: a packaged daemon is not ours to stop.
pkill -TERM -f "^$prefix/bin/slipmatd" 2>/dev/null || true
pkill -TERM -f "^$prefix/bin/slipmat-gpui" 2>/dev/null || true
pkill -TERM -f "^$prefix/bin/slipmat( |$)" 2>/dev/null || true

make uninstall PREFIX="$prefix"
command -v systemctl >/dev/null 2>&1 && systemctl --user daemon-reload 2>/dev/null || true

if $purge; then
    for d in "${data[@]}"; do
        [ -e "$d" ] && rm -rf -- "$d" && echo "removed $d"
    done
fi

echo "Uninstalled from $prefix."
