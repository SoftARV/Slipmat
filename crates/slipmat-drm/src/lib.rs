// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! FairPlay DRM bridge for Slipmat.
//!
//! Safe Rust wrappers around the C DRM bridge (`drm/drm_bridge.h`), which
//! loads Apple's Android FairPlay libraries through an embedded hybris
//! linker. The bridge handles:
//!
//! - Initialisation (loading the Android libraries)
//! - Authentication (Apple ID + optional 2FA)
//! - Per-track key context management
//! - CBCS decryption of HLS audio segments
//!
//! All operations are thread-safe (the C layer serialises on a mutex).

pub mod audio;
pub mod ffi;
mod fmp4;
pub mod hls;
pub mod pipeline;

use std::ffi::CString;
use std::path::Path;

use anyhow::{Context, Result, anyhow};

/// Account info returned by the DRM backend after authentication.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct AccountInfo {
    pub storefront_id: String,
    pub dev_token: String,
    pub music_token: String,
}

/// A synchronous callback for interactive authentication prompts (e.g. 2FA).
///
/// Receives the prompt type (e.g. "2fa") and returns the user's reply,
/// or `None` to cancel.
pub type AuthPromptFn = Box<dyn Fn(&str) -> Option<String> + Send>;

#[derive(Debug, thiserror::Error)]
pub enum DrmError {
    #[error("DRM backend not initialised")]
    NotReady,
    #[error("DRM initialisation failed: {0}")]
    Init(String),
    #[error("library loading failed: {0}")]
    Load(String),
    #[error("authentication failed: {0}")]
    Auth(String),
    #[error("key context failed: {0}")]
    Key(String),
    #[error("decryption failed: {0}")]
    Decrypt(String),
    #[error("stale key context — reopen it")]
    StaleContext,
    #[error("FairPlay recovery in progress")]
    Recovery,
}

/// A handle to the FairPlay DRM backend.
///
/// There is one backend per process. `init` must be called before anything
/// else; `authenticate` before any decryption. The backend is shut down
/// when this handle is dropped.
pub struct DrmBackend {
    _private: (),
}

// The C layer serialises all operations on a mutex.
unsafe impl Send for DrmBackend {}
unsafe impl Sync for DrmBackend {}

impl DrmBackend {
    /// Initialise the DRM backend by loading the FairPlay libraries.
    ///
    /// `lib64_dir` is the path to the directory containing the Android
    /// `.so` files (typically `~/.config/slipmat/drm/rootfs/system/lib64`).
    pub fn init(lib64_dir: &Path) -> Result<Self> {
        let dir = CString::new(lib64_dir.to_str().context("lib64_dir is not valid UTF-8")?)?;

        let rc = unsafe { ffi::drm_backend_init(dir.as_ptr()) };
        if rc != ffi::DRM_OK {
            let detail = last_error().unwrap_or_default();
            return Err(anyhow!(DrmError::Init(detail)));
        }

        tracing::info!(path = %lib64_dir.display(), "DRM backend initialised");
        Ok(Self { _private: () })
    }

