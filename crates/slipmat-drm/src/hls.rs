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
    /// Which key each segment is under, and where it lies in the file.
    pub segments: Vec<Segment>,
    /// Total duration in milliseconds.
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    /// From `#EXT-X-BYTERANGE`; absent when each segment is its own file.
    pub bytes: Option<std::ops::Range<u64>>,
    /// Index into `key_uris` of the key in force, if any.
    pub key: Option<usize>,
}

impl CbcsMedia {
    /// The key a sample was encrypted under: the one in force for the segment
    /// holding its byte, or — with no byte ranges to go by — for the segment
    /// counted by fragment. Apple puts the first ~15 s under a prefetch key
    /// of its own, so the track key alone leaves the opening silent.
    pub fn key_at(&self, file_at: u64, fragment: usize) -> Option<usize> {
        let by_bytes = self
            .segments
            .iter()
            .find(|s| s.bytes.as_ref().is_some_and(|b| b.contains(&file_at)));
        let has_bytes = self.segments.iter().any(|s| s.bytes.is_some());
        let segment = if has_bytes {
            by_bytes
        } else {
            self.segments.get(fragment)
        };
        segment
            .or(self.segments.last())
            .and_then(|s| s.key)
            .or_else(|| self.key_uris.len().checked_sub(1))
    }
}

/// Parse an HLS master playlist.
pub fn parse_master(text: &str) -> Result<MasterPlaylist> {
    let mut variants = Vec::new();
    let mut lines = text.lines().peekable();

    while let Some(line) = lines.next() {
        let line = line.trim();
        if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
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
    let mut segments = Vec::new();
    let mut key = None;
    let mut bytes = None;
    let mut next_byte = 0;

    for line in text.lines() {
        let line = line.trim();

        if let Some(attrs) = line.strip_prefix("#EXT-X-KEY:") {
            key = None;
            if let Some(uri) = parse_attr(attrs, "URI") {
                let uri = uri.trim_matches('"');
                if uri.starts_with("skd://") {
                    key = Some(key_uris.len());
                    key_uris.push(uri.to_owned());
                }
            }
        } else if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let duration_str = rest.split(',').next().unwrap_or("0");
            if let Ok(d) = duration_str.parse::<f64>() {
                segment_durations.push(d);
            }
        } else if let Some(range) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            bytes = byte_range(range, next_byte);
            if let Some(b) = &bytes {
                next_byte = b.end;
            }
        } else if !line.is_empty() && !line.starts_with('#') {
            // The file URL — resolve relative URLs against the base.
            file_url = resolve_url(base_url, line);
            segments.push(Segment {
                bytes: bytes.take(),
                key,
            });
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
        segments,
        duration_ms,
    })
}

/// `length[@offset]`; without an offset the range follows the previous one.
fn byte_range(text: &str, follows: u64) -> Option<std::ops::Range<u64>> {
    let (len, start) = match text.trim().split_once('@') {
        Some((len, at)) => (len.parse::<u64>().ok()?, at.parse::<u64>().ok()?),
        None => (text.trim().parse::<u64>().ok()?, follows),
    };
    Some(start..start + len)
}

/// Which of Apple's renditions to stream. Every track offers all four except
/// lossless, which some older catalogue lacks; see [`select`] for that.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Quality {
    /// ALAC, at the highest sample rate offered.
    #[default]
    Lossless,
    /// AAC-LC 256 kbps — what the web player streams.
    High,
    /// AAC-LC 128 kbps.
    Standard,
    /// HE-AAC 64 kbps.
    Efficient,
}

impl Quality {
    pub const ALL: [Quality; 4] = [Self::Lossless, Self::High, Self::Standard, Self::Efficient];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lossless => "lossless",
            Self::High => "high",
            Self::Standard => "standard",
            Self::Efficient => "efficient",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|q| q.as_str() == text.trim())
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Lossless => "Lossless",
            Self::High => "High",
            Self::Standard => "Standard",
            Self::Efficient => "Data saver",
        }
    }
}

impl Variant {
    pub fn is_alac(&self) -> bool {
        self.codecs.contains("alac")
    }

    /// HE-AAC is `mp4a.40.5`; plain AAC-LC is `mp4a.40.2`.
    pub fn is_he_aac(&self) -> bool {
        self.codecs.contains("mp4a.40.5")
    }

    pub fn is_aac_lc(&self) -> bool {
        self.codecs.contains("mp4a.40.2")
    }

    /// `ALAC`, `AAC` or `HE-AAC`, for the line under the title.
    pub fn codec_label(&self) -> &'static str {
        if self.is_alac() {
            "ALAC"
        } else if self.is_he_aac() {
            "HE-AAC"
        } else {
            "AAC"
        }
    }
}

