/* SPDX-FileCopyrightText: 2026 Miguel Rincon */
/* SPDX-License-Identifier: GPL-3.0-or-later */

/*
 * FairPlay DRM bridge implementation.
 *
 * Loads Apple's Android FairPlay libraries through an embedded hybris
 * linker and exposes the init / authenticate / decrypt API defined in
 * drm_bridge.h.
 *
 * Architecture (referencing Kapple_Music's drm/drm_hybris.c):
 *
 * 1. embedded_loader_init() sets up the in-memory hybris linker that can
 *    load Android .so files on a Linux host.
 *
 * 2. The three core libraries are loaded in order:
 *    - libCoreFP.so       (FairPlay core)
 *    - libstoreservicescore.so  (Apple store services)
 *    - libandroidappmusic.so    (Android Apple Music, holds the decrypt symbol)
 *
 * 3. The wrapper's native API (drm_lib_*) handles authentication and
 *    key context management; drm_lib_decrypt does the actual CBCS
 *    decryption through the loaded FairPlay code.
 *
 * This file is a skeleton. The actual hybris loading and native wrapper
 * integration require the vendored native/ directory from the wrapper
 * project — see docs/fairplay-setup.md for build instructions.
 */

#include "drm_bridge.h"

#include <pthread.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* ---------------------------------------------------------------------------
 * State
 * --------------------------------------------------------------------------- */

static pthread_mutex_t g_mutex = PTHREAD_MUTEX_INITIALIZER;
static int g_initialised = 0;
static int g_authenticated = 0;
static uint32_t g_decrypt_epoch = 0;
static char g_last_error[512] = {0};

static void set_error(const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(g_last_error, sizeof(g_last_error), fmt, ap);
    va_end(ap);
}

/* ---------------------------------------------------------------------------
 * Forward declarations for the native wrapper (drm_lib_*)
 *
 * These are resolved at link time from the vendored native/ library.
 * When building without the native wrapper, the stubs below provide
 * a graceful "not available" response.
 * --------------------------------------------------------------------------- */

/* Weak symbols: if the native wrapper is not linked, these resolve to NULL
 * and the stub implementations below take over. */
#pragma weak drm_lib_init
#pragma weak drm_lib_authenticate
#pragma weak drm_lib_open_kd_ctx
#pragma weak drm_lib_decrypt
#pragma weak drm_lib_close_kd_ctx
#pragma weak drm_lib_shutdown
#pragma weak drm_lib_is_recovery_active

extern int drm_lib_init(const char *base_dir, const char *device_info,
                        const char *lib64_dir);
extern int drm_lib_authenticate(const char *username, const char *password,
                                drm_auth_cb_t auth_cb, void *auth_ud);
extern void *drm_lib_open_kd_ctx(const char *adam_id, const char *uri,
                                 unsigned *epoch);
extern int drm_lib_decrypt(void *ctx, uint8_t *data, uint32_t len);
extern void drm_lib_close_kd_ctx(void *ctx);
extern void drm_lib_shutdown(void);
extern int drm_lib_is_recovery_active(void);

/* ---------------------------------------------------------------------------
 * Hybris loader (embedded)
 *
 * On Linux, the hybris linker is loaded from a memfd. This avoids a
 * system-wide libhybris installation and keeps the dependency self-contained.
 * --------------------------------------------------------------------------- */

#pragma weak embedded_loader_init
extern int embedded_loader_init(void);

#pragma weak hybris_dlopen
#pragma weak hybris_dlsym
extern void *hybris_dlopen(const char *path, int flags);
extern void *hybris_dlsym(void *handle, const char *symbol);

/* ---------------------------------------------------------------------------
 * Public API
 * --------------------------------------------------------------------------- */

int drm_backend_init(const char *lib64_dir) {
    pthread_mutex_lock(&g_mutex);

    if (g_initialised) {
        pthread_mutex_unlock(&g_mutex);
        return DRM_OK;
    }

    if (!lib64_dir || !lib64_dir[0]) {
        set_error("lib64_dir is required");
        pthread_mutex_unlock(&g_mutex);
        return DRM_ERR_INIT;
    }

    /* Step 1: initialise the embedded hybris linker. */
    if (embedded_loader_init) {
        int rc = embedded_loader_init();
        if (rc != 0) {
            set_error("embedded_loader_init failed: %d", rc);
            pthread_mutex_unlock(&g_mutex);
            return DRM_ERR_INIT;
        }
    } else {
        set_error("embedded loader not available (native wrapper not linked)");
        pthread_mutex_unlock(&g_mutex);
        return DRM_ERR_INIT;
    }

    /* Step 2: load the core FairPlay libraries in order.
     * The order matters: libCoreFP depends on libCoreFoundation and others,
     * libandroidappmusic depends on everything. */
    const char *load_order[] = {
        "libCoreFP.so",
        "libstoreservicescore.so",
        "libandroidappmusic.so",
        NULL
    };

    if (hybris_dlopen) {
        for (int i = 0; load_order[i]; i++) {
            char path[1024];
            snprintf(path, sizeof(path), "%s/%s", lib64_dir, load_order[i]);
            void *handle = hybris_dlopen(path, 1 /* RTLD_LAZY */);
            if (!handle) {
                set_error("failed to load %s", load_order[i]);
                pthread_mutex_unlock(&g_mutex);
                return DRM_ERR_LOAD;
            }
        }
    }

    g_initialised = 1;
    pthread_mutex_unlock(&g_mutex);
    return DRM_OK;
}

