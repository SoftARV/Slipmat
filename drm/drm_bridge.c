/* SPDX-FileCopyrightText: 2026 Miguel Rincon */
/* SPDX-License-Identifier: GPL-3.0-or-later */

/*
 * FairPlay DRM bridge — the contract between Rust and Apple's Android
 * FairPlay libraries, loaded via libhybris.
 *
 * Calls through to drm_hybris.h, which loads the Android libraries via
 * the embedded hybris linker and delegates init/auth to drm_lib (native/).
 */

#include "drm_bridge.h"
#include "drm_hybris.h"

#include <pthread.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static pthread_mutex_t g_mutex = PTHREAD_MUTEX_INITIALIZER;
static int g_initialised = 0;
static int g_authenticated = 0;
static char g_last_error[512] = {0};

/* Paths resolved once during init. */
static char g_lib64_dir[1024] = {0};
static char g_base_dir[1024] = {0};
static char g_hybris_linker_dir[1024] = {0};

static void set_error(const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(g_last_error, sizeof(g_last_error), fmt, ap);
    va_end(ap);
}

/* Adapt the bridge's auth callback to the hybris layer's signature.
 * The bridge returns int (0 success, nonzero abort); hybris is void and
 * reads an empty out_buf as a cancellation. */
struct auth_adapter {
    drm_auth_cb_t  cb;
    void          *ud;
};

static void auth_trampoline(const char *type, char *out_buf, int out_size,
                            void *ud) {
    struct auth_adapter *a = (struct auth_adapter *)ud;
    if (!a || !a->cb) {
        if (out_buf && out_size > 0) out_buf[0] = '\0';
        return;
    }
    int rc = a->cb(type, out_buf, (size_t)out_size, a->ud);
    if (rc != 0 && out_buf && out_size > 0)
        out_buf[0] = '\0';
}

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

    snprintf(g_lib64_dir, sizeof(g_lib64_dir), "%s", lib64_dir);

    /* Derive base_dir (parent of lib64_dir: rootfs/system/lib64 → rootfs). */
    snprintf(g_base_dir, sizeof(g_base_dir), "%s/../..", lib64_dir);

    /* hybris linker dir: ~/.config/slipmat/drm/hybris-linker (holds q.so). */
    const char *config = getenv("XDG_CONFIG_HOME");
    if (config && config[0]) {
        snprintf(g_hybris_linker_dir, sizeof(g_hybris_linker_dir),
                 "%s/slipmat/drm/hybris-linker", config);
    } else {
        const char *home = getenv("HOME");
        if (!home) home = "/tmp";
        snprintf(g_hybris_linker_dir, sizeof(g_hybris_linker_dir),
                 "%s/.config/slipmat/drm/hybris-linker", home);
    }

    /* NULL hybris_core_path → use the embedded blob from memfd. */
    int rc = hybris_backend_init(g_hybris_linker_dir, lib64_dir, NULL);
    if (rc != 0) {
        set_error("hybris_backend_init failed: %d", rc);
        pthread_mutex_unlock(&g_mutex);
        return DRM_ERR_LOAD;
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

    struct auth_adapter adapter = { .cb = auth_cb, .ud = auth_ud };

    int rc = hybris_fairplay_init(
        g_base_dir, device_info, g_lib64_dir,
        username, password,
        auth_trampoline, &adapter);

    if (rc != 0) {
        const char *reason = hybris_last_error();
        if (reason && reason[0])
            set_error("authentication failed: %s", reason);
        else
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

    unsigned ep = 0;
    void *ctx = hybris_open_kd_ctx_from_uri(adam_id, key_uri, &ep);
    if (!ctx) {
        set_error("failed to open key context for %s", adam_id);
        pthread_mutex_unlock(&g_mutex);
        return NULL;
    }

    if (epoch) *epoch = (uint32_t)ep;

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

    uint32_t whole = len & ~(uint32_t)15;
    if (whole == 0) {
        pthread_mutex_unlock(&g_mutex);
        return DRM_OK;
    }

    int rc = hybris_backend_decrypt(ctx, (unsigned)epoch, data, whole);
    pthread_mutex_unlock(&g_mutex);

    if (rc == HYBRIS_ERR_STALE_CONTEXT) {
        set_error("stale key context (lease refreshed)");
        return DRM_ERR_STALE_CONTEXT;
    }
    if (rc != 0) {
        set_error("decrypt failed: %d", rc);
        return DRM_ERR_DECRYPT;
    }
    return DRM_OK;
}

void drm_close_key_context(void *ctx) {
    /* The handle is owned by libandroidappmusic.so — nothing to free. */
    (void)ctx;
}

void drm_shutdown(void) {
    pthread_mutex_lock(&g_mutex);
    g_initialised = 0;
    g_authenticated = 0;
    pthread_mutex_unlock(&g_mutex);
}

const char *drm_last_error(void) {
    if (g_last_error[0]) return g_last_error;
    const char *hybris_err = hybris_last_error();
    if (hybris_err && hybris_err[0]) return hybris_err;
    return NULL;
}

int drm_is_ready(void) {
    return g_initialised && g_authenticated;
}

char *drm_get_m3u8(unsigned long adam_id) {
    pthread_mutex_lock(&g_mutex);
    if (!g_initialised || !g_authenticated) {
        set_error("backend not ready");
        pthread_mutex_unlock(&g_mutex);
        return NULL;
    }
    char *url = hybris_get_m3u8(adam_id);
    pthread_mutex_unlock(&g_mutex);
    if (!url)
        set_error("failed to get m3u8 for %lu", adam_id);
    return url;
}

int drm_renew_lease(void) {
    pthread_mutex_lock(&g_mutex);
    int ready = g_initialised && g_authenticated;
    pthread_mutex_unlock(&g_mutex);
    if (!ready) {
        set_error("backend not ready");
        return -1;
    }
    /* Outside g_mutex: a renewal is a round trip to Apple. */
    int rc = hybris_renew_lease();
    if (rc != 0)
        set_error("Apple did not grant a new playback lease");
    return rc;
}

char *drm_get_account(void) {
    pthread_mutex_lock(&g_mutex);
    if (!g_initialised || !g_authenticated) {
        set_error("backend not ready");
        pthread_mutex_unlock(&g_mutex);
        return NULL;
    }
    char *json = hybris_get_account();
    pthread_mutex_unlock(&g_mutex);
    if (!json)
        set_error("failed to get account info");
    return json;
}
