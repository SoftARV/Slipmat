// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! CBCS decryption pipeline: HLS manifest → encrypted fMP4 → decrypted audio.
//!
//! This is the core of the FairPlay playback path. For one track:
//!
//! 1. Fetch the HLS master playlist from Apple's API.
//! 2. Select the best variant (ALAC lossless preferred).
//! 3. Fetch the media playlist and parse the CBCS key URIs.
//! 4. Warm the prefetch key (segment 0's `skd://` URI, adam ID "0").
//! 5. Open a key context for the track's real key (segment 1's URI).
//! 6. Download the encrypted fMP4 file.
//! 7. Decrypt each fragment in place through the DRM bridge.
//! 8. Write the decrypted fMP4 to the output.
//!
//! Reference: Kapple_Music engine/core/fairplay/cbcs.go

use std::path::Path;

use anyhow::{Context, Result, anyhow};
use tokio::io::AsyncWriteExt;

use crate::DrmBackend;
use crate::hls::{self, CbcsMedia};

/// Configuration for the decryption pipeline.
pub struct PipelineConfig {
    /// The Apple Music developer token (for API requests).
    pub developer_token: String,
    /// The Music User Token (for authenticated API requests).
    pub music_user_token: String,
    /// The user's storefront (e.g. "us", "gb").
    pub storefront: String,
}

/// Fetch the HLS manifest for a track and return the parsed CBCS media.
///
/// `adam_id` is the track's catalog ID.
pub async fn fetch_manifest(config: &PipelineConfig, adam_id: &str) -> Result<(CbcsMedia, String)> {
    let client = reqwest::Client::new();

    // Fetch the master playlist from amp-api.
    let master_url = format!(
        "https://amp-api.music.apple.com/v1/catalog/{}/songs/{}/hls",
        config.storefront, adam_id
    );

    let master_text = client
        .get(&master_url)
        .header(
            "Authorization",
            format!("Bearer {}", config.developer_token),
        )
        .header("Media-User-Token", &config.music_user_token)
        .header("Origin", "https://music.apple.com")
        .send()
        .await
        .context("fetching master playlist")?
        .text()
        .await
        .context("reading master playlist")?;

    let master = hls::parse_master(&master_text).context("parsing master playlist")?;

    let variant = hls::select_lossless(&master)
        .ok_or_else(|| anyhow!("no suitable variant in master playlist"))?;

    let variant_url = hls::resolve_url_from_base(&master_url, &variant.url);

    // Fetch the media playlist.
    let media_text = client
        .get(&variant_url)
        .header(
            "Authorization",
            format!("Bearer {}", config.developer_token),
        )
        .header("Media-User-Token", &config.music_user_token)
        .header("Origin", "https://music.apple.com")
        .send()
        .await
        .context("fetching media playlist")?
        .text()
        .await
        .context("reading media playlist")?;

    let media =
        hls::parse_cbcs_media(&media_text, &variant_url).context("parsing CBCS media playlist")?;

    tracing::debug!(
        adam_id,
        keys = media.key_uris.len(),
        duration_ms = media.duration_ms,
        "parsed CBCS media"
    );

    Ok((media, variant.codecs.clone()))
}

/// Decrypt a track's audio and write the decrypted fMP4 to `output`.
///
/// This is the main entry point for the decryption pipeline. It:
/// 1. Warms the prefetch key
/// 2. Opens the track's key context
/// 3. Downloads the encrypted fMP4
/// 4. Decrypts each fragment
/// 5. Writes the result
pub async fn decrypt_track<W: tokio::io::AsyncWrite + Unpin>(
    drm: &DrmBackend,
    config: &PipelineConfig,
    adam_id: &str,
    media: &CbcsMedia,
    output: &mut W,
) -> Result<()> {
    if media.key_uris.is_empty() {
        return Err(anyhow!("no key URIs in media playlist"));
    }

    // Step 1: warm the prefetch key (segment 0, adam ID "0").
    if media.key_uris.len() > 1 {
        let _prefetch = drm
            .open_key_context("0", &media.key_uris[0])
            .context("warming prefetch key")?;
        tracing::debug!("prefetch key warmed");
    }

    // Step 2: open the track's real key context (segment 1).
    let key_uri = media.key_uris.last().unwrap();
    let key_ctx = drm
        .open_key_context(adam_id, key_uri)
        .context("opening track key context")?;

    tracing::debug!(adam_id, key_uri, "key context opened");

    // Step 3: download the encrypted fMP4.
    let client = reqwest::Client::new();
    let encrypted = client
        .get(&media.file_url)
        .header(
            "Authorization",
            format!("Bearer {}", config.developer_token),
        )
        .header("Media-User-Token", &config.music_user_token)
        .header("Origin", "https://music.apple.com")
        .send()
        .await
        .context("downloading encrypted audio")?
        .bytes()
        .await
        .context("reading encrypted audio")?;

    tracing::debug!(
        adam_id,
        bytes = encrypted.len(),
        "downloaded encrypted fMP4"
    );

    // Step 4: decrypt in place.
    // The fMP4 contains an init segment (ftyp + moov) followed by
    // moof+mdat pairs. Only the mdat payloads are encrypted.
    let mut data = encrypted.to_vec();
    decrypt_fmp4_fragments(&key_ctx, &mut data)?;

    // Step 5: write the decrypted fMP4.
    output
        .write_all(&data)
        .await
        .context("writing decrypted audio")?;

    tracing::info!(adam_id, bytes = data.len(), "track decrypted");
    Ok(())
}

/// Walk the fMP4 boxes and decrypt each mdat payload in place.
///
/// fMP4 structure: [ftyp] [moov] [moof mdat] [moof mdat] ...
/// Only the content of `mdat` boxes is encrypted.
fn decrypt_fmp4_fragments(key_ctx: &crate::KeyContext, data: &mut [u8]) -> Result<()> {
    let mut offset = 0;

    while offset + 8 <= data.len() {
        let size = u32::from_be_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ]) as usize;

        if size < 8 || offset + size > data.len() {
            break;
        }

        let box_type = &data[offset + 4..offset + 8];

        if box_type == b"mdat" {
            // The mdat header is 8 bytes; the payload starts after it.
            let payload_start = offset + 8;
            let payload_end = offset + size;
            if payload_start < payload_end {
                key_ctx
                    .decrypt(&mut data[payload_start..payload_end])
                    .context("decrypting mdat fragment")?;
            }
        }

        offset += size;
    }

    Ok(())
}

/// The default path where FairPlay libraries are stored.
pub fn default_lib64_dir() -> std::path::PathBuf {
    let config = std::env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| {
        std::env::var("HOME")
            .map(|h| format!("{h}/.config"))
            .unwrap_or_else(|_| "/tmp".to_owned())
    });
    Path::new(&config).join("slipmat/drm/rootfs/system/lib64")
}