int drm_authenticate(const char *device_info,
                     const char *username, const char *password,
                     drm_auth_cb_t auth_cb, void *auth_ud,
                     drm_state_cb_t state_cb, void *state_ud) {
    (void)state_cb;
    (void)state_ud;

    pthread_mutex_lock(&g_mutex);

    if (!g_initialised) {
        set_error("backend not initialised");
        pthread_mutex_unlock(&g_mutex);
        return DRM_ERR_NOT_READY;
    }

    if (!drm_lib_authenticate) {
        set_error("native wrapper not linked — cannot authenticate");
        pthread_mutex_unlock(&g_mutex);
        return DRM_ERR_AUTH;
    }

    int rc = drm_lib_authenticate(username, password, auth_cb, auth_ud);
    if (rc != 0) {
        set_error("authentication failed: %d", rc);
        pthread_mutex_unlock(&g_mutex);
        return DRM_ERR_AUTH;
    }

    g_authenticated = 1;
    pthread_mutex_unlock(&g_mutex);
    return DRM_OK;
}

void *drm_open_key_context(const char *adam_id, const char *key_uri,
                           uint32_t *epoch) {
    pthread_mutex_lock(&g_mutex);

    if (!g_initialised || !g_authenticated) {
        set_error("backend not ready");
        pthread_mutex_unlock(&g_mutex);
        return NULL;
    }

    if (drm_lib_is_recovery_active && drm_lib_is_recovery_active()) {
        set_error("FairPlay recovery in progress");
        pthread_mutex_unlock(&g_mutex);
        return NULL;
    }

    if (!drm_lib_open_kd_ctx) {
        set_error("native wrapper not linked — cannot open key context");
        pthread_mutex_unlock(&g_mutex);
        return NULL;
    }

    unsigned ep = 0;
    void *ctx = drm_lib_open_kd_ctx(adam_id, key_uri, &ep);
    if (!ctx) {
        set_error("failed to open key context for %s", adam_id);
        pthread_mutex_unlock(&g_mutex);
        return NULL;
    }

    if (epoch) *epoch = (uint32_t)ep;
    g_decrypt_epoch = (uint32_t)ep;

    pthread_mutex_unlock(&g_mutex);
    return ctx;
}

int drm_decrypt(void *ctx, uint32_t epoch, uint8_t *data, uint32_t len) {
    pthread_mutex_lock(&g_mutex);

    if (!ctx || !data) {
        set_error("null context or data");
        pthread_mutex_unlock(&g_mutex);
        return DRM_ERR_DECRYPT;
    }

    /* Round down to whole 16-byte AES blocks. */
    uint32_t whole = len & ~(uint32_t)15;
    if (whole == 0) {
        pthread_mutex_unlock(&g_mutex);
        return DRM_OK;
    }

    if (epoch != g_decrypt_epoch) {
        set_error("stale key epoch: got %u, current %u", epoch, g_decrypt_epoch);
        pthread_mutex_unlock(&g_mutex);
        return DRM_ERR_STALE_CONTEXT;
    }

    if (!drm_lib_decrypt) {
        set_error("native wrapper not linked — cannot decrypt");
        pthread_mutex_unlock(&g_mutex);
        return DRM_ERR_DECRYPT;
    }

    int rc = drm_lib_decrypt(ctx, data, whole);
    pthread_mutex_unlock(&g_mutex);

    if (rc != 0) {
        set_error("drm_lib_decrypt failed: %d", rc);
        return DRM_ERR_DECRYPT;
    }
    return DRM_OK;
}

void drm_close_key_context(void *ctx) {
    if (!ctx) return;
    pthread_mutex_lock(&g_mutex);
    if (drm_lib_close_kd_ctx) {
        drm_lib_close_kd_ctx(ctx);
    }
    pthread_mutex_unlock(&g_mutex);
}

void drm_shutdown(void) {
    pthread_mutex_lock(&g_mutex);
    if (drm_lib_shutdown) {
        drm_lib_shutdown();
    }
    g_initialised = 0;
    g_authenticated = 0;
    pthread_mutex_unlock(&g_mutex);
}

const char *drm_last_error(void) {
    return g_last_error[0] ? g_last_error : NULL;
}

int drm_is_ready(void) {
    return g_initialised && g_authenticated;
}
