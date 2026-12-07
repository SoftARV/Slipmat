// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Raw FFI bindings to `drm/drm_bridge.h`.
//!
//! Do not use these directly — the safe wrappers in `lib.rs` handle
//! CString conversion, error mapping and lifetime management.

#![allow(non_upper_case_globals, dead_code)]

use std::ffi::c_void;
use std::os::raw::c_char;

pub const DRM_OK: i32 = 0;
pub const DRM_ERR_INIT: i32 = -1;
pub const DRM_ERR_LOAD: i32 = -2;
pub const DRM_ERR_AUTH: i32 = -3;
pub const DRM_ERR_KEY: i32 = -4;
pub const DRM_ERR_DECRYPT: i32 = -5;
pub const DRM_ERR_STALE_CONTEXT: i32 = -6;
pub const DRM_ERR_RECOVERY: i32 = -7;
pub const DRM_ERR_NOT_READY: i32 = -8;

pub type AuthCallback = Option<
    unsafe extern "C" fn(
        prompt: *const c_char,
        reply_buf: *mut c_char,
        reply_size: usize,
        user_data: *mut c_void,
    ) -> i32,
>;

pub type StateCallback = Option<unsafe extern "C" fn(state: *const c_char, user_data: *mut c_void)>;

unsafe extern "C" {
    pub fn drm_backend_init(lib64_dir: *const c_char) -> i32;

    pub fn drm_authenticate(
        device_info: *const c_char,
        username: *const c_char,
        password: *const c_char,
        auth_cb: AuthCallback,
        auth_ud: *mut c_void,
        state_cb: StateCallback,
        state_ud: *mut c_void,
    ) -> i32;

    pub fn drm_open_key_context(
        adam_id: *const c_char,
        key_uri: *const c_char,
        epoch: *mut u32,
    ) -> *mut c_void;

    pub fn drm_decrypt(ctx: *mut c_void, epoch: u32, data: *mut u8, len: u32) -> i32;

    pub fn drm_close_key_context(ctx: *mut c_void);

    pub fn drm_shutdown();

    pub fn drm_last_error() -> *const c_char;

    pub fn drm_is_ready() -> i32;

    pub fn drm_get_m3u8(adam_id: std::os::raw::c_ulong) -> *mut c_char;
    pub fn drm_renew_lease() -> i32;

    pub fn drm_get_account() -> *mut c_char;
}
