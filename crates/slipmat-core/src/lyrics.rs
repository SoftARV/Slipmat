// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Lyrics, timed to the line, for whatever is playing.
//!
//! **Apple first, LRCLIB second.** Apple's own lyrics come from the same API
//! and the same harvested token as everything else, so asking costs nothing
//! new. Not every track has them, and not every storefront serves them, so a
//! miss falls back to LRCLIB — a free, open database of synced lyrics — which
//! is the one place this module talks to anyone but Apple. It sends the title,
//! artist, album and length of the track and nothing else.
//!
//! Fetched by the daemon, never by a client, for the same reason covers are:
//! one fetch per track however many windows are open, and one disk cache.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::music::client::Client;

/// LRCLIB asks that clients name themselves. Generic on purpose: nothing about
/// the person running it.
const USER_AGENT: &str = concat!("Slipmat/", env!("CARGO_PKG_VERSION"));
const LRCLIB: &str = "https://lrclib.net/api/get";
const APPLE: &str = "Apple Music";
/// Drawn for an instrumental gap, so a pause in the words reads as music
/// rather than as a line that failed to load.
pub const GAP: &str = "♪";
/// A lyrics lookup that has not answered by now will not be read in time to
/// matter for the opening lines; give up and show none.
const TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Lyrics {
    /// Whether the lines carry real times. Plain lyrics are still worth
    /// showing — they just cannot follow the music.
    pub synced: bool,
    pub lines: Vec<LyricLine>,
    /// Where they came from, said in the interface: lyrics are someone's
    /// transcription, and which someone is worth knowing.
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LyricLine {
    pub at_ms: u64,
    /// Empty for an instrumental gap, which is drawn as a pause, not dropped.
    pub text: String,
    /// The line's words with their own times, when the source has them. Their
    /// texts joined are exactly `text`, so a client can light the line up to
    /// the word being sung by counting characters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<Word>,
}

/// One timed piece of a line — a word, or a syllable of one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Word {
    pub at_ms: u64,
    pub end_ms: u64,
    /// With the space that follows it, if one does.
    pub text: String,
}

impl Lyrics {
    /// The line being sung at `ms`: the last one that has started. None before
    /// the first, and always None for unsynced lyrics.
    pub fn current(&self, ms: u64) -> Option<usize> {
        if !self.synced {
            return None;
        }
        self.lines.partition_point(|l| l.at_ms <= ms).checked_sub(1)
    }
}

/// What the daemon knows about a track, enough to look it up anywhere.
#[derive(Debug, Clone)]
pub struct Query {
    pub catalog_id: Option<String>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
}

impl Query {
    /// One file per track. The catalog id when there is one — it is what
    /// Apple keys lyrics by — else the names, for a library-only upload.
    fn cache_file(&self) -> Option<PathBuf> {
        let key = match &self.catalog_id {
            Some(id) => format!("c-{}", safe(id)),
            None => format!(
                "n-{:016x}",
                fnv(&format!("{}\0{}", self.title, self.artist))
            ),
        };
        Some(
            crate::paths::cache_dir()?
                .join("lyrics")
                .join(format!("{key}.json")),
        )
    }
}

