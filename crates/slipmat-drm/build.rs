// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Build script for slipmat-drm: compiles the C DRM bridge.
//!
//! The bridge is compiled as a static library. When the native wrapper
//! (the vendored FairPlay loader from the wrapper project) is present,
//! it is linked in and the weak symbols in drm_bridge.c resolve to the
//! real implementations. Without it, the weak symbols remain NULL and
//! every DRM call returns a "not available" error at runtime.

fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets this");
    let drm_dir = std::path::Path::new(&manifest)
        .ancestors()
        .nth(2)
        .expect("crates/<name>/ is two levels below the workspace root")
        .join("drm");

    println!("cargo::rerun-if-changed={}", drm_dir.join("drm_bridge.c").display());
    println!("cargo::rerun-if-changed={}", drm_dir.join("drm_bridge.h").display());

    cc::Build::new()
        .file(drm_dir.join("drm_bridge.c"))
        .include(&drm_dir)
        .warnings(true)
        .extra_warnings(true)
        .flag_if_supported("-Wno-unused-parameter")
        .compile("drm_bridge");
}
