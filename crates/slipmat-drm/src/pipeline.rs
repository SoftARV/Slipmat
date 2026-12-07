// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! CBCS decryption pipeline: HLS manifest → encrypted fMP4 → decrypted audio.
//!
//! This is the core of the FairPlay playback path. For one track:
//!
//! 1. Fetch the HLS master playlist from Apple's API.
//! 2. Select the variant for the chosen [`Quality`].
//! 3. Fetch the media playlist and parse the CBCS key URIs.
//! 4. Open the prefetch key (segment 0's `skd://` URI, adam ID "0"), which
//!    the opening ~15 s are encrypted under.
//! 5. Open the track's own key (the last URI), for everything after.
//! 6. Download the encrypted fMP4 file, and as each fragment completes,
//! 7. decrypt its samples through the DRM bridge (see `fmp4`) and
//! 8. hand it to the audio output — playback starts after the first one.
//!
//! Reference: Kapple_Music engine/core/fairplay/cbcs.go

use std::path::Path;

use anyhow::{Context, Result, anyhow};

use std::sync::Arc;

use crate::DrmBackend;
use crate::audio::Feed;
use crate::fmp4::Decryptor;
use crate::hls::{self, CbcsMedia, Quality};

/// Fetch the HLS manifest for a track and return the parsed CBCS media.
///
/// `adam_id` is the track's catalog ID. The DRM backend's playback lease
/// manager provides the HLS URL — the catalog API does not expose it.
pub async fn fetch_manifest(
    drm: &Arc<DrmBackend>,
    adam_id: &str,
    quality: Quality,
) -> Result<(CbcsMedia, Rendition)> {
    let adam_num: u64 = adam_id
        .parse()
        .context("adam_id must be a numeric catalog ID")?;

    let began = std::time::Instant::now();
    let master_url = tokio::task::spawn_blocking({
        let drm = Arc::clone(drm);
        move || drm.get_m3u8(adam_num)
    })
    .await
    .context("get_m3u8 task panicked")?
    .context("getting m3u8 URL from DRM")?;

    tracing::debug!(
        adam_id,
        ms = began.elapsed().as_millis() as u64,
        "got HLS URL from lease manager"
    );

    let client = reqwest::Client::new();

    let master_text = client
        .get(&master_url)
        .send()
        .await
        .context("fetching master playlist")?
        .text()
        .await
        .context("reading master playlist")?;

    let master = hls::parse_master(&master_text).context("parsing master playlist")?;

    let variant = hls::select(&master, quality)
        .ok_or_else(|| anyhow!("no suitable variant in master playlist"))?;
    let rendition = Rendition {
        codec: variant.codec_label(),
        kbps: (variant.bandwidth / 1000) as u32,
    };

    let variant_url = hls::resolve_url_from_base(&master_url, &variant.url);

    let media_text = client
        .get(&variant_url)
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
        ?quality,
        codec = rendition.codec,
        kbps = rendition.kbps,
        keys = media.key_uris.len(),
        segments = media.segments.len(),
        byte_ranges = media.segments.iter().filter(|s| s.bytes.is_some()).count(),
        first = ?media.segments.first(),
        duration_ms = media.duration_ms,
        ms = began.elapsed().as_millis() as u64,
        "parsed CBCS media"
    );

    Ok((media, rendition))
}

/// Which rendition a track is streaming as, for the line under its title.
#[derive(Debug, Clone, Copy)]
pub struct Rendition {
    pub codec: &'static str,
    pub kbps: u32,
}

/// How fast a whole track came down — what decides whether the network can
/// carry lossless.
#[derive(Debug, Clone, Copy)]
pub struct Throughput {
    pub bytes: usize,
    pub elapsed: std::time::Duration,
}

impl Throughput {
    pub fn kbps(&self) -> u32 {
        let secs = self.elapsed.as_secs_f64().max(0.001);
        (self.bytes as f64 * 8.0 / 1000.0 / secs) as u32
    }
}

/// Download a track, decrypting it as it arrives, into `feed`.
///
/// Each fragment reaches the audio output as soon as it is whole, so playback
/// starts after the first one rather than after the file. The key is opened
/// while the download is already connecting — both are round trips, and
/// neither needs the other.
pub async fn stream_track(
    drm: &Arc<DrmBackend>,
    adam_id: &str,
    media: &CbcsMedia,
    feed: &Feed,
) -> Result<Throughput> {
    let began = std::time::Instant::now();
    let key_uris = media.key_uris.clone();
    let id = adam_id.to_owned();
    let keys = tokio::task::spawn_blocking({
        let drm = Arc::clone(drm);
        move || open_keys(&drm, &id, &key_uris)
    });
    let download = reqwest::Client::new().get(&media.file_url).send();
    let (keys, response) = tokio::join!(keys, download);
    let keys = keys.context("key task panicked")??;
    let mut response = response
        .and_then(|r| r.error_for_status())
        .context("downloading encrypted audio")?;
    if let Some(size) = response.content_length() {
        feed.set_size(size)?;
    }
    tracing::debug!(
        adam_id,
        bytes = ?response.content_length(),
        ms = began.elapsed().as_millis() as u64,
        "key open and download started"
    );

    let downloading = std::time::Instant::now();
    let mut decryptor = Decryptor::new();
    let mut total = 0;
    let mut fed = 0;
    while let Some(chunk) = response.chunk().await.context("reading encrypted audio")? {
        let plain = decryptor.push(&chunk, |at, sample| {
            let key = media
                .key_at(at.file_at as u64, at.fragment)
                .and_then(|i| keys.get(i))
                .ok_or_else(|| anyhow!("no key for the sample at byte {}", at.file_at))?;
            key.decrypt(sample).context("decrypting sample")
        })?;
        total += chunk.len();
        if !plain.is_empty() {
            if fed == 0 {
                tracing::debug!(
                    adam_id,
                    downloaded = total,
                    ms = began.elapsed().as_millis() as u64,
                    "first fragment to audio"
                );
            }
            fed += plain.len();
            feed.push(plain)?;
        }
    }
    decryptor.finish()?;
    let throughput = Throughput {
        bytes: total,
        elapsed: downloading.elapsed(),
    };
    tracing::info!(
        adam_id,
        bytes = total,
        kbps = throughput.kbps(),
        "track decrypted"
    );
    Ok(throughput)
}

/// Open every key the playlist names, in its order: all but the last are
/// prefetch keys, asked for under adam id "0"; the last is the track's own.
fn open_keys(
    drm: &DrmBackend,
    adam_id: &str,
    key_uris: &[String],
) -> Result<Vec<crate::KeyContext>> {
    let last = key_uris
        .len()
        .checked_sub(1)
        .ok_or_else(|| anyhow!("no key URIs in media playlist"))?;
    key_uris
        .iter()
        .enumerate()
        .map(|(i, uri)| {
            let owner = if i == last { adam_id } else { "0" };
            let key = drm
                .open_key_context(owner, uri)
                .with_context(|| format!("opening key {i} of {}", last + 1))?;
            tracing::debug!(adam_id, key = i, key_uri = %uri, "key context opened");
            Ok(key)
        })
        .collect()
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