/// Lyrics for `query`, from disk, Apple, or LRCLIB, in that order.
///
/// `Some(empty)` is a definite "there are none", and is cached like a hit: a
/// track with no lyrics anywhere should cost one lookup, not one per play.
/// `None` is "could not find out" — offline, say — and is not cached.
pub async fn fetch(client: Option<Client>, query: Query) -> Option<Lyrics> {
    let file = query.cache_file();
    let cached = file
        .as_ref()
        .and_then(|f| std::fs::read(f).ok())
        .and_then(|b| serde_json::from_slice::<Lyrics>(&b).ok());
    let can_ask_apple = client.is_some() && query.catalog_id.is_some();
    // **Apple's answer is final; anyone else's is a stand-in.** A file from
    // LRCLIB — or a "none" — written while Apple could not be asked, or
    // refused, must not stop Apple from being asked again next time.
    let stand_in = match cached {
        Some(c) if c.source == APPLE || !can_ask_apple => return Some(c),
        other => other,
    };

    let mut answered = false;
    let mut found = None;
    if let (Some(client), Some(id)) = (client, query.catalog_id.as_deref()) {
        match client.lyrics(id).await {
            Ok(Some(ttml)) => found = parse_ttml(&ttml),
            Ok(None) => answered = true,
            Err(err) => tracing::info!(%err, "Apple lyrics unavailable"),
        }
    }
    if found.is_none() {
        // Apple still has nothing: the stand-in already on disk will do, and
        // asking LRCLIB again would only fetch it a second time.
        if let Some(c) = stand_in {
            return Some(c);
        }
        match lrclib(&query).await {
            Ok(hit) => {
                answered = true;
                found = hit;
            }
            Err(err) => tracing::debug!(%err, "LRCLIB unavailable"),
        }
    }

    let lyrics = match found {
        Some(l) => l,
        None if answered => Lyrics::default(),
        None => return None,
    };
    if let Some(file) = file {
        // Best effort: a cache that cannot be written is a slower next play,
        // not a failure to show lyrics now.
        let _ = std::fs::create_dir_all(file.parent().unwrap_or(&file))
            .and_then(|()| std::fs::write(&file, serde_json::to_vec(&lyrics).unwrap_or_default()));
    }
    Some(lyrics)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrclibHit {
    synced_lyrics: Option<String>,
    plain_lyrics: Option<String>,
    #[serde(default)]
    instrumental: bool,
}

/// `Ok(None)` when LRCLIB answered and has nothing; `Err` when it did not
/// answer at all.
async fn lrclib(query: &Query) -> anyhow::Result<Option<Lyrics>> {
    let http = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(TIMEOUT)
        .build()?;
    let mut params = vec![
        ("track_name", query.title.clone()),
        ("artist_name", query.artist.clone()),
    ];
    if !query.album.is_empty() {
        params.push(("album_name", query.album.clone()));
    }
    if query.duration_ms > 0 {
        params.push(("duration", (query.duration_ms / 1000).to_string()));
    }
    let res = http.get(LRCLIB).query(&params).send().await?;
    if res.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let hit: LrclibHit = res.error_for_status()?.json().await?;
    if hit.instrumental {
        return Ok(None);
    }
    let parsed = hit
        .synced_lyrics
        .as_deref()
        .and_then(parse_lrc)
        .or_else(|| hit.plain_lyrics.as_deref().and_then(parse_plain));
    Ok(parsed.map(|mut l| {
        l.source = "LRCLIB".into();
        l
    }))
}

/// `[mm:ss.xx] text`, one or more stamps per line.
pub fn parse_lrc(text: &str) -> Option<Lyrics> {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while let Some(body) = rest.strip_prefix('[') {
            let Some(end) = body.find(']') else { break };
            match clock(&body[..end]) {
                Some(ms) => stamps.push(ms),
                // `[ar:…]` and friends: tags, not times.
                None => break,
            }
            rest = &body[end + 1..];
        }
        let (text, timed) = enhanced(rest.trim());
        lines.extend(stamps.into_iter().map(|at_ms| LyricLine {
            at_ms,
            text: text.clone(),
            words: timed.clone(),
        }));
    }
    lines.sort_by_key(|l| l.at_ms);
    (!lines.is_empty()).then_some(Lyrics {
        synced: true,
        lines,
        source: String::new(),
    })
}

