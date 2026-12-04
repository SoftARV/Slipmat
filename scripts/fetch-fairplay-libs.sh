#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Miguel Rincon
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Fetch Apple's Android FairPlay libraries for DRM decryption.
#
# The libraries are Apple's own binaries for Android x86_64, downloaded from
# the wrapper project. They land in ~/.config/slipmat/drm/rootfs/system/lib64,
# mirroring the Android filesystem layout the loader expects.
#
# Usage:
#   scripts/fetch-fairplay-libs.sh           # download missing libraries
#   scripts/fetch-fairplay-libs.sh --verify  # check existing libraries
#   scripts/fetch-fairplay-libs.sh --clean   # remove downloaded libraries

set -euo pipefail

LOCKFILE="$(dirname "$0")/../drm/fairplay-libs.lock"
DEST_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/slipmat/drm/rootfs/system/lib64"

# Parse sources from the lockfile.
SOURCE_PRIMARY=""
SOURCE_FALLBACK=""
LIBS=()

while IFS= read -r line; do
    # Skip comments and blank lines.
    [[ "$line" =~ ^[[:space:]]*# ]] && continue
    [[ -z "${line// /}" ]] && continue

    if [[ "$line" =~ ^SOURCE_PRIMARY= ]]; then
        SOURCE_PRIMARY="${line#SOURCE_PRIMARY=}"
    elif [[ "$line" =~ ^SOURCE_FALLBACK= ]]; then
        SOURCE_FALLBACK="${line#SOURCE_FALLBACK=}"
    elif [[ "$line" =~ \.so$ ]]; then
        LIBS+=("$line")
    fi
done < "$LOCKFILE"

if [[ -z "$SOURCE_PRIMARY" ]]; then
    echo "error: no SOURCE_PRIMARY in $LOCKFILE" >&2
    exit 1
fi

if [[ ${#LIBS[@]} -eq 0 ]]; then
    echo "error: no libraries listed in $LOCKFILE" >&2
    exit 1
fi

case "${1:-}" in
    --clean)
        echo "Removing $DEST_DIR"
        rm -rf "$DEST_DIR"
        echo "Done."
        exit 0
        ;;
    --verify)
        missing=0
        for lib in "${LIBS[@]}"; do
            if [[ ! -f "$DEST_DIR/$lib" ]]; then
                echo "MISSING: $lib"
                missing=$((missing + 1))
            else
                echo "OK:      $lib"
            fi
        done
        if [[ $missing -gt 0 ]]; then
            echo "$missing library(ies) missing. Run without --verify to fetch."
            exit 1
        fi
        echo "All ${#LIBS[@]} libraries present."
        exit 0
        ;;
    "")
        ;;
    *)
        echo "Usage: $0 [--verify|--clean]" >&2
        exit 1
        ;;
esac

mkdir -p "$DEST_DIR"

fetched=0
skipped=0
failed=0

for lib in "${LIBS[@]}"; do
    dest="$DEST_DIR/$lib"

    if [[ -f "$dest" ]]; then
        skipped=$((skipped + 1))
        continue
    fi

    echo -n "Fetching $lib... "

    # Try primary source, then fallback.
    if curl -fsSL "$SOURCE_PRIMARY/$lib" -o "$dest" 2>/dev/null; then
        echo "ok (primary)"
        fetched=$((fetched + 1))
    elif [[ -n "$SOURCE_FALLBACK" ]] && curl -fsSL "$SOURCE_FALLBACK/$lib" -o "$dest" 2>/dev/null; then
        echo "ok (fallback)"
        fetched=$((fetched + 1))
    else
        echo "FAILED"
        rm -f "$dest"
        failed=$((failed + 1))
    fi
done

echo ""
echo "Fetched: $fetched  Skipped (already present): $skipped  Failed: $failed"
echo "Libraries in: $DEST_DIR"

if [[ $failed -gt 0 ]]; then
    echo "Some libraries could not be fetched. FairPlay decryption will not work." >&2
    exit 1
fi

# ── Build Android stub .so files ────────────────────────────────────────
# Apple's libraries link against libandroid.so, libOpenSLES.so and libdl.so
# but never call into them. These empty stubs satisfy the linker.
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
STUBS_DIR="$SCRIPT_DIR/../drm/stubs"

build_stubs() {
    local cc="${CC:-gcc}"
    local changed=0

    for stub in libandroid.so libOpenSLES.so; do
        if [[ ! -f "$DEST_DIR/$stub" ]]; then
            "$cc" -shared -x c -o "$DEST_DIR/$stub" "$STUBS_DIR/empty_stub.c" 2>/dev/null
            echo "Built stub: $stub"
            changed=$((changed + 1))
        fi
    done

    if [[ ! -f "$DEST_DIR/libdl.so" ]]; then
        "$cc" -shared -x c -Wl,--version-script="$STUBS_DIR/libdl.map" \
            -o "$DEST_DIR/libdl.so" "$STUBS_DIR/empty_stub.c" 2>/dev/null
        echo "Built stub: libdl.so (with LIBC version node)"
        changed=$((changed + 1))
    fi

    if [[ $changed -eq 0 ]]; then
        echo "Stubs already present."
    fi
}

if [[ -d "$STUBS_DIR" ]]; then
    echo ""
    echo "Building Android stub libraries..."
    build_stubs
fi
