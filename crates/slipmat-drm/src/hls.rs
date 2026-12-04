// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! HLS manifest parser for Apple Music's CBCS-encrypted streams.
//!
//! Apple Music serves lossless audio as HLS with SAMPLE-AES-CTR (CBCS)
//! encryption. The manifest structure:
//!
//! 1. A master playlist lists variants by codec and bitrate.
//! 2. Each variant's media playlist lists one encrypted fMP4 file and
//!    its key URIs (`skd://` for FairPlay).
//! 3. Segment durations map into the fMP4's fragments.
//!
//! This parser extracts what the decryption pipeline needs: the key URIs,
//! the file URL, and the segment durations.

use anyhow::{Result, anyhow};

/// A parsed master playlist: the available audio variants.
#[derive(Debug, Clone)]
pub struct MasterPlaylist {
    pub variants: Vec<Variant>,
}

/// One audio variant in a master playlist.
#[derive(Debug, Clone)]
pub struct Variant {
    pub bandwidth: u64,
    pub codecs: String,
    pub url: String,
}

/// A parsed media playlist for one CBCS-encrypted audio stream.
#[derive(Debug, Clone)]
pub struct CbcsMedia {
    /// The `skd://` key URIs from `#EXT-X-KEY` tags. Usually two:
    /// segment 0 is the prefetch key, segment 1 is the track key.
    pub key_uris: Vec<String>,
    /// The URL of the encrypted fMP4 file.
    pub file_url: String,
    /// Duration of each segment in seconds.
    pub segment_durations: Vec<f64>,
    /// Total duration in milliseconds.
    pub duration_ms: u64,
}

/// Parse an HLS master playlist.
pub fn parse_master(text: &str) -> Result<MasterPlaylist> {
    let mut variants = Vec::new();
    let mut lines = text.lines().peekable();

    while let Some(line) = lines.next() {
        let line = line.trim();
        if line.starts_with("#EXT-X-STREAM-INF:") {
            let attrs = &line["#EXT-X-STREAM-INF:".len()..];
            let bandwidth = parse_attr(attrs, "BANDWIDTH")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            let codecs = parse_attr(attrs, "CODECS").unwrap_or_default();
            if let Some(url) = lines.next() {
                let url = url.trim();
                if !url.is_empty() && !url.starts_with('#') {
                    variants.push(Variant {
                        bandwidth,
                        codecs,
                        url: url.to_owned(),
                    });
                }
            }
        }
    }

    if variants.is_empty() {
        return Err(anyhow!("no variants found in master playlist"));
    }

    Ok(MasterPlaylist { variants })
}

/// Parse an HLS media playlist containing CBCS-encrypted segments.
pub fn parse_cbcs_media(text: &str, base_url: &str) -> Result<CbcsMedia> {
    let mut key_uris = Vec::new();
    let mut file_url = String::new();
    let mut segment_durations = Vec::new();

    for line in text.lines() {
        let line = line.trim();

        if line.starts_with("#EXT-X-KEY:") {
            let attrs = &line["#EXT-X-KEY:".len()..];
            if let Some(uri) = parse_attr(attrs, "URI") {
                // Strip quotes.
                let uri = uri.trim_matches('"');
                if uri.starts_with("skd://") {
                    key_uris.push(uri.to_owned());
                }
            }
        } else if line.starts_with("#EXTINF:") {
            let duration_str = line["#EXTINF:".len()..]
                .split(',')
                .next()
                .unwrap_or("0");
            if let Ok(d) = duration_str.parse::<f64>() {
                segment_durations.push(d);
            }
        } else if !line.is_empty() && !line.starts_with('#') {
            // The file URL — resolve relative URLs against the base.
            file_url = resolve_url(base_url, line);
        }
    }

    if file_url.is_empty() {
        return Err(anyhow!("no media file URL in playlist"));
    }

    let duration_ms = (segment_durations.iter().sum::<f64>() * 1000.0) as u64;

    Ok(CbcsMedia {
        key_uris,
        file_url,
        segment_durations,
        duration_ms,
    })
}