/// Enhanced LRC's `<mm:ss.xx>` stamps before each word. Each word ends where
/// the next begins; the last gets a short fixed tail, since the format says no
/// more. Plain text comes back with no words.
fn enhanced(line: &str) -> (String, Vec<Word>) {
    const TAIL_MS: u64 = 500;
    let mut words: Vec<Word> = Vec::new();
    let mut rest = line;
    let mut lead = String::new();
    while !rest.is_empty() {
        let stamp = rest
            .strip_prefix('<')
            .and_then(|b| b.find('>').map(|e| (clock(&b[..e]), e)));
        if let Some((Some(at_ms), end)) = stamp {
            rest = &rest[end + 2..];
            let upto = rest.find('<').unwrap_or(rest.len());
            if let Some(last) = words.last_mut() {
                last.end_ms = at_ms;
            }
            words.push(Word {
                at_ms,
                end_ms: at_ms + TAIL_MS,
                text: collapse(&rest[..upto]),
            });
            rest = &rest[upto..];
        } else {
            let upto = rest[1..].find('<').map_or(rest.len(), |i| i + 1);
            lead.push_str(&rest[..upto]);
            rest = &rest[upto..];
        }
    }
    if words.is_empty() {
        return (lead.trim().to_string(), Vec::new());
    }
    tidy(&mut words);
    (words.iter().map(|w| w.text.as_str()).collect(), words)
}

fn parse_plain(text: &str) -> Option<Lyrics> {
    let lines: Vec<LyricLine> = text
        .lines()
        .map(|l| LyricLine {
            at_ms: 0,
            text: l.trim().to_string(),
            words: Vec::new(),
        })
        .collect();
    lines.iter().any(|l| !l.text.is_empty()).then_some(Lyrics {
        synced: false,
        lines,
        source: String::new(),
    })
}

/// Apple's TTML: one `<p begin="…">` per line, its words in `<span>`s when the
/// track is timed to the word. Line timing is all this shows, so the spans are
/// flattened into their text.
///
/// Read by hand rather than with an XML crate: the shape is fixed and small,
/// and the only things that matter are `<p>`, its `begin`, and its text.
pub fn parse_ttml(ttml: &str) -> Option<Lyrics> {
    let synced = !ttml.contains("timing=\"None\"");
    let mut lines = Vec::new();
    let mut rest = ttml;
    while let Some(start) = find_tag(rest, "p") {
        rest = &rest[start..];
        let Some(open_end) = rest.find('>') else {
            break;
        };
        let open = &rest[..open_end];
        let Some(close) = rest.find("</p>") else {
            break;
        };
        let inner = &rest[open_end + 1..close];
        let words = timed_words(inner);
        let at_ms = attr(open, "begin")
            .and_then(clock)
            .or_else(|| words.first().map(|w| w.at_ms))
            .unwrap_or(0);
        let text = if words.is_empty() {
            entities(&strip_tags(inner))
        } else {
            words.iter().map(|w| w.text.as_str()).collect()
        };
        lines.push(LyricLine { at_ms, text, words });
        rest = &rest[close + 4..];
    }
    if lines.is_empty() {
        return None;
    }
    let synced = synced && lines.iter().any(|l| l.at_ms > 0);
    if synced {
        lines.sort_by_key(|l| l.at_ms);
    }
    Some(Lyrics {
        synced,
        lines,
        source: APPLE.into(),
    })
}

