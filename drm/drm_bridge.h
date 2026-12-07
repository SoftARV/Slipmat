/* SPDX-FileCopyrightText: 2026 Miguel Rincon */
/* SPDX-License-Identifier: GPL-3.0-or-later */

/*
 * FairPlay DRM bridge — the contract between Rust and Apple's Android
 * FairPlay libraries, loaded via libhybris.
 *
 * This header defines the C API that slipmat-drm's FFI binds to. The
 * implementation (drm_bridge.c) loads Apple's Android libraries through
 * an embedded hybris linker and exposes init / authenticate / decrypt.
 *
 * Reference: Kapy2003/Kapple_Music drm/drm_hybris.c
 */

#ifndef SLIPMAT_DRM_BRIDGE_H
#define SLIPMAT_DRM_BRIDGE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Error codes. */
#define DRM_OK                  0
#define DRM_ERR_INIT           -1
#define DRM_ERR_LOAD           -2
#define DRM_ERR_AUTH           -3
#define DRM_ERR_KEY            -4
#define DRM_ERR_DECRYPT        -5
#define DRM_ERR_STALE_CONTEXT  -6
#define DRM_ERR_RECOVERY       -7
#define DRM_ERR_NOT_READY      -8

/*
 * Authentication callback. Called by the FairPlay backend when it needs
 * a 2FA code or other interactive input. `prompt` describes what is needed;
 * the callback writes the reply into `reply_buf` (NUL-terminated, at most
 * `reply_size - 1` characters) and returns 0 on success, nonzero to abort.
 */
typedef int (*drm_auth_cb_t)(const char *prompt, char *reply_buf,
                             size_t reply_size, void *user_data);

/*
 * State callback. Called when the backend's state changes (e.g. logged in,
 * FairPlay ready, error). `state` is a JSON string; `user_data` is opaque.
 */
typedef void (*drm_state_cb_t)(const char *state, void *user_data);

/*
 * Initialise the hybris backend: set up the embedded linker, load the
 * Android rootfs from `lib64_dir`, and resolve the FairPlay symbols.
 *
 * `lib64_dir` is the path to rootfs/system/lib64 (the fetched libraries).
 *
 * Returns DRM_OK on success.
 */
int drm_backend_init(const char *lib64_dir);

/*
 * Authenticate with Apple's FairPlay backend.
 *
 * `device_info` is the Android device string (see Kapple_Music's format).
 * `username` and `password` are the Apple ID credentials.
 * `auth_cb` is called if 2FA is needed; may be NULL to fail on 2FA.
 * `state_cb` is called on state changes; may be NULL.
 *
 * Returns DRM_OK on success.
 */
int drm_authenticate(const char *device_info,
                     const char *username, const char *password,
                     drm_auth_cb_t auth_cb, void *auth_ud,
                     drm_state_cb_t state_cb, void *state_ud);

/*
 * Open a key/decryption context for a track.
 *
 * `adam_id` is the track's Adam ID (catalog ID as a string).
 * `key_uri` is the skd:// URI from the HLS manifest's #EXT-X-KEY tag.
 * `epoch` receives the key epoch — pass it to drm_decrypt. A mismatch
 * means the context was rotated and must be reopened.
 *
 * Returns an opaque context pointer, or NULL on failure.
 */
void *drm_open_key_context(const char *adam_id, const char *key_uri,
                           uint32_t *epoch);

/*
 * Decrypt data in place using an open key context.
 *
 * `ctx` and `epoch` are from drm_open_key_context.
 * `data` is the encrypted buffer; `len` is its length in bytes. The data
 * is decrypted in place. `len` is rounded down to whole 16-byte blocks.
 *
 * Returns DRM_OK, DRM_ERR_STALE_CONTEXT (reopen the context), or another
 * error code.
 */
int drm_decrypt(void *ctx, uint32_t epoch, uint8_t *data, uint32_t len);

/*
 * Close a key context opened by drm_open_key_context.
 */
void drm_close_key_context(void *ctx);

/*
 * Shut down the backend and release all resources.
 */
void drm_shutdown(void);

/*
 * Return a human-readable description of the last error, or NULL.
 * The returned string is valid until the next drm_* call.
 */
const char *drm_last_error(void);

/*
 * Return nonzero if the backend is initialised and authenticated.
 */
int drm_is_ready(void);

/*
 * Get the HLS m3u8 URL for a track (by Adam ID) through the playback
 * lease manager. Returns a malloc'd string the caller must free, or
 * NULL on failure.
 */
char *drm_get_m3u8(unsigned long adam_id);

/*
 * Ask Apple for a new playback lease and rebuild the key contexts.
 * Returns 0 on success.
 */
int drm_renew_lease(void);

/*
 * Get the authenticated account info as JSON:
 *   {"storefront_id":"…","dev_token":"…","music_token":"…"}
 * Returns a malloc'd string the caller must free, or NULL on failure.
 */
char *drm_get_account(void);

#ifdef __cplusplus
}
#endif

#endif /* SLIPMAT_DRM_BRIDGE_H */