    /// Authenticate with Apple's FairPlay backend.
    ///
    /// `device_info` is the Android device identification string.
    /// `username` and `password` are Apple ID credentials.
    /// `auth_cb` is called when Apple requests a 2FA code — it receives
    /// the prompt type (e.g. "2fa") and must return the user's reply,
    /// or `None` to cancel.
    pub fn authenticate(
        &self,
        device_info: &str,
        username: &str,
        password: &str,
        auth_cb: Option<AuthPromptFn>,
    ) -> Result<()> {
        let dev = CString::new(device_info)?;
        let user = CString::new(username)?;
        let pass = CString::new(password)?;

        // The C callback is synchronous and blocking: it is called on the
        // thread that runs hybris_fairplay_init. We store the Rust closure
        // in a Box and pass a pointer to it as user_data.
        struct CallbackState {
            cb: AuthPromptFn,
        }

        unsafe extern "C" fn auth_trampoline(
            prompt: *const std::os::raw::c_char,
            reply_buf: *mut std::os::raw::c_char,
            reply_size: usize,
            user_data: *mut std::ffi::c_void,
        ) -> i32 {
            if user_data.is_null() || reply_buf.is_null() || reply_size == 0 {
                return -1;
            }
            let state = unsafe { &*(user_data as *const CallbackState) };
            let prompt_str = if prompt.is_null() {
                ""
            } else {
                unsafe { std::ffi::CStr::from_ptr(prompt) }
                    .to_str()
                    .unwrap_or("")
            };

            match (state.cb)(prompt_str) {
                Some(reply) => {
                    let bytes = reply.as_bytes();
                    let copy_len = bytes.len().min(reply_size - 1);
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            bytes.as_ptr(),
                            reply_buf as *mut u8,
                            copy_len,
                        );
                        *reply_buf.add(copy_len) = 0;
                    }
                    0
                }
                None => -1,
            }
        }

        let (cb_fn, cb_ptr): (ffi::AuthCallback, *mut std::ffi::c_void) = match auth_cb {
            Some(cb) => {
                let state = Box::new(CallbackState { cb });
                let ptr = Box::into_raw(state) as *mut std::ffi::c_void;
                (Some(auth_trampoline), ptr)
            }
            None => (None, std::ptr::null_mut()),
        };

        let rc = unsafe {
            ffi::drm_authenticate(
                dev.as_ptr(),
                user.as_ptr(),
                pass.as_ptr(),
                cb_fn,
                cb_ptr,
                None,
                std::ptr::null_mut(),
            )
        };

        // Reclaim the callback state if we allocated one.
        if !cb_ptr.is_null() {
            let _ = unsafe { Box::from_raw(cb_ptr as *mut CallbackState) };
        }

        if rc != ffi::DRM_OK {
            let detail = last_error().unwrap_or_default();
            return Err(anyhow!(DrmError::Auth(detail)));
        }

        tracing::info!("DRM authentication succeeded");
        Ok(())
    }

    /// Sign in from the session Apple's library kept on disk last time,
    /// asking nobody: no password, and no 2FA prompt to answer. Fails when
    /// there is no session yet, or it has expired.
    pub fn resume(&self, device_info: &str) -> Result<()> {
        let dev = CString::new(device_info)?;
        // Null credentials are what tells the library to use its own session.
        let rc = unsafe {
            ffi::drm_authenticate(
                dev.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                None,
                std::ptr::null_mut(),
                None,
                std::ptr::null_mut(),
            )
        };
        if rc != ffi::DRM_OK {
            let detail = last_error().unwrap_or_default();
            return Err(anyhow!(DrmError::Auth(detail)));
        }
        tracing::info!("DRM session resumed without a password");
        Ok(())
    }

    /// Open a decryption context for a track.
    ///
    /// `adam_id` is the track's catalog ID. `key_uri` is the `skd://` URI
    /// from the HLS manifest's `#EXT-X-KEY` tag.
    pub fn open_key_context(&self, adam_id: &str, key_uri: &str) -> Result<KeyContext> {
        let adam = CString::new(adam_id)?;
        let uri = CString::new(key_uri)?;
        let mut epoch: u32 = 0;

        let ctx = unsafe { ffi::drm_open_key_context(adam.as_ptr(), uri.as_ptr(), &mut epoch) };

        if ctx.is_null() {
            let detail = last_error().unwrap_or_default();
            return Err(anyhow!(DrmError::Key(detail)));
        }

        Ok(KeyContext { ctx, epoch })
    }

    /// Whether the backend is initialised and authenticated.
    pub fn is_ready(&self) -> bool {
        unsafe { ffi::drm_is_ready() != 0 }
    }

    /// Ask Apple for a new playback lease. Blocks on a round trip.
    pub fn renew_lease(&self) -> Result<()> {
        if unsafe { ffi::drm_renew_lease() } != 0 {
            let detail = last_error().unwrap_or_default();
            return Err(anyhow::anyhow!(
                "renewing the playback lease failed: {detail}"
            ));
        }
        Ok(())
    }

    /// Get the HLS m3u8 URL for a track by its Adam ID.
    pub fn get_m3u8(&self, adam_id: u64) -> Result<String> {
        let ptr = unsafe { ffi::drm_get_m3u8(adam_id as std::os::raw::c_ulong) };
        if ptr.is_null() {
            let detail = last_error().unwrap_or_default();
            return Err(anyhow::anyhow!("get_m3u8 failed: {detail}"));
        }
        let s = unsafe { std::ffi::CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned();
        unsafe { libc::free(ptr as *mut std::ffi::c_void) };
        Ok(s)
    }

    /// Get the authenticated account info (storefront, dev token, music token).
    pub fn get_account(&self) -> Result<AccountInfo> {
        let ptr = unsafe { ffi::drm_get_account() };
        if ptr.is_null() {
            let detail = last_error().unwrap_or_default();
            return Err(anyhow::anyhow!("get_account failed: {detail}"));
        }
        let s = unsafe { std::ffi::CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned();
        unsafe { libc::free(ptr as *mut std::ffi::c_void) };
        let info: AccountInfo = serde_json::from_str(&s)?;
        Ok(info)
    }
}

impl Drop for DrmBackend {
    fn drop(&mut self) {
        tracing::info!("shutting down DRM backend");
        unsafe { ffi::drm_shutdown() };
    }
}

/// A per-track decryption context. Decrypt CBCS data with `decrypt()`.
///
/// Dropped when the track changes or when no longer needed.
pub struct KeyContext {
    ctx: *mut std::ffi::c_void,
    epoch: u32,
}

// The C layer serialises on a mutex, so this is safe across threads.
unsafe impl Send for KeyContext {}
unsafe impl Sync for KeyContext {}

impl KeyContext {
    /// Decrypt `data` in place. The length is rounded down to whole
    /// 16-byte AES blocks.
    pub fn decrypt(&self, data: &mut [u8]) -> Result<()> {
        let len = data.len().min(u32::MAX as usize) as u32;
        let rc = unsafe { ffi::drm_decrypt(self.ctx, self.epoch, data.as_mut_ptr(), len) };

        match rc {
            ffi::DRM_OK => Ok(()),
            ffi::DRM_ERR_STALE_CONTEXT => Err(anyhow!(DrmError::StaleContext)),
            _ => {
                let detail = last_error().unwrap_or_default();
                Err(anyhow!(DrmError::Decrypt(detail)))
            }
        }
    }
}

impl Drop for KeyContext {
    fn drop(&mut self) {
        unsafe { ffi::drm_close_key_context(self.ctx) };
    }
}

fn last_error() -> Option<String> {
    let ptr = unsafe { ffi::drm_last_error() };
    if ptr.is_null() {
        None
    } else {
        Some(
            unsafe { std::ffi::CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned(),
        )
    }
}