/// The variant for `quality`, or the nearest one below it when the track does
/// not offer it — and failing that, anything at all rather than nothing.
pub fn select(master: &MasterPlaylist, quality: Quality) -> Option<&Variant> {
    let v = &master.variants;
    let alac = || v.iter().filter(|v| v.is_alac()).max_by_key(|v| v.bandwidth);
    let lc_max = || {
        v.iter()
            .filter(|v| v.is_aac_lc())
            .max_by_key(|v| v.bandwidth)
    };
    let lc_min = || {
        v.iter()
            .filter(|v| v.is_aac_lc())
            .min_by_key(|v| v.bandwidth)
    };
    let he = || {
        v.iter()
            .filter(|v| v.is_he_aac())
            .min_by_key(|v| v.bandwidth)
    };
    let picked = match quality {
        Quality::Lossless => alac().or_else(lc_max),
        Quality::High => lc_max(),
        Quality::Standard => lc_min(),
        Quality::Efficient => he().or_else(lc_min),
    };
    picked.or_else(|| v.iter().max_by_key(|v| v.bandwidth))
}

fn parse_attr(attrs: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=");
    let start = attrs.find(&needle)? + needle.len();
    let rest = &attrs[start..];

    if let Some(inner) = rest.strip_prefix('"') {
        let end = inner.find('"')?;
        Some(inner[..end].to_owned())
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
        let best = select(&master, Quality::Lossless).unwrap();
        assert_eq!(best.bandwidth, 9216000);
        assert_eq!(best.url, "alac_high.m3u8");
    }

    #[test]
    fn each_quality_finds_its_rendition() {
        let text = r#"#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=270095,CODECS="mp4a.40.2"
gr256.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1970173,CODECS="alac"
alac.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=136983,CODECS="mp4a.40.2"
gr128.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=78939,CODECS="mp4a.40.5"
gr64.m3u8
"#;
        let master = parse_master(text).unwrap();
        let url = |q| select(&master, q).unwrap().url.as_str();
        assert_eq!(url(Quality::Lossless), "alac.m3u8");
        assert_eq!(url(Quality::High), "gr256.m3u8");
        assert_eq!(url(Quality::Standard), "gr128.m3u8");
        assert_eq!(url(Quality::Efficient), "gr64.m3u8");
    }

    #[test]
    fn lossless_falls_back_to_the_best_aac() {
        let text = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=270095,CODECS=\"mp4a.40.2\"\ngr256.m3u8\n";
        let master = parse_master(text).unwrap();
        assert_eq!(
            select(&master, Quality::Lossless).unwrap().url,
            "gr256.m3u8"
        );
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

        let media = parse_cbcs_media(text, "https://aod.itunes.apple.com/track/").unwrap();
        assert_eq!(media.key_uris.len(), 2);
        assert!(media.key_uris[0].starts_with("skd://"));
        assert_eq!(
            media.file_url,
            "https://aod.itunes.apple.com/track/audio.mp4"
        );
        assert_eq!(media.segment_durations.len(), 3);
        assert_eq!(media.duration_ms, 25500);
        assert_eq!(media.segments[2].bytes, Some(2000..2500));
        assert_eq!(media.segments[0].key, Some(1));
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

    #[test]
    fn the_opening_segment_is_under_the_prefetch_key() {
        let text = r#"#EXTM3U
#EXT-X-MAP:URI="a.mp4",BYTERANGE="1127@0"
#EXT-X-KEY:METHOD=SAMPLE-AES,URI="skd://itunes.apple.com/P000000000/s1/e1"
#EXTINF:14.997,
#EXT-X-BYTERANGE:486123@1127
a.mp4
#EXT-X-KEY:METHOD=SAMPLE-AES,URI="skd://itunes.apple.com/p1517996698/c6"
#EXTINF:10.0,
#EXT-X-BYTERANGE:320000
a.mp4
#EXT-X-ENDLIST
"#;
        let media = parse_cbcs_media(text, "https://example.com/").unwrap();
        assert_eq!(media.key_at(1127 + 8, 0), Some(0));
        assert_eq!(media.key_at(487_249, 0), Some(0));
        assert_eq!(media.key_at(487_250, 0), Some(1));
        assert_eq!(media.segments[1].bytes, Some(487_250..807_250));
    }

    #[test]
    fn without_byte_ranges_the_fragment_count_decides() {
        let text = "#EXT-X-KEY:URI=\"skd://a\"\n#EXTINF:15,\na.mp4\n#EXT-X-KEY:URI=\"skd://b\"\n#EXTINF:10,\nb.mp4\n";
        let media = parse_cbcs_media(text, "https://example.com/").unwrap();
        assert_eq!(media.key_at(0, 0), Some(0));
        assert_eq!(media.key_at(0, 1), Some(1));
        assert_eq!(media.key_at(0, 9), Some(1));
    }
}