/// The words of one `<p>`, each with the times of the innermost `<span>` that
/// carries them. Text between spans — the spaces — joins the word before it.
/// Empty when nothing inside is timed, which is a line-timed file.
fn timed_words(inner: &str) -> Vec<Word> {
    let mut words: Vec<Word> = Vec::new();
    let mut open: Vec<Option<(u64, u64)>> = Vec::new();
    // Background vocals are a span of their own with no space before it in
    // the file, but they are a separate voice and must not run into a word.
    let mut apart = false;
    let mut rest = inner;
    while !rest.is_empty() {
        if let Some(body) = rest.strip_prefix('<') {
            let Some(end) = body.find('>') else { break };
            let tag = &body[..end];
            if tag.starts_with('/') {
                open.pop();
            } else if !tag.ends_with('/') {
                apart |= tag.contains("x-bg");
                let tag = format!(" {tag}");
                let begin = attr(&tag, "begin").and_then(clock);
                let finish = attr(&tag, "end").and_then(clock);
                open.push(begin.zip(finish));
            }
            rest = &body[end + 1..];
            continue;
        }
        let end = rest.find('<').unwrap_or(rest.len());
        let text = entities(&rest[..end]);
        rest = &rest[end..];
        let timing = open.iter().rev().find_map(|t| *t);
        match (timing, words.last_mut()) {
            (Some((at_ms, end_ms)), last) if !text.trim().is_empty() => {
                if let Some(last) = last.filter(|_| apart)
                    && !last.text.ends_with(' ')
                {
                    last.text.push(' ');
                }
                apart = false;
                words.push(Word {
                    at_ms,
                    end_ms,
                    text: collapse(&text),
                });
            }
            (_, Some(last)) => last.text.push_str(&collapse(&text)),
            _ => {}
        }
    }
    tidy(&mut words);
    words
}

/// Runs of whitespace to one space, keeping whether there was any at either
/// end — that is what separates two words.
fn collapse(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            space = true;
        } else {
            if space {
                out.push(' ');
            }
            space = false;
            out.push(c);
        }
    }
    if space {
        out.push(' ');
    }
    out
}

/// No space before the first word, none after the last, and never two in a
/// row where one word's trailing space meets the next one's leading one.
fn tidy(words: &mut Vec<Word>) {
    for i in 1..words.len() {
        if words[i - 1].text.ends_with(' ') && words[i].text.starts_with(' ') {
            words[i].text.remove(0);
        } else if words[i].text.starts_with(' ') {
            words[i].text.remove(0);
            words[i - 1].text.push(' ');
        }
    }
    if let Some(first) = words.first_mut() {
        first.text = first.text.trim_start().to_string();
    }
    if let Some(last) = words.last_mut() {
        last.text = last.text.trim_end().to_string();
    }
    words.retain(|w| !w.text.is_empty());
}

/// The next `<p ` or `<p>` — not `<pre`, not `<param`.
fn find_tag(s: &str, name: &str) -> Option<usize> {
    let open = format!("<{name}");
    let mut from = 0;
    while let Some(i) = s[from..].find(&open) {
        let at = from + i;
        match s[at + open.len()..].chars().next() {
            Some(' ' | '>' | '\t' | '\n') => return Some(at),
            _ => from = at + open.len(),
        }
    }
    None
}

fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let key = format!(" {name}=\"");
    let start = tag.find(&key)? + key.len();
    let len = tag[start..].find('"')?;
    Some(&tag[start..start + len])
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut inside = false;
    for c in s.chars() {
        match c {
            '<' => inside = true,
            '>' => inside = false,
            c if !inside => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';').filter(|e| *e <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let name = &rest[1..end];
        let decoded = match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => name
                .strip_prefix("#x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| name.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// `12.3`, `1:02.345`, `01:02:03.4` or `12.3s`, to milliseconds.
fn clock(s: &str) -> Option<u64> {
    let s = s.trim().trim_end_matches('s');
    if s.is_empty() {
        return None;
    }
    let mut total = 0f64;
    for part in s.split(':') {
        let v: f64 = part.parse().ok()?;
        if !v.is_finite() || v < 0.0 {
            return None;
        }
        total = total * 60.0 + v;
    }
    Some((total * 1000.0).round() as u64)
}

fn safe(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// FNV-1a: stable across runs and builds, which `DefaultHasher` does not
/// promise, and a cache key has to be.
fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrc_lines_are_read_in_time_order_and_tags_are_skipped() {
        let lrc = "[ar:M83]\n[00:42.37] Waiting for a ride\n[00:37.68][01:10.00] Waiting in a car\n[00:50.00]";
        let l = parse_lrc(lrc).expect("parses");
        assert!(l.synced);
        let got: Vec<(u64, &str)> = l.lines.iter().map(|x| (x.at_ms, x.text.as_str())).collect();
        assert_eq!(
            got,
            vec![
                (37_680, "Waiting in a car"),
                (42_370, "Waiting for a ride"),
                (50_000, ""),
                (70_000, "Waiting in a car"),
            ]
        );
    }

    #[test]
    fn ttml_lines_keep_their_words_and_lose_their_markup() {
        let ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml" itunes:timing="Word"><body><div begin="1.0">
            <p begin="00:01.500" end="3.0" itunes:key="L1"><span begin="1.5">Rock</span> <span begin="2">&amp; roll</span></p>
            <p begin="1:02.250" end="1:04"><span>It&apos;s late</span></p>
        </div></body></tt>"#;
        let l = parse_ttml(ttml).expect("parses");
        assert!(l.synced);
        assert_eq!(l.lines[0].at_ms, 1_500);
        assert_eq!(l.lines[0].text, "Rock & roll");
        assert_eq!(l.lines[1].at_ms, 62_250);
        assert_eq!(l.lines[1].text, "It's late");
    }

    #[test]
    fn word_timed_ttml_keeps_each_word_and_the_spaces_between() {
        let ttml = r#"<tt itunes:timing="Word"><body><div>
            <p begin="10.0" end="12.0"><span begin="10.0" end="10.4">Wait</span><span begin="10.4" end="10.8">ing</span> <span begin="11.0" end="11.5">in</span>
            <span begin="11.5" end="12.0">a car</span><span ttm:role="x-bg"><span begin="12.0" end="12.5">(car)</span></span></p>
        </div></body></tt>"#;
        let l = parse_ttml(ttml).expect("parses");
        let line = &l.lines[0];
        assert_eq!(line.text, "Waiting in a car (car)");
        let joined: String = line.words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(joined, line.text);
        assert_eq!(line.words[0].text, "Wait");
        assert_eq!(line.words[1].text, "ing ");
        assert_eq!(
            (line.words[2].at_ms, line.words[2].end_ms),
            (11_000, 11_500)
        );
    }

    #[test]
    fn enhanced_lrc_times_each_word() {
        let l = parse_lrc("[00:10.00]<00:10.00>Hello <00:10.50>there\n[00:12.00]plain")
            .expect("parses");
        let w = &l.lines[0].words;
        assert_eq!(l.lines[0].text, "Hello there");
        assert_eq!((w[0].at_ms, w[0].end_ms), (10_000, 10_500));
        assert_eq!(w[1].text, "there");
        assert!(l.lines[1].words.is_empty());
        assert_eq!(l.lines[1].text, "plain");
    }

    #[test]
    fn untimed_ttml_is_plain_lyrics() {
        let ttml = r#"<tt itunes:timing="None"><body><div><p>One</p><p>Two</p></div></body></tt>"#;
        let l = parse_ttml(ttml).expect("parses");
        assert!(!l.synced);
        assert_eq!(l.current(10_000), None);
    }

    #[test]
    fn the_current_line_is_the_last_one_started() {
        let l = parse_lrc("[00:10.00]a\n[00:20.00]b\n[00:30.00]c").expect("parses");
        assert_eq!(l.current(0), None);
        assert_eq!(l.current(10_000), Some(0));
        assert_eq!(l.current(29_999), Some(1));
        assert_eq!(l.current(99_000), Some(2));
    }

    #[test]
    fn clocks_in_every_shape_apple_and_lrc_use() {
        assert_eq!(clock("12.3"), Some(12_300));
        assert_eq!(clock("1:02.345"), Some(62_345));
        assert_eq!(clock("01:02:03.4"), Some(3_723_400));
        assert_eq!(clock("4.5s"), Some(4_500));
        assert_eq!(clock("ar"), None);
    }
}
