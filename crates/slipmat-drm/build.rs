// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Build script for slipmat-drm: compiles the C/C++ DRM stack.
//!
//! The stack is compiled as a static library from the vendored sources
//! in `drm/`. When the libhybris-core.so blob is present in
//! `drm/embedded_blobs/`, it is embedded into the binary via an
//! assembly shim; without it the DRM backend fails at runtime.

fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets this");
    let workspace = std::path::Path::new(&manifest)
        .ancestors()
        .nth(2)
        .expect("crates/<name>/ is two levels below the workspace root");
    let drm_dir = workspace.join("drm");
    let native_dir = drm_dir.join("native");
    let blobs_dir = drm_dir.join("embedded_blobs");

    // ── Rerun triggers ─────────────────────────────────────────────────
    for dir in [&drm_dir, &native_dir] {
        println!("cargo::rerun-if-changed={}", dir.display());
    }
    println!(
        "cargo::rerun-if-changed={}",
        blobs_dir.join("libhybris-core.so").display()
    );

    // ── Generate the blob embedding assembly ───────────────────────────
    let blob_path = blobs_dir.join("libhybris-core.so");
    let asm_path = blobs_dir.join("libhybris-core.so.S");

    if blob_path.exists() {
        let blob_display = blob_path.display();
        let asm_content = format!(
            r#"/* Auto-generated — do not edit. */
    .section .rodata,"a",@progbits
    .global libhybris_core_so_data
    .global libhybris_core_so_size
    .balign 16
libhybris_core_so_data:
    .incbin "{blob_display}"
libhybris_core_so_data_end:
    .balign 8
libhybris_core_so_size:
    .quad libhybris_core_so_data_end - libhybris_core_so_data
"#
        );
        std::fs::write(&asm_path, asm_content).expect("failed to write blob .S");
    } else {
        // No blob: provide zero-length symbols so the build succeeds
        // but the loader fails at runtime.
        let asm_content = r#"/* No blob — DRM init will fail at runtime. */
    .section .rodata,"a",@progbits
    .global libhybris_core_so_data
    .global libhybris_core_so_size
    .balign 16
libhybris_core_so_data:
libhybris_core_so_data_end:
    .balign 8
libhybris_core_so_size:
    .quad 0
"#;
        std::fs::write(&asm_path, asm_content).expect("failed to write blob .S");
        println!(
            "cargo::warning=libhybris-core.so not found at {}; DRM will not work at runtime. \
             Run scripts/fetch-hybris-blobs.sh first.",
            blob_path.display()
        );
    }

    // ── C sources ──────────────────────────────────────────────────────
    cc::Build::new()
        .file(drm_dir.join("drm_bridge.c"))
        .file(drm_dir.join("drm_hybris.c"))
        .file(drm_dir.join("embedded_loader.c"))
        .file(native_dir.join("drm_lib.c"))
        .file(native_dir.join("hybris_stubs.c"))
        .file(native_dir.join("main.c"))
        .file(native_dir.join("android_shim.c"))
        .file(native_dir.join("cJSON.c"))
        .file(native_dir.join("cmdline.c"))
        .include(&drm_dir)
        .include(&native_dir)
        .define("_GNU_SOURCE", None)
        .define("DRM_LIB_BUILD", None)
        // hybris_stubs.c uses android_dlopen etc. which are mapped to the
        // embedded loader's aml_ prefixed functions via android_shim.c.
        .define("android_dlopen", "aml_android_dlopen")
        .define("android_dlsym", "aml_android_dlsym")
        .define("android_dlerror", "aml_android_dlerror")
        .define(
            "android_update_LD_LIBRARY_PATH",
            "aml_android_update_LD_LIBRARY_PATH",
        )
        .warnings(false)
        .compile("drm_c");

    // ── C++ sources ────────────────────────────────────────────────────
    cc::Build::new()
        .cpp(true)
        .file(native_dir.join("guard.cpp"))
        .file(native_dir.join("main.cpp"))
        .include(&drm_dir)
        .include(&native_dir)
        .define("DRM_LIB_BUILD", None)
        .warnings(true)
        .flag_if_supported("-Wno-unused-parameter")
        .flag_if_supported("-std=c++17")
        .compile("drm_cpp");

    // ── Embedded blob assembly ─────────────────────────────────────────
    cc::Build::new().file(&asm_path).compile("drm_blob");

    // ── System libraries ───────────────────────────────────────────────
    println!("cargo::rustc-link-lib=dl");
    println!("cargo::rustc-link-lib=pthread");
    println!("cargo::rustc-link-lib=stdc++");
}