/// Select the best lossless variant from a master playlist.
///
/// Prefers ALAC (`alac`) over AAC, and highest bandwidth within a codec.
pub fn select_lossless(master: &MasterPlaylist) -> Option<&Variant> {
    // ALAC variants first, then AAC, highest bandwidth wins.
    master
        .variants
        .iter()
        .filter(|v| v.codecs.contains("alac"))
        .max_by_key(|v| v.bandwidth)
        .or_else(|| master.variants.iter().max_by_key(|v| v.bandwidth))
}

fn parse_attr(attrs: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=");
    let start = attrs.find(&needle)? + needle.len();
    let rest = &attrs[start..];

    if rest.starts_with('"') {
        // Quoted value.
        let end = rest[1..].find('"').map(|i| i + 2)?;
        Some(rest[1..end - 1].to_owned())
    } else {
        // Unquoted — ends at comma or EOL.
        let end = rest.find(',').unwrap_or(rest.len());
        Some(rest[..end].to_owned())
    }
}

/// Resolve a potentially relative URL against a base URL.
pub fn resolve_url_from_base(base: &str, relative: &str) -> String {
    resolve_url(base, relative)
}

fn resolve_url(base: &str, relative: &str) -> String {
    if relative.starts_with("http://") || relative.starts_with("https://") {
        return relative.to_owned();
    }
    // Strip the last path component from the base.
    if let Some(pos) = base.rfind('/') {
        format!("{}/{relative}", &base[..pos])
    } else {
        relative.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_master_playlist() {
        let text = r#"#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=256000,CODECS="mp4a.40.2"
aac_256.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1411000,CODECS="alac"
alac_16_44.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=9216000,CODECS="alac"
alac_24_192.m3u8
"#;

        let master = parse_master(text).unwrap();
        assert_eq!(master.variants.len(), 3);
        assert_eq!(master.variants[1].codecs, "alac");
        assert_eq!(master.variants[2].bandwidth, 9216000);
    }

    #[test]
    fn selects_highest_bandwidth_alac() {
        let text = r#"#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=256000,CODECS="mp4a.40.2"
aac.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1411000,CODECS="alac"
alac_low.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=9216000,CODECS="alac"
alac_high.m3u8
"#;

        let master = parse_master(text).unwrap();
        let best = select_lossless(&master).unwrap();
        assert_eq!(best.bandwidth, 9216000);
        assert_eq!(best.url, "alac_high.m3u8");
    }

    #[test]
    fn parses_a_cbcs_media_playlist() {
        let text = r#"#EXTM3U
#EXT-X-TARGETDURATION:10
#EXT-X-KEY:METHOD=SAMPLE-AES-CTR,URI="skd://itunes.apple.com/P000000000/s1/e1",KEYFORMAT="com.apple.streamingkeydelivery"
#EXT-X-KEY:METHOD=SAMPLE-AES-CTR,URI="skd://itunes.apple.com/P000000001/s1/e1",KEYFORMAT="com.apple.streamingkeydelivery"
#EXTINF:10.0,
#EXT-X-BYTERANGE:1000@0
audio.mp4
#EXTINF:10.0,
#EXT-X-BYTERANGE:1000@1000
audio.mp4
#EXTINF:5.5,
#EXT-X-BYTERANGE:500@2000
audio.mp4
#EXT-X-ENDLIST
"#;

        let media =
            parse_cbcs_media(text, "https://aod.itunes.apple.com/track/").unwrap();
        assert_eq!(media.key_uris.len(), 2);
        assert!(media.key_uris[0].starts_with("skd://"));
        assert_eq!(
            media.file_url,
            "https://aod.itunes.apple.com/track/audio.mp4"
        );
        assert_eq!(media.segment_durations.len(), 3);
        assert_eq!(media.duration_ms, 25500);
    }

    #[test]
    fn resolves_relative_urls() {
        assert_eq!(
            resolve_url("https://example.com/path/to/master.m3u8", "media.m3u8"),
            "https://example.com/path/to/media.m3u8"
        );
        assert_eq!(
            resolve_url(
                "https://example.com/path/master.m3u8",
                "https://cdn.example.com/media.m3u8"
            ),
            "https://cdn.example.com/media.m3u8"
        );
    }
}
