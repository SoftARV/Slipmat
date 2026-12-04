#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Miguel Rincon
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Download libhybris-core.so and q.so (the hybris linker) from
# Kapple_Music's Git LFS. These are the two binary blobs required
# for the embedded hybris loader.
#
# Usage:
#   scripts/fetch-hybris-blobs.sh [--verify] [--clean]

set -euo pipefail

HYBRIS_CORE_SHA256="908b2b98134ef87ba68d083003a15caf5e05235ff4ab8df9c1e3a25bd2f770b6"
HYBRIS_CORE_SIZE=383296
Q_SO_SHA256="$(sha256sum /dev/null | cut -d' ' -f1)"  # placeholder; set after first verified download

REPO="Kapy2003/Kapple_Music"
BRANCH="main"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
WORKSPACE="$(cd "$SCRIPT_DIR/.." && pwd)"

BLOB_DIR="${WORKSPACE}/drm/embedded_blobs"
LINKER_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/slipmat/drm/hybris-linker"

verify_file() {
    local file="$1" expected_sha="$2"
    if [ ! -f "$file" ]; then return 1; fi
    local actual
    actual="$(sha256sum "$file" | cut -d' ' -f1)"
    [ "$actual" = "$expected_sha" ]
}

fetch_lfs_blob() {
    local path="$1" dest="$2"
    local url="https://github.com/${REPO}/raw/${BRANCH}/${path}"
    echo "  Downloading ${path}..."
    mkdir -p "$(dirname "$dest")"
    curl -sL -o "$dest" "$url"
}

main() {
    local mode="${1:-fetch}"

    if [ "$mode" = "--clean" ]; then
        echo "Cleaning hybris blobs..."
        rm -f "${BLOB_DIR}/libhybris-core.so"
        rm -rf "${LINKER_DIR}"
        echo "Done."
        exit 0
    fi

    echo "Fetching hybris binary blobs..."

    # libhybris-core.so → drm/embedded_blobs/ (embedded into the binary)
    if [ ! -f "${BLOB_DIR}/libhybris-core.so" ] || ! verify_file "${BLOB_DIR}/libhybris-core.so" "$HYBRIS_CORE_SHA256"; then
        fetch_lfs_blob "drm/libhybris-core.so" "${BLOB_DIR}/libhybris-core.so"
        local actual_size
        actual_size="$(stat -c%s "${BLOB_DIR}/libhybris-core.so" 2>/dev/null || stat -f%z "${BLOB_DIR}/libhybris-core.so")"
        if [ "$actual_size" -lt 10000 ]; then
            echo "ERROR: libhybris-core.so is too small (${actual_size} bytes) — LFS fetch may have failed"
            rm -f "${BLOB_DIR}/libhybris-core.so"
            exit 1
        fi
        echo "  libhybris-core.so: ${actual_size} bytes"
    else
        echo "  libhybris-core.so: already present and verified"
    fi

    # q.so → hybris-linker dir (loaded at runtime)
    if [ ! -f "${LINKER_DIR}/q.so" ]; then
        fetch_lfs_blob "drm/hybris-linker/q.so" "${LINKER_DIR}/q.so"
        local actual_size
        actual_size="$(stat -c%s "${LINKER_DIR}/q.so" 2>/dev/null || stat -f%z "${LINKER_DIR}/q.so")"
        if [ "$actual_size" -lt 10000 ]; then
            echo "ERROR: q.so is too small (${actual_size} bytes) — LFS fetch may have failed"
            rm -f "${LINKER_DIR}/q.so"
            exit 1
        fi
        echo "  q.so: ${actual_size} bytes"
    else
        echo "  q.so: already present"
    fi

    echo "Done. Blobs ready."

    if [ "$mode" = "--verify" ]; then
        echo "Verifying..."
        file "${BLOB_DIR}/libhybris-core.so"
        file "${LINKER_DIR}/q.so"
    fi
}

main "$@"
